//! The Amp CLI runtime: threads, arguments, sessions, turns, steering, and
//! single queries.

#[cfg(all(test, unix))]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    io,
    rc::{Rc, Weak},
};

use garcon_agents_common::{
    chats::artificial_native_path::create_artificial_native_path,
    execution::admission::check_signal,
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, RuntimeSteerRequest,
        RuntimeSteerTarget, publish_contained, runtime_event_type, runtime_rows,
    },
    lifecycle::{
        child_kill_guard::ChildKillGuard,
        cli_session_table::{remove_current, session_for_chat, take_session_sources},
        command_runner::{
            CommandChild, CommandDiagnostics, CommandReaders, CommandStdin, Termination,
            check_exit, collect_output, decode_output, exit_code, spawn_command, start_termination,
        },
        process_exit_fence::{ProcessExitFence, TerminationTimings, UnconfirmedProcessExit},
        process_group::{ProcessGroupChild, warn_sweep_failure},
        stdout_frame::{StdoutFrameReadError, read_stdout_frame},
    },
    shared::{
        idle_session_purger::{
            DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS,
            IdleSessionPurger, purge_idle_sessions,
        },
        single_query_control::{SingleQueryControlOptions, with_single_query_control},
    },
};
use garcon_base::{
    errors::abort_error,
    event_loop::{microtask_hop, spawn_started},
    panic_containment::{PanicReport, test_fault},
};
use garcon_contract::chat_types::{ChatMessage, UserMessage};
use garcon_interface::{
    abort_signal::AbortSignal,
    execution::AgentRunningSession,
    host::AgentLogger,
    native_message_source::NativeSourced,
    producer::{AgentFinalResponse, AgentRunFailureDetail},
    resources::ExecutorResult,
    services::{AgentSteerFailureOutcome, AgentSteerRejectionReason, AgentSteerResult},
};
use garcon_js::{
    Clock,
    json::{self as js_json, Opaque, is_truthy},
    to_iso_string, trim,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::ChildStdin,
    sync::{Mutex, oneshot},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    amp_message::{
        convert_amp_message_to_chat_messages, get_assistant_content, get_user_text, tool_result,
    },
    amp_stream_input::build_amp_user_input,
    config::AmpConfig,
    runtime_types::{
        AmpExecutionRequest, AmpResumeRequest, AmpStartRequest, AmpStartedSession,
        assert_amp_execution_open, mark_amp_execution_started,
    },
};

pub const AMP_DEFAULT_FLAGS: &[&str] = &[
    "--no-ide",
    "--no-color",
    "--no-jetbrains",
    "--no-notifications",
];

fn default_model(model: &str) -> &str {
    if model.is_empty() { "medium" } else { model }
}

pub fn build_continue_args<'a>(id: &'a str, model: &'a str) -> Vec<&'a str> {
    let mut args = vec!["threads", "continue", id];
    args.extend_from_slice(AMP_DEFAULT_FLAGS);
    args.extend([
        "--dangerously-allow-all",
        "--stream-json-thinking",
        "--stream-json-input",
        "--mode",
        default_model(model),
        "-x",
    ]);
    args
}

pub fn parse_amp_thread_id(raw: &str) -> Option<&str> {
    raw.as_bytes()
        .windows(38)
        .enumerate()
        .find_map(|(index, candidate)| {
            (matches!(candidate[0], b'T' | b't')
                && candidate[1] == b'-'
                && candidate[2..].iter().enumerate().all(|(i, byte)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        *byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                }))
            .then(|| &raw[index..index + 38])
        })
}

async fn spawn_amp_command(
    args: &[&str],
    cwd: Option<&str>,
    has_input: bool,
    config: &AmpConfig,
) -> ExecutorResult<ProcessGroupChild> {
    let binary = config.binary()?;
    let stdin = if has_input {
        CommandStdin::Piped
    } else {
        CommandStdin::Null
    };
    let path = std::env::var_os("PATH");
    spawn_command(&binary, path.as_deref(), stdin, |command| {
        command.args(args).envs(std::env::vars_os());
        if let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()) {
            command.current_dir(cwd);
        }
    })
    .await
}

async fn run_amp_command(
    args: &[&str],
    cwd: Option<&str>,
    input: Option<&str>,
    config: &AmpConfig,
) -> ExecutorResult<String> {
    let child = spawn_amp_command(args, cwd, input.is_some(), config).await?;
    collect_output(child, input, "Amp", "Amp command").await
}

pub async fn create_thread(cwd: &str, config: &AmpConfig) -> ExecutorResult<String> {
    let raw = run_amp_command(&create_thread_args(), Some(cwd), None, config).await?;
    thread_id_from_output(&raw)
}

fn create_thread_args() -> Vec<&'static str> {
    let mut args = vec!["threads", "new"];
    args.extend_from_slice(AMP_DEFAULT_FLAGS);
    args
}

fn thread_id_from_output(raw: &str) -> ExecutorResult<String> {
    parse_amp_thread_id(raw).map(str::to_owned).ok_or_else(|| {
        let raw = trim(raw);
        format!(
            "Failed to parse Amp thread ID from output: {}",
            if raw.is_empty() {
                "(empty output)"
            } else {
                raw
            }
        )
        .into()
    })
}

async fn read_amp_pipe(pipe: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    if let Some(mut pipe) = pipe {
        pipe.read_to_end(&mut output).await?;
    }
    Ok(output)
}

pub async fn export_thread(
    id: &str,
    cwd: &str,
    signal: Option<&CancellationToken>,
    config: &AmpConfig,
) -> ExecutorResult<Value> {
    if id.is_empty() {
        return Err("threadId is required".into());
    }
    check_signal(signal)?;
    let mut args = vec!["threads", "export"];
    args.extend_from_slice(AMP_DEFAULT_FLAGS);
    args.push(id);
    let child = spawn_amp_command(&args, Some(cwd), false, config).await?;
    let wait = child.wait_with_output(warn_sweep_failure);
    let output = match signal {
        Some(signal) => tokio::select! {
            biased;
            () = signal.cancelled() => return Err(abort_error()),
            output = wait => output?,
        },
        None => wait.await?,
    };
    check_signal(signal)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    check_exit(
        exit_code(output.status),
        &stdout,
        &String::from_utf8_lossy(&output.stderr),
        "Amp command",
    )?;
    let parsed = tokio::task::spawn_blocking(move || {
        js_json::parse(&String::from_utf8_lossy(&output.stdout))
    })
    .await?;
    check_signal(signal)?;
    parsed.map_err(|_| "Amp thread export is not valid JSON".into())
}

pub async fn run_single_query(
    prompt: &str,
    options: &Value,
    signal: Option<AbortSignal>,
    config: &AmpConfig,
    logger: &dyn AgentLogger,
) -> ExecutorResult<String> {
    let cwd = options["cwd"].as_str();
    let model = default_model(options["model"].as_str().unwrap_or_default());
    let mut args = AMP_DEFAULT_FLAGS.to_vec();
    args.extend([
        "--dangerously-allow-all",
        "--stream-json-thinking",
        "--mode",
        model,
        "-x",
    ]);
    with_single_query_control(
        SingleQueryControlOptions {
            signal,
            timeout_ms: options.get("timeoutMs"),
        },
        |_| async move {
            let raw = match run_amp_command(&args, cwd, Some(prompt), config).await {
                Ok(raw) => raw,
                Err(error) => {
                    logger.error(
                        "Amp one-shot stdout read failed.",
                        Some(&fields([("error", json!(error.to_string()))])),
                    );
                    return Err(error);
                }
            };
            let mut text = Vec::new();
            for line in raw.split('\n') {
                if let Ok(message) = js_json::parse(line)
                    && message["type"] == "assistant"
                {
                    text.extend(
                        get_assistant_content(&message)
                            .iter()
                            .filter(|part| part["type"] == "text")
                            .filter_map(|part| part["text"].as_str())
                            .filter(|text| !trim(text).is_empty())
                            .map(str::to_owned),
                    );
                }
            }
            Ok(text.join("\n"))
        },
    )
    .await
}

type Session = Rc<SessionState>;
type Turn = Rc<TurnState>;
const COMMAND_DIAGNOSTICS: CommandDiagnostics = CommandDiagnostics {
    provider: "Amp",
    stdout_site: "amp_cli.read_stdout",
    abandoned_reader_site: "amp_cli.abandoned_reader",
    termination_site: "amp_cli.termination",
};

struct PendingEcho {
    text: String,
    acknowledge: Option<oneshot::Sender<AgentSteerResult>>,
    identity: Option<Rc<()>>,
}

struct TurnState {
    operation: AgentRuntimeOperation,
    logger: Rc<dyn AgentLogger>,
    session_id: String,
    started_at: i64,
    completed: CancellationToken,
    aborted: Cell<bool>,
    source_retired: Cell<bool>,
    stdin_closed: Cell<bool>,
    stdin: Mutex<Option<ChildStdin>>,
    delivery_reservations: Cell<usize>,
    pending_end: Cell<bool>,
    final_response: RefCell<Option<AgentFinalResponse>>,
    pending_echoes: RefCell<VecDeque<PendingEcho>>,
    hidden_tool_ids: RefCell<HashSet<String>>,
    process: RefCell<Option<Rc<CommandChild>>>,
    termination: RefCell<Option<Termination>>,
}

struct SessionState {
    id: String,
    chat_id: String,
    active: RefCell<Option<Turn>>,
    sources: RefCell<Vec<Turn>>,
    last_activity_at: Cell<i64>,
}

struct CapturedSteer {
    scope: Weak<Runtime>,
    session: Session,
    turn: Turn,
    consumed: Cell<bool>,
}

struct Runtime {
    config: Rc<AmpConfig>,
    logger: Rc<dyn AgentLogger>,
    clock: Rc<dyn Clock>,
    exits: ProcessExitFence,
    session_tasks: TaskTracker,
    stop_thread_creation: CancellationToken,
    sessions: RefCell<IndexMap<String, Session>>,
    idle_purger: IdleSessionPurger,
}

#[derive(Clone)]
pub struct AmpCliRuntime(Rc<Runtime>);

impl AmpCliRuntime {
    pub fn new(
        config: Rc<AmpConfig>,
        logger: Rc<dyn AgentLogger>,
        clock: Rc<dyn Clock>,
        timings: TerminationTimings,
    ) -> Self {
        Self(Rc::new(Runtime {
            config,
            logger,
            clock,
            exits: ProcessExitFence::new(timings),
            session_tasks: TaskTracker::new(),
            stop_thread_creation: CancellationToken::new(),
            sessions: RefCell::default(),
            idle_purger: IdleSessionPurger::default(),
        }))
    }

    fn session(&self, id: &str, chat_id: &str) -> Session {
        Rc::new(SessionState {
            id: id.to_owned(),
            chat_id: chat_id.to_owned(),
            active: RefCell::default(),
            sources: RefCell::default(),
            last_activity_at: Cell::new(self.0.clock.now_ms()),
        })
    }

    fn turn(&self, session_id: &str, operation: AgentRuntimeOperation) -> Turn {
        Rc::new(TurnState {
            operation,
            logger: self.0.logger.clone(),
            session_id: session_id.to_owned(),
            started_at: self.0.clock.now_ms(),
            completed: CancellationToken::new(),
            aborted: Cell::new(false),
            source_retired: Cell::new(false),
            stdin_closed: Cell::new(false),
            stdin: Mutex::new(None),
            delivery_reservations: Cell::new(0),
            pending_end: Cell::new(false),
            final_response: RefCell::default(),
            pending_echoes: RefCell::default(),
            hidden_tool_ids: RefCell::default(),
            process: RefCell::default(),
            termination: RefCell::default(),
        })
    }

    fn assert_admitting(&self) -> ExecutorResult<()> {
        if self.0.session_tasks.is_closed() {
            return Err("Amp runtime has shut down".into());
        }
        Ok(())
    }

    async fn create_runtime_thread(&self, cwd: &str, chat_id: &str) -> ExecutorResult<String> {
        self.assert_admitting()?;
        let key = format!("thread creation for chat {chat_id}");
        self.0.exits.assert_clear(&key)?;
        let mut child =
            spawn_amp_command(&create_thread_args(), Some(cwd), false, &self.0.config).await?;
        // Every settled return disarms this; only an unwind kills the creation process.
        let kill_on_unwind = ChildKillGuard::new_process_group(child.pid());
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();
        let process = Rc::new(CommandChild::supervise(
            child,
            Some(kill_on_unwind.disarm_handle()),
        ));
        let created = async {
            test_fault::maybe_panic("amp_cli.thread_creation");
            let output = async {
                tokio::join!(process.wait(), read_amp_pipe(stdout), read_amp_pipe(stderr))
            };
            let (code, stdout, stderr) = tokio::select! {
                biased;
                () = self.0.stop_thread_creation.cancelled() => {
                    // Register the native writer before releasing its tracked creation task.
                    drop(self.0.exits.terminate(&key, process.clone(), || {}));
                    return Err("Amp runtime has shut down".into());
                }
                output = output => output,
            };
            let code = code.map_err(|_| {
                drop(self.0.exits.terminate(&key, process.clone(), || {}));
                io::Error::other("Amp command exit was not observed")
            })?;
            thread_id_from_output(&decode_output(code, &stdout?, &stderr?, "Amp command")?)
        }
        .await;
        kill_on_unwind.disarm();
        created
    }

    pub async fn start_session(
        &self,
        request: AmpStartRequest,
    ) -> ExecutorResult<AmpStartedSession> {
        let execution = &request.execution;
        assert_amp_execution_open(execution)?;
        self.assert_admitting()?;
        if execution.chat_id.is_empty() {
            return Err("chatId is required when starting an Amp session".into());
        }
        let cwd = execution.project_path.clone();
        let chat_id = execution.chat_id.clone();
        let runtime = self.clone();
        let id = spawn_started(
            self.0
                .session_tasks
                .track_future(async move { runtime.create_runtime_thread(&cwd, &chat_id).await }),
        )
        .await??;
        assert_amp_execution_open(execution)?;
        self.assert_admitting()?;
        if self
            .0
            .sessions
            .borrow()
            .get(&id)
            .is_some_and(|session| session.chat_id != execution.chat_id)
        {
            return Err(format!("Amp thread {id} is already bound to another chat").into());
        }
        let session = self.session(&id, &execution.chat_id);
        let turn = self.turn(&session.id, execution.operation.clone());
        session.active.replace(Some(turn.clone()));
        let started = AmpStartedSession {
            agent_session_id: id.clone(),
            native_path: create_artificial_native_path(Some("amp"), Some(&id)),
        };
        if let Some(activate) = &request.on_session_activated {
            activate(&started)?;
        }
        self.0.sessions.borrow_mut().insert(id, session.clone());
        self.launch_turn(&session, &turn, &request, true).await?;
        let superseded: Vec<_> = self
            .0
            .sessions
            .borrow()
            .values()
            .filter(|other| !Rc::ptr_eq(&session, other) && other.chat_id == session.chat_id)
            .cloned()
            .collect();
        for old in superseded {
            self.retire_session(&old);
        }
        publish(&turn, AgentRuntimeEvent::Steerable);
        Ok(started)
    }

    pub async fn run_turn(&self, request: AmpResumeRequest) -> ExecutorResult<()> {
        let id = &request.agent_session_id;
        let execution = &request.start.execution;
        assert_amp_execution_open(execution)?;
        self.assert_admitting()?;
        if id.is_empty() {
            return Err("Cannot resume without thread ID".into());
        }
        if execution.chat_id.is_empty() {
            return Err("Cannot resume without chat ID".into());
        }
        self.0
            .exits
            .wait(id, execution.admission.as_deref())
            .await?;
        assert_amp_execution_open(execution)?;
        self.assert_admitting()?;
        self.0.exits.assert_clear(id)?;
        let current = self.0.sessions.borrow().get(id).cloned();
        let session = if let Some(session) = current {
            if session.chat_id != execution.chat_id {
                return Err("Chat ID mismatch".into());
            }
            if session.active.borrow().is_some() {
                return Err(format!("Session {id} is already running").into());
            }
            session
        } else {
            let session = self.session(id, &execution.chat_id);
            self.0
                .sessions
                .borrow_mut()
                .insert(id.clone(), session.clone());
            session
        };
        let turn = self.turn(&session.id, execution.operation.clone());
        session.active.replace(Some(turn.clone()));
        session.last_activity_at.set(turn.started_at);
        self.launch_turn(&session, &turn, &request.start, false)
            .await?;
        publish(&turn, AgentRuntimeEvent::Steerable);
        turn.completed.cancelled().await;
        Ok(())
    }

    async fn launch_turn(
        &self,
        session: &Session,
        turn: &Turn,
        request: &AmpStartRequest,
        new_session: bool,
    ) -> ExecutorResult<()> {
        let execution = &request.execution;
        let signal = execution
            .admission
            .as_ref()
            .map(|admission| admission.signal());
        let launched = async {
            mark_amp_execution_started(execution).await?;
            assert_turn_open(turn, execution)?;
            self.spawn_amp(session, turn, request).await?;
            assert_turn_open(turn, execution)
        }
        .await;
        if let Err(error) = &launched {
            turn.source_retired.set(true);
            session.last_activity_at.set(self.0.clock.now_ms());
            drop(self.terminate(session, turn));
            if new_session {
                remove_current(&self.0.sessions, &session.id, session);
            }
            if !signal.is_some_and(CancellationToken::is_cancelled) {
                publish_end(turn, provider_failure(format!("Amp spawn failed: {error}")));
            }
        }
        launched
    }

    async fn spawn_amp(
        &self,
        session: &Session,
        turn: &Turn,
        request: &AmpStartRequest,
    ) -> ExecutorResult<()> {
        let args = build_continue_args(&session.id, &request.execution.model);
        let binary = self.0.config.binary()?;
        self.0.logger.info(
            "Spawning Amp.",
            Some(&fields([
                ("binary", json!(binary)),
                ("arguments", json!(args)),
            ])),
        );
        let path = std::env::var_os("PATH");
        let mut child = spawn_command(&binary, path.as_deref(), CommandStdin::Piped, |command| {
            command.args(args.as_slice()).envs(std::env::vars_os());
            if !request.execution.project_path.is_empty() {
                command.current_dir(&request.execution.project_path);
            }
        })
        .await?;
        *turn.stdin.lock().await = child.take_stdin();
        let (child, readers) =
            CommandReaders::supervise(child, "Amp process stdout is unavailable")?;
        turn.process.replace(Some(child.clone()));
        session.sources.borrow_mut().push(turn.clone());
        readers.start(
            &COMMAND_DIAGNOSTICS,
            self.0.logger.clone(),
            {
                let (runtime, session, turn, child) =
                    (self.clone(), session.clone(), turn.clone(), child.clone());
                move |stdout| async move {
                    runtime
                        .read_stdout(session, turn, child, stdout, Self::MAX_STDOUT_FRAME_BYTES)
                        .await;
                }
            },
            {
                let id = session.id.clone();
                move || id
            },
            {
                let (runtime, session, turn, child) =
                    (self.clone(), session.clone(), turn.clone(), child.clone());
                move |report| runtime.fail_abandoned_reader(&session, &turn, child, report)
            },
        );
        let signal = request
            .execution
            .admission
            .as_ref()
            .map(|admission| admission.signal());
        assert_amp_execution_open(&request.execution)?;
        turn.pending_echoes.borrow_mut().push_back(PendingEcho {
            text: request.command.clone(),
            acknowledge: None,
            identity: None,
        });
        let frame = build_amp_user_input(
            &request.command,
            &uuid::Uuid::new_v4().to_string(),
            &request.execution.attachments,
            false,
        );
        let result = {
            let sending = write_input(turn, &frame);
            tokio::pin!(sending);
            match signal {
                None => sending.await,
                Some(signal) => tokio::select! {
                    biased;
                    () = signal.cancelled() => {
                        drop(self.terminate(session, turn));
                        sending.await
                    }
                    result = &mut sending => result,
                },
            }
        };
        if let Err(error) = result {
            return Err(child
                .prompt_failure("Amp", error, &turn.aborted, signal)
                .await);
        }
        assert_amp_execution_open(&request.execution)
    }

    const MAX_STDOUT_FRAME_BYTES: usize = 16 * 1024 * 1024;

    async fn read_stdout(
        &self,
        session: Session,
        turn: Turn,
        child: Rc<CommandChild>,
        stdout: impl AsyncRead + Unpin,
        max_bytes: usize,
    ) {
        let mut stdout = BufReader::new(stdout);
        let mut bytes = Vec::new();
        let mut first = true;
        loop {
            match read_stdout_frame(&mut stdout, &mut bytes, max_bytes).await {
                Ok(true) => {}
                Ok(false) => break,
                Err(StdoutFrameReadError::TooLarge(error)) => {
                    self.fail_reader(&session, &turn, child, format!("Amp CLI {error}"));
                    return;
                }
                Err(StdoutFrameReadError::Io(error)) => {
                    if !turn.aborted.get() {
                        self.0.logger.error(
                            "Amp stdout read failed.",
                            Some(&fields([
                                ("sessionId", json!(session.id)),
                                ("error", json!(error.to_string())),
                            ])),
                        );
                    }
                    break;
                }
            }
            let text = String::from_utf8_lossy(&bytes);
            let text = if std::mem::take(&mut first) {
                text.strip_prefix('\u{feff}').unwrap_or(&text)
            } else {
                &text
            };
            if trim(text).is_empty() {
                continue;
            }
            match js_json::parse(text) {
                Ok(value) => self.route_message(&session, &turn, &value),
                Err(_) => self.0.logger.warn(
                    "Amp emitted invalid JSON.",
                    Some(&fields([("sessionId", json!(session.id))])),
                ),
            }
        }
        let exit = child.wait().await;
        if exit.is_err() && turn.termination.borrow().is_none() {
            drop(self.0.exits.terminate(&session.id, child, || {}));
        }
        let code = exit.unwrap_or(1);
        self.0.logger.info(
            "Amp process exited.",
            Some(&fields([
                ("sessionId", json!(session.id)),
                ("exitCode", json!(code)),
            ])),
        );
        if !turn.completed.is_cancelled() && turn.termination.borrow().is_none() {
            if turn.aborted.get() {
                self.complete_turn(&session, &turn);
            } else {
                self.fail_turn(
                    &session,
                    &turn,
                    format!("Amp process exited before result (code {code})"),
                );
            }
        }
        settle_echoes(
            &turn,
            unknown_steer(format!(
                "Amp process exited before acknowledging steering (code {code})"
            )),
        );
        self.retire_source(&session, &turn);
    }

    /// Settles a turn whose reader ended unsettled as one whose process exited early.
    fn fail_abandoned_reader(
        &self,
        session: &Session,
        turn: &Turn,
        child: Rc<CommandChild>,
        report: Option<&PanicReport>,
    ) {
        let message = report.map_or_else(
            || "Amp stdout reader stopped".to_owned(),
            PanicReport::summary,
        );
        self.fail_reader(session, turn, child, message);
    }

    fn fail_reader(
        &self,
        session: &Session,
        turn: &Turn,
        child: Rc<CommandChild>,
        message: String,
    ) {
        if turn.termination.borrow().is_none() {
            // Fences the next launch until the killed child's exit is observed.
            drop(self.0.exits.terminate(&session.id, child, || {}));
        }
        if !turn.completed.is_cancelled() && turn.termination.borrow().is_none() {
            if turn.aborted.get() {
                self.complete_turn(session, turn);
            } else {
                self.fail_turn(session, turn, message.clone());
            }
        }
        settle_echoes(turn, unknown_steer(message));
        self.retire_source(session, turn);
    }

    fn route_message(&self, session: &Session, turn: &Turn, message: &Value) {
        test_fault::maybe_panic("amp_cli.route_message");
        if turn.source_retired.get() {
            return;
        }
        match message["type"].as_str() {
            Some("system") => {
                if message["subtype"] == "init" {
                    let observed = message["thread_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .or_else(|| message["session_id"].as_str());
                    self.0.logger.info(
                        "Amp session initialized.",
                        Some(&fields([
                            ("sessionId", json!(session.id)),
                            ("threadId", json!(observed)),
                        ])),
                    );
                }
            }
            Some("assistant") => {
                let end = message["message"]["stop_reason"] == "end_turn";
                let text = get_assistant_content(message)
                    .iter()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>();
                turn.final_response
                    .replace((end && !text.is_empty()).then(|| AgentFinalResponse::Text {
                        text: text.join("\n\n"),
                    }));
                if let Ok(timestamp) = to_iso_string(self.0.clock.now_ms()) {
                    let messages = convert_amp_message_to_chat_messages(
                        &timestamp,
                        message,
                        &mut turn.hidden_tool_ids.borrow_mut(),
                    );
                    if !messages.is_empty() {
                        publish_messages(turn, messages);
                    }
                }
                if end {
                    self.request_end(session, turn);
                }
            }
            Some("result") => {
                if is_truthy(&message["is_error"]) {
                    self.fail_turn(
                        session,
                        turn,
                        message["error"]
                            .as_str()
                            .filter(|error| !error.is_empty())
                            .unwrap_or("Amp execution failed")
                            .to_owned(),
                    );
                } else {
                    self.finish_turn(session, turn);
                }
            }
            Some("user") => {
                let text = get_user_text(message);
                let matches_echo = !text.is_empty()
                    && turn
                        .pending_echoes
                        .borrow()
                        .front()
                        .is_some_and(|echo| echo.text == text);
                if matches_echo {
                    let echo = turn.pending_echoes.borrow_mut().pop_front();
                    turn.pending_end.set(false);
                    turn.final_response.take();
                    if let Some(send) = echo.and_then(|echo| echo.acknowledge) {
                        let _ = send.send(AgentSteerResult::Accepted);
                    }
                } else if !trim(&text).is_empty() {
                    turn.pending_end.set(false);
                    turn.final_response.take();
                    if let Ok(timestamp) = to_iso_string(self.0.clock.now_ms()) {
                        publish_messages(
                            turn,
                            [ChatMessage::User(UserMessage {
                                timestamp,
                                content: text,
                                images: None,
                                metadata: None,
                                presentation: None,
                            })],
                        );
                    }
                }
                if let Ok(timestamp) = to_iso_string(self.0.clock.now_ms()) {
                    let results: Vec<_> = get_assistant_content(message)
                        .iter()
                        .filter(|part| {
                            part["type"] == "tool_result"
                                && !part["tool_use_id"]
                                    .as_str()
                                    .is_some_and(|id| turn.hidden_tool_ids.borrow_mut().remove(id))
                        })
                        .map(|part| tool_result(&timestamp, part))
                        .collect();
                    if !results.is_empty() {
                        publish_messages(turn, results);
                    }
                }
            }
            kind => self.0.logger.info(
                "Amp emitted an unrecognized message type.",
                Some(&fields([
                    ("sessionId", json!(session.id)),
                    ("type", json!(kind)),
                ])),
            ),
        }
    }

    fn complete_turn(&self, session: &Session, turn: &Turn) {
        if turn.completed.is_cancelled() {
            return;
        }
        session.last_activity_at.set(self.0.clock.now_ms());
        if session
            .active
            .borrow()
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, turn))
        {
            session.active.take();
        }
        turn.completed.cancel();
    }

    fn request_end(&self, session: &Session, turn: &Turn) {
        if turn.completed.is_cancelled() {
            return;
        }
        if turn.delivery_reservations.get() != 0 {
            turn.pending_end.set(true);
        } else {
            self.finish_turn(session, turn);
        }
    }

    fn finish_turn(&self, session: &Session, turn: &Turn) {
        if turn.completed.is_cancelled() || turn.termination.borrow().is_some() {
            return;
        }
        self.complete_turn(session, turn);
        let final_response = (!turn.aborted.get())
            .then(|| turn.final_response.borrow().clone())
            .flatten();
        publish_end(turn, ProviderRunOutcome::Finished { final_response });
        self.close_stdin(turn);
    }

    fn fail_turn(&self, session: &Session, turn: &Turn, message: String) {
        if turn.completed.is_cancelled() || turn.termination.borrow().is_some() {
            return;
        }
        self.complete_turn(session, turn);
        publish_end(turn, provider_failure(message.clone()));
        settle_echoes(turn, unknown_steer(message));
        self.close_stdin(turn);
    }

    fn close_stdin(&self, turn: &Turn) {
        if turn.stdin_closed.replace(true) {
            return;
        }
        let turn = turn.clone();
        let logger = self.0.logger.clone();
        spawn_started(async move {
            if let Some(mut stdin) = turn.stdin.lock().await.take()
                && let Err(error) = stdin.shutdown().await
            {
                logger.warn(
                    "Amp stdin close failed.",
                    Some(&fields([("error", json!(error.to_string()))])),
                );
            }
        });
    }

    pub fn capture_steer_target(&self, id: &str) -> Option<RuntimeSteerTarget> {
        let session = self.0.sessions.borrow().get(id).cloned()?;
        let turn = session.active.borrow().clone()?;
        is_steerable(&session, &turn).then(|| {
            Rc::new(CapturedSteer {
                scope: Rc::downgrade(&self.0),
                session,
                turn,
                consumed: Cell::new(false),
            }) as RuntimeSteerTarget
        })
    }

    pub async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        let runtime = self.clone();
        // The acknowledgement or process exit settles a dispatched write even if its caller disconnects.
        spawn_started(async move { runtime.steer_owned(request).await }).await?
    }

    async fn steer_owned(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        if trim(&request.input).is_empty() {
            return Ok(AgentSteerResult::Rejected {
                reason: AgentSteerRejectionReason::InvalidInput,
                message: "Amp steering input is empty".to_owned(),
            });
        }
        let Some(target) = request
            .target
            .as_ref()
            .and_then(|target| target.downcast_ref::<CapturedSteer>())
            .filter(|target| {
                target.scope.ptr_eq(&Rc::downgrade(&self.0)) && !target.consumed.replace(true)
            })
        else {
            return Ok(no_active());
        };
        if let Some(result) = self.reject_steer(&request, target) {
            return Ok(result);
        }
        let turn = &target.turn;
        turn.delivery_reservations
            .set(turn.delivery_reservations.get() + 1);
        let result = async {
            let prepared = (request.prepare_delivery)().await;
            // Preparation and writing keep the original's microtask boundary, including on failure.
            microtask_hop().await;
            prepared?;
            if let Some(result) = self.reject_steer(&request, target) {
                return Ok(result);
            }
            let (acknowledge, confirmed) = oneshot::channel();
            let identity = Rc::new(());
            turn.pending_echoes.borrow_mut().push_back(PendingEcho {
                text: request.input.clone(),
                acknowledge: Some(acknowledge),
                identity: Some(identity.clone()),
            });
            let input = build_amp_user_input(&request.input, &request.client_message_id, &[], true);
            let written = write_input(turn, &input).await;
            microtask_hop().await;
            if let Err(error) = written {
                turn.pending_echoes.borrow_mut().retain(|echo| {
                    echo.identity
                        .as_ref()
                        .is_none_or(|id| !Rc::ptr_eq(id, &identity))
                });
                return Ok(unknown_steer(error.to_string()));
            }
            Ok(confirmed.await.unwrap_or_else(|_| {
                unknown_steer("Amp process exited before acknowledging steering".to_owned())
            }))
        }
        .await;
        turn.delivery_reservations
            .set(turn.delivery_reservations.get() - 1);
        if turn.pending_end.get() {
            self.request_end(&target.session, turn);
        }
        result
    }

    fn reject_steer(
        &self,
        request: &RuntimeSteerRequest,
        target: &CapturedSteer,
    ) -> Option<AgentSteerResult> {
        let current = self.0.sessions.borrow();
        if !current
            .get(&request.agent_session_id)
            .is_some_and(|session| Rc::ptr_eq(session, &target.session))
        {
            return Some(no_active());
        }
        if target.session.chat_id != request.chat_id || !is_steerable(&target.session, &target.turn)
        {
            return Some(AgentSteerResult::Rejected {
                reason: AgentSteerRejectionReason::TurnChanged,
                message: "The active Amp turn changed".to_owned(),
            });
        }
        None
    }

    pub async fn export_thread(
        &self,
        id: &str,
        cwd: &str,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Value> {
        export_thread(id, cwd, signal, &self.0.config).await
    }

    pub async fn abort(&self, id: &str) -> ExecutorResult<bool> {
        let session = self.0.sessions.borrow().get(id).cloned();
        let Some(session) = session else {
            return Ok(false);
        };
        let turn = session.active.borrow().clone();
        let Some(turn) = turn.filter(|turn| turn.process.borrow().is_some()) else {
            return Ok(false);
        };
        turn.aborted.set(true);
        settle_echoes(
            &turn,
            unknown_steer("Amp turn was interrupted before steering was acknowledged".to_owned()),
        );
        self.terminate(&session, &turn).await.map_err(Into::into)
    }

    fn terminate(&self, session: &Session, turn: &Turn) -> Termination {
        start_termination(
            &turn.termination,
            &COMMAND_DIAGNOSTICS,
            self.0.logger.clone(),
            || {
                turn.aborted.set(true);
                let process = turn.process.borrow().clone();
                let Some(process) = process else {
                    self.retire_source(session, turn);
                    self.complete_turn(session, turn);
                    return None;
                };
                let settled = self.0.exits.terminate(&session.id, process, {
                    let (runtime, session, turn) = (self.clone(), session.clone(), turn.clone());
                    move || {
                        runtime.retire_source(&session, &turn);
                        runtime.complete_turn(&session, &turn);
                    }
                });
                Some((session.id.clone(), settled))
            },
        )
    }

    fn retire_source(&self, session: &Session, turn: &Turn) {
        turn.source_retired.set(true);
        turn.process.take();
        session
            .sources
            .borrow_mut()
            .retain(|old| !Rc::ptr_eq(old, turn));
        self.close_stdin(turn);
    }

    fn retire_session(&self, session: &Session) {
        for turn in take_session_sources(&session.sources, &session.active) {
            turn.source_retired.set(true);
            turn.aborted.set(true);
            settle_echoes(
                &turn,
                unknown_steer(
                    "Amp session was retired before steering was acknowledged".to_owned(),
                ),
            );
            let termination = self.terminate(session, &turn);
            if !turn.completed.is_cancelled() {
                let (runtime, session) = (self.clone(), session.clone());
                self.0.session_tasks.spawn_local(async move {
                    let _ = termination.await;
                    // A retired turn releases its waiter even if its exit stays fenced.
                    runtime.complete_turn(&session, &turn);
                });
            }
        }
        remove_current(&self.0.sessions, &session.id, session);
    }

    pub fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.0
            .sessions
            .borrow()
            .values()
            .filter_map(|session| {
                Some(AgentRunningSession {
                    agent_session_id: session.id.clone(),
                    status: Some("running".to_owned()),
                    started_at: to_iso_string(session.active.borrow().as_ref()?.started_at).ok(),
                })
            })
            .collect()
    }

    pub fn release_session(&self, chat_id: &str, id: Option<&str>) {
        if let Some(session) = session_for_chat(&self.0.sessions, id, chat_id, |s| &s.chat_id) {
            self.retire_session(&session);
        }
    }

    pub fn start_purge_timer(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0
            .idle_purger
            .start(DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS, move || {
                let Some(runtime) = weak.upgrade() else {
                    return;
                };
                let runtime = Self(runtime);
                let sessions = runtime.0.sessions.borrow().clone();
                purge_idle_sessions(
                    sessions,
                    |session| session.active.borrow().is_some(),
                    |session| session.last_activity_at.get(),
                    |_, session| runtime.retire_session(&session),
                    runtime.0.clock.now_ms(),
                    DEFAULT_IDLE_SESSION_MAX_AGE_MS,
                );
            });
    }

    pub fn shutdown(
        &self,
    ) -> impl std::future::Future<Output = Result<(), UnconfirmedProcessExit>> + use<> {
        self.0.session_tasks.close();
        self.0.stop_thread_creation.cancel();
        self.0.idle_purger.stop();
        for session in self.0.sessions.take().into_values() {
            self.retire_session(&session);
        }
        let runtime = self.clone();
        async move {
            runtime.0.session_tasks.wait().await;
            runtime.0.exits.drain().await
        }
    }
}

fn assert_turn_open(turn: &Turn, execution: &AmpExecutionRequest) -> ExecutorResult<()> {
    assert_amp_execution_open(execution)?;
    if turn.aborted.get() {
        return Err("Amp session was retired before launch".into());
    }
    Ok(())
}

fn is_steerable(session: &Session, turn: &Turn) -> bool {
    session
        .active
        .borrow()
        .as_ref()
        .is_some_and(|active| Rc::ptr_eq(active, turn))
        && !turn.completed.is_cancelled()
        && !turn.aborted.get()
        && !turn.source_retired.get()
        && !turn.stdin_closed.get()
        && turn.process.borrow().is_some()
}

async fn write_input(turn: &Turn, input: &str) -> ExecutorResult<()> {
    let mut stdin = turn.stdin.lock().await;
    let stdin = stdin
        .as_mut()
        .filter(|_| !turn.stdin_closed.get())
        .ok_or("Amp process stdin is unavailable")?;
    stdin.write_all(input.as_bytes()).await?;
    Ok(())
}

fn settle_echoes(turn: &Turn, result: AgentSteerResult) {
    for echo in turn.pending_echoes.take() {
        if let Some(send) = echo.acknowledge {
            let _ = send.send(result.clone());
        }
    }
}

fn no_active() -> AgentSteerResult {
    AgentSteerResult::Rejected {
        reason: AgentSteerRejectionReason::NoActiveTurn,
        message: "No active Amp turn".to_owned(),
    }
}

fn unknown_steer(message: String) -> AgentSteerResult {
    AgentSteerResult::Failed {
        outcome: AgentSteerFailureOutcome::Unknown,
        message,
    }
}

fn publish(turn: &Turn, event: AgentRuntimeEvent) {
    // A publisher failure must not leave a turn waiting for settlement.
    let event_type = runtime_event_type(&event);
    if let Err(report) = publish_contained(&turn.operation.publish, event) {
        report.warn_agent(
            &*turn.logger,
            "Amp publisher rejected an event.",
            &[
                ("sessionId", json!(turn.session_id)),
                ("eventType", json!(event_type)),
            ],
        );
    }
}

fn publish_messages(turn: &Turn, rows: impl IntoIterator<Item = ChatMessage>) {
    publish(
        turn,
        AgentRuntimeEvent::Rows {
            rows: runtime_rows(rows.into_iter().map(NativeSourced::new)),
        },
    );
}

fn publish_end(turn: &Turn, outcome: ProviderRunOutcome) {
    publish(
        turn,
        AgentRuntimeEvent::RunEnded {
            run_id: turn.operation.run_id.clone(),
            outcome,
            working_directory: None,
        },
    );
}

fn provider_failure(message: String) -> ProviderRunOutcome {
    ProviderRunOutcome::Failed {
        error: Some(AgentRunFailureDetail {
            code: "PROVIDER_FAILURE".to_owned(),
            message: Some(message),
        }),
    }
}

fn fields<const N: usize>(entries: [(&str, Value); N]) -> IndexMap<String, Opaque> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.into()))
        .collect()
}
