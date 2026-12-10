#[cfg(all(test, unix))]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    io,
    rc::Rc,
};

use garcon_agents_common::{
    chats::artificial_native_path::create_artificial_native_path,
    cli_turn::{
        CliTurnProtocol, CliTurnSteering, TurnEnd,
        request::{CliExecutionRequest, CliResumeRequest, CliStartRequest, CliStartedSession},
        runtime::{
            CliSession, CliTurn, CliTurnRuntime, WeakCliTurnRuntime, fields, provider_failure,
        },
    },
    execution::admission::check_signal,
    execution::runtime_events::{
        AgentRuntimeEvent, ProviderRunOutcome, RuntimeSteerRequest, RuntimeSteerTarget,
    },
    lifecycle::{
        child_kill_guard::ChildKillGuard,
        command_runner::{
            CommandChild, CommandDiagnostics, CommandStdin, check_exit, collect_output,
            decode_output, exit_code, spawn_command,
        },
        process_group::{ProcessGroupChild, warn_sweep_failure},
    },
    shared::single_query_control::{SingleQueryControlOptions, with_single_query_control},
};
use garcon_base::{
    errors::abort_error,
    event_loop::{microtask_hop, spawn_started},
    panic_containment::test_fault,
};
use garcon_contract::chat_types::{ChatMessage, UserMessage};
use garcon_interface::{
    abort_signal::AbortSignal,
    host::AgentLogger,
    producer::AgentFinalResponse,
    resources::ExecutorResult,
    services::{AgentSteerFailureOutcome, AgentSteerRejectionReason, AgentSteerResult},
};
use garcon_js::{
    json::{self as js_json, is_truthy},
    to_iso_string, trim,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::ChildStdin,
    sync::{Mutex, oneshot},
};
use tokio_util::sync::CancellationToken;

use crate::{
    amp_message::{
        convert_amp_message_to_chat_messages, get_assistant_content, get_user_text, tool_result,
    },
    amp_stream_input::build_amp_user_input,
    config::AmpConfig,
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

const COMMAND_DIAGNOSTICS: CommandDiagnostics = CommandDiagnostics {
    provider: "Amp",
    stdout_site: "amp_cli.read_stdout",
    abandoned_reader_site: "amp_cli.abandoned_reader",
    termination_site: "amp_cli.termination",
};

pub type AmpCliRuntime = CliTurnRuntime<AmpProtocol>;
type Session = Rc<CliSession<AmpProtocol>>;
type Turn = Rc<CliTurn<AmpProtocol>>;

pub struct AmpProtocol {
    config: Rc<AmpConfig>,
}

impl AmpProtocol {
    pub fn new(config: Rc<AmpConfig>) -> Self {
        Self { config }
    }

    pub async fn export_thread(
        &self,
        id: &str,
        cwd: &str,
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<Value> {
        export_thread(id, cwd, signal, &self.config).await
    }
}

struct PendingEcho {
    text: String,
    acknowledge: Option<oneshot::Sender<AgentSteerResult>>,
    identity: Option<Rc<()>>,
}

#[derive(Default)]
pub struct AmpTurn {
    stdin_closed: Cell<bool>,
    stdin: Rc<Mutex<Option<ChildStdin>>>,
    delivery_reservations: Cell<usize>,
    pending_end: Cell<bool>,
    final_response: RefCell<Option<AgentFinalResponse>>,
    pending_echoes: RefCell<VecDeque<PendingEcho>>,
    hidden_tool_ids: RefCell<HashSet<String>>,
}

struct CapturedSteer {
    scope: WeakCliTurnRuntime<AmpProtocol>,
    session: Session,
    turn: Turn,
    consumed: Cell<bool>,
}

impl CliTurnProtocol for AmpProtocol {
    type Turn = AmpTurn;

    const DIAGNOSTICS: &'static CommandDiagnostics = &COMMAND_DIAGNOSTICS;
    const MISSING_STDOUT: &'static str = "Amp process stdout is unavailable";

    async fn start_session(
        runtime: &AmpCliRuntime,
        request: CliStartRequest,
    ) -> ExecutorResult<CliStartedSession> {
        request.execution.assert_open()?;
        runtime.assert_admitting()?;
        let owner = runtime.clone();
        spawn_started(runtime.track(async move { start_session_owned(&owner, request).await }))
            .await?
    }

    async fn run_turn(runtime: &AmpCliRuntime, request: CliResumeRequest) -> ExecutorResult<()> {
        let id = &request.agent_session_id;
        let execution = &request.start.execution;
        execution.assert_open()?;
        runtime.assert_admitting()?;
        if id.is_empty() {
            return Err("Cannot resume without thread ID".into());
        }
        if execution.chat_id.is_empty() {
            return Err("Cannot resume without chat ID".into());
        }
        let admission = execution.admission.as_deref();
        runtime.exits().wait(id, admission).await?;
        execution.assert_open()?;
        runtime.check_resumable(id, &execution.chat_id)?;
        runtime.exits().wait(id, admission).await?;
        execution.assert_open()?;
        runtime.assert_admitting()?;
        runtime.exits().assert_clear(id)?;
        runtime.check_resumable(id, &execution.chat_id)?;
        let session = runtime
            .session(id)
            .unwrap_or_else(|| runtime.new_session(id, &execution.chat_id));
        let turn = runtime.new_turn(execution.operation.clone(), AmpTurn::default(), None);
        session.activate(turn.clone());
        session.touch(runtime.now_ms());
        runtime.insert_session(id.clone(), session.clone());
        launch_turn(runtime, &session, &turn, &request.start, false).await?;
        runtime.publish(&session, &turn, AgentRuntimeEvent::Steerable);
        turn.completed().await;
        Ok(())
    }

    async fn route(
        runtime: &AmpCliRuntime,
        session: &Session,
        turn: &Turn,
        frame: &Value,
    ) -> ExecutorResult<()> {
        route_message(runtime, session, turn, frame);
        Ok(())
    }

    fn exited_before_end(code: i32) -> String {
        format!("Amp process exited before result (code {code})")
    }

    fn turn_ended(runtime: &AmpCliRuntime, turn: &CliTurn<Self>, end: TurnEnd<'_>) {
        let state = turn.state();
        match end {
            TurnEnd::Completed => {}
            TurnEnd::Failed(message) => {
                settle_echoes(state, unknown_steer(message.to_owned()));
                close_stdin(runtime, state);
            }
            TurnEnd::Aborted => settle_echoes(
                state,
                unknown_steer(
                    "Amp turn was interrupted before steering was acknowledged".to_owned(),
                ),
            ),
            TurnEnd::Retired => settle_echoes(
                state,
                unknown_steer(
                    "Amp session was retired before steering was acknowledged".to_owned(),
                ),
            ),
            TurnEnd::SourceRetired => close_stdin(runtime, state),
            TurnEnd::ReaderFailed(message) => {
                settle_echoes(state, unknown_steer(message.to_owned()));
            }
            TurnEnd::ProcessExited(code) => settle_echoes(
                state,
                unknown_steer(format!(
                    "Amp process exited before acknowledging steering (code {code})"
                )),
            ),
        }
    }
}

impl CliTurnSteering for AmpProtocol {
    fn capture_steer_target(runtime: &AmpCliRuntime, id: &str) -> Option<RuntimeSteerTarget> {
        let session = runtime.session(id)?;
        let turn = session.active_turn()?;
        is_steerable(&session, &turn).then(|| {
            Rc::new(CapturedSteer {
                scope: runtime.downgrade(),
                session,
                turn,
                consumed: Cell::new(false),
            }) as RuntimeSteerTarget
        })
    }

    async fn steer(
        runtime: &AmpCliRuntime,
        request: RuntimeSteerRequest,
    ) -> ExecutorResult<AgentSteerResult> {
        let runtime = runtime.clone();
        spawn_started(async move { steer_owned(&runtime, request).await }).await?
    }
}

async fn start_session_owned(
    runtime: &AmpCliRuntime,
    request: CliStartRequest,
) -> ExecutorResult<CliStartedSession> {
    let execution = &request.execution;
    if execution.chat_id.is_empty() {
        return Err("chatId is required when starting an Amp session".into());
    }
    let id = create_runtime_thread(runtime, &execution.project_path, &execution.chat_id).await?;
    execution.assert_open()?;
    runtime.assert_admitting()?;
    if runtime.bound_to_other_chat(&id, &execution.chat_id) {
        return Err(format!("Amp thread {id} is already bound to another chat").into());
    }
    let session = runtime.new_session(&id, &execution.chat_id);
    let turn = runtime.new_turn(execution.operation.clone(), AmpTurn::default(), None);
    session.activate(turn.clone());
    let started = CliStartedSession {
        agent_session_id: id.clone(),
        native_path: create_artificial_native_path(Some("amp"), Some(&id)),
    };
    if let Some(activate) = &request.on_session_activated {
        activate(&started)?;
    }
    runtime.insert_session(id, session.clone());
    launch_turn(runtime, &session, &turn, &request, true).await?;
    runtime.retire_superseded(&session);
    runtime.publish(&session, &turn, AgentRuntimeEvent::Steerable);
    Ok(started)
}

async fn create_runtime_thread(
    runtime: &AmpCliRuntime,
    cwd: &str,
    chat_id: &str,
) -> ExecutorResult<String> {
    runtime.assert_admitting()?;
    let key = format!("thread creation for chat {chat_id}");
    runtime.exits().assert_clear(&key)?;
    let mut child = spawn_amp_command(
        &create_thread_args(),
        Some(cwd),
        false,
        &runtime.protocol().config,
    )
    .await?;
    let kill_on_unwind = ChildKillGuard::new_process_group(child.pid());
    let stdout = child.take_stdout();
    let stderr = child.take_stderr();
    let process = Rc::new(CommandChild::supervise(
        child,
        Some(kill_on_unwind.disarm_handle()),
    ));
    let created = async {
        test_fault::maybe_panic("amp_cli.thread_creation");
        let output =
            async { tokio::join!(process.wait(), read_amp_pipe(stdout), read_amp_pipe(stderr)) };
        let (code, stdout, stderr) = tokio::select! {
            biased;
            () = runtime.stopping().cancelled() => {
                drop(runtime.exits().terminate(&key, process.clone(), || {}));
                return Err("Amp runtime has shut down".into());
            }
            output = output => output,
        };
        let code = code.map_err(|_| {
            drop(runtime.exits().terminate(&key, process.clone(), || {}));
            io::Error::other("Amp command exit was not observed")
        })?;
        thread_id_from_output(&decode_output(code, &stdout?, &stderr?, "Amp command")?)
    }
    .await;
    kill_on_unwind.disarm();
    created
}

async fn launch_turn(
    runtime: &AmpCliRuntime,
    session: &Session,
    turn: &Turn,
    request: &CliStartRequest,
    new_session: bool,
) -> ExecutorResult<()> {
    let execution = &request.execution;
    let signal = execution.signal();
    let launched = async {
        runtime.assert_admitting()?;
        execution.mark_started().await?;
        execution.assert_open()?;
        runtime.assert_admitting()?;
        assert_turn_open(turn, execution)?;
        spawn_amp(runtime, session, turn, request).await?;
        assert_turn_open(turn, execution)
    }
    .await;
    if let Err(error) = &launched {
        turn.mark_source_retired();
        session.touch(runtime.now_ms());
        drop(runtime.terminate(session, turn));
        if new_session {
            runtime.remove_session(&session.id(), session);
        }
        if !signal.is_some_and(CancellationToken::is_cancelled) {
            runtime.publish_end(
                session,
                turn,
                provider_failure(format!("Amp spawn failed: {error}")),
            );
        }
    }
    launched
}

async fn spawn_amp(
    runtime: &AmpCliRuntime,
    session: &Session,
    turn: &Turn,
    request: &CliStartRequest,
) -> ExecutorResult<()> {
    let id = session.id();
    let args = build_continue_args(&id, &request.execution.model);
    let binary = runtime.protocol().config.binary()?;
    runtime.exits().assert_clear(&session.exit_key())?;
    runtime.logger().info(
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
    *turn.state().stdin.lock().await = child.take_stdin();
    let child = runtime.spawn_turn(session, turn, child)?;
    let signal = request.execution.signal();
    request.execution.assert_open()?;
    turn.state()
        .pending_echoes
        .borrow_mut()
        .push_back(PendingEcho {
            text: request.command.clone(),
            acknowledge: None,
            identity: None,
        });
    let frame = build_amp_user_input(
        &request.command,
        &uuid::Uuid::new_v4().to_string(),
        &request.attachments,
        false,
    );
    runtime
        .deliver_prompt(session, turn, &child, signal, async {
            write_input(turn.state(), &frame).await.err()
        })
        .await?;
    request.execution.assert_open()
}

pub(crate) fn route_message(
    runtime: &AmpCliRuntime,
    session: &Session,
    turn: &Turn,
    message: &Value,
) {
    test_fault::maybe_panic("amp_cli.route_message");
    if turn.is_source_retired() {
        return;
    }
    let state = turn.state();
    match message["type"].as_str() {
        Some("system") => {
            if message["subtype"] == "init" {
                let observed = message["thread_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .or_else(|| message["session_id"].as_str());
                runtime.logger().info(
                    "Amp session initialized.",
                    Some(&fields([
                        ("sessionId", json!(session.id())),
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
            state
                .final_response
                .replace((end && !text.is_empty()).then(|| AgentFinalResponse::Text {
                    text: text.join("\n\n"),
                }));
            if let Ok(timestamp) = to_iso_string(runtime.now_ms()) {
                let messages = convert_amp_message_to_chat_messages(
                    &timestamp,
                    message,
                    &mut state.hidden_tool_ids.borrow_mut(),
                );
                if !messages.is_empty() {
                    runtime.publish_rows(session, turn, messages);
                }
            }
            if end {
                request_end(runtime, session, turn);
            }
        }
        Some("result") => {
            if is_truthy(&message["is_error"]) {
                runtime.fail_turn(
                    session,
                    turn,
                    message["error"]
                        .as_str()
                        .filter(|error| !error.is_empty())
                        .unwrap_or("Amp execution failed")
                        .to_owned(),
                );
            } else {
                finish_turn(runtime, session, turn);
            }
        }
        Some("user") => {
            let text = get_user_text(message);
            let matches_echo = !text.is_empty()
                && state
                    .pending_echoes
                    .borrow()
                    .front()
                    .is_some_and(|echo| echo.text == text);
            if matches_echo {
                let echo = state.pending_echoes.borrow_mut().pop_front();
                state.pending_end.set(false);
                state.final_response.take();
                if let Some(send) = echo.and_then(|echo| echo.acknowledge) {
                    let _ = send.send(AgentSteerResult::Accepted);
                }
            } else if !trim(&text).is_empty() {
                state.pending_end.set(false);
                state.final_response.take();
                if let Ok(timestamp) = to_iso_string(runtime.now_ms()) {
                    runtime.publish_rows(
                        session,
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
            if let Ok(timestamp) = to_iso_string(runtime.now_ms()) {
                let results: Vec<_> = get_assistant_content(message)
                    .iter()
                    .filter(|part| {
                        part["type"] == "tool_result"
                            && !part["tool_use_id"]
                                .as_str()
                                .is_some_and(|id| state.hidden_tool_ids.borrow_mut().remove(id))
                    })
                    .map(|part| tool_result(&timestamp, part))
                    .collect();
                if !results.is_empty() {
                    runtime.publish_rows(session, turn, results);
                }
            }
        }
        kind => runtime.logger().info(
            "Amp emitted an unrecognized message type.",
            Some(&fields([
                ("sessionId", json!(session.id())),
                ("type", json!(kind)),
            ])),
        ),
    }
}

pub(crate) fn request_end(runtime: &AmpCliRuntime, session: &Session, turn: &Turn) {
    if turn.is_completed() {
        return;
    }
    if turn.state().delivery_reservations.get() != 0 {
        turn.state().pending_end.set(true);
    } else {
        finish_turn(runtime, session, turn);
    }
}

fn finish_turn(runtime: &AmpCliRuntime, session: &Session, turn: &Turn) {
    let final_response = (!turn.is_aborted())
        .then(|| turn.state().final_response.borrow().clone())
        .flatten();
    if runtime.end_turn(
        session,
        turn,
        ProviderRunOutcome::Finished { final_response },
    ) {
        close_stdin(runtime, turn.state());
    }
}

pub(crate) fn close_stdin(runtime: &AmpCliRuntime, state: &AmpTurn) {
    if state.stdin_closed.replace(true) {
        return;
    }
    let stdin = state.stdin.clone();
    let logger = runtime.logger().clone();
    spawn_started(async move {
        if let Some(mut stdin) = stdin.lock().await.take()
            && let Err(error) = stdin.shutdown().await
        {
            logger.warn(
                "Amp stdin close failed.",
                Some(&fields([("error", json!(error.to_string()))])),
            );
        }
    });
}

async fn steer_owned(
    runtime: &AmpCliRuntime,
    request: RuntimeSteerRequest,
) -> ExecutorResult<AgentSteerResult> {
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
        .filter(|target| target.scope.refers_to(runtime) && !target.consumed.replace(true))
    else {
        return Ok(no_active());
    };
    if let Some(result) = reject_steer(runtime, &request, target) {
        return Ok(result);
    }
    let turn = &target.turn;
    let state = turn.state();
    state
        .delivery_reservations
        .set(state.delivery_reservations.get() + 1);
    let result = async {
        let prepared = (request.prepare_delivery)().await;
        microtask_hop().await;
        prepared?;
        if let Some(result) = reject_steer(runtime, &request, target) {
            return Ok(result);
        }
        let (acknowledge, confirmed) = oneshot::channel();
        let identity = Rc::new(());
        state.pending_echoes.borrow_mut().push_back(PendingEcho {
            text: request.input.clone(),
            acknowledge: Some(acknowledge),
            identity: Some(identity.clone()),
        });
        let input = build_amp_user_input(&request.input, &request.client_message_id, &[], true);
        let written = write_input(state, &input).await;
        microtask_hop().await;
        if let Err(error) = written {
            state.pending_echoes.borrow_mut().retain(|echo| {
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
    state
        .delivery_reservations
        .set(state.delivery_reservations.get() - 1);
    if state.pending_end.get() {
        request_end(runtime, &target.session, turn);
    }
    result
}

fn reject_steer(
    runtime: &AmpCliRuntime,
    request: &RuntimeSteerRequest,
    target: &CapturedSteer,
) -> Option<AgentSteerResult> {
    if !runtime
        .session(&request.agent_session_id)
        .is_some_and(|session| Rc::ptr_eq(&session, &target.session))
    {
        return Some(no_active());
    }
    if target.session.chat_id() != request.chat_id || !is_steerable(&target.session, &target.turn) {
        return Some(AgentSteerResult::Rejected {
            reason: AgentSteerRejectionReason::TurnChanged,
            message: "The active Amp turn changed".to_owned(),
        });
    }
    None
}

fn assert_turn_open(turn: &Turn, execution: &CliExecutionRequest) -> ExecutorResult<()> {
    execution.assert_open()?;
    if turn.is_aborted() {
        return Err("Amp session was retired before launch".into());
    }
    Ok(())
}

fn is_steerable(session: &Session, turn: &Turn) -> bool {
    session.is_active(turn)
        && !turn.is_completed()
        && !turn.is_aborted()
        && !turn.is_source_retired()
        && !turn.state().stdin_closed.get()
        && turn.has_process()
}

async fn write_input(state: &AmpTurn, input: &str) -> ExecutorResult<()> {
    let mut stdin = state.stdin.lock().await;
    let stdin = stdin
        .as_mut()
        .filter(|_| !state.stdin_closed.get())
        .ok_or("Amp process stdin is unavailable")?;
    stdin.write_all(input.as_bytes()).await?;
    Ok(())
}

fn settle_echoes(state: &AmpTurn, result: AgentSteerResult) {
    for echo in state.pending_echoes.take() {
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
