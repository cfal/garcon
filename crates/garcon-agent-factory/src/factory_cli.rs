//! The Factory CLI runtime: sessions, turns, arguments, reasoning effort, and
//! single queries.

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, unix))]
type TestPathLookup =
    Rc<dyn Fn(CancellationToken) -> LocalBoxFuture<'static, ExecutorResult<Option<String>>>>;

use std::{
    cell::{Cell, RefCell},
    ffi::{OsStr, OsString},
    rc::Rc,
    time::Duration,
};

use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
#[cfg(all(test, unix))]
use futures::future::LocalBoxFuture;
use garcon_agents_common::{
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, panic_error,
        publish_contained, runtime_event_type, runtime_rows,
    },
    lifecycle::{
        cli_session_table::{remove_current, session_for_chat, take_session_sources},
        command_runner::{
            CommandChild, CommandDiagnostics, CommandReaders, CommandStdin, Termination,
            collect_output, spawn_command, start_termination,
        },
        process_exit_fence::{
            DEFAULT_TIMINGS, ProcessExitFence, TerminationTimings, UnconfirmedProcessExit,
        },
        stdout_frame::{StdoutFrameReadError, read_stdout_frame},
    },
    shared::{
        idle_session_purger::{
            DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS,
            IdleSessionPurger, purge_idle_sessions,
        },
        normalize_util::normalize_tool_result_content,
        private_temp_dir::PrivateTempDir,
        single_query_control::{SingleQueryControlOptions, with_single_query_control},
        single_query_input::capture_single_query_input_failure,
    },
};
use garcon_base::event_loop::spawn_started;
use garcon_base::panic_containment::{PanicReport, contain_sync, test_fault};
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{
        DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, PermissionMode, ThinkingMode,
        normalize_permission_mode, normalize_thinking_mode,
    },
    chat_types::{ChatMessage, ThinkingMessage, ToolResultMessage},
};
use garcon_interface::{
    abort_signal::AbortSignal,
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::AgentRunningSession,
    host::AgentLogger,
    native_message_source::NativeSourced,
    producer::{AgentFinalResponse, AgentRunFailureDetail},
    resources::ExecutorResult,
};
use garcon_js::{
    Clock,
    json::{self as js_json, Opaque, is_truthy},
    to_iso_string, trim,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{
    fs,
    io::{AsyncRead, BufReader},
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    config::FactoryConfig,
    factory_env::build_factory_cli_env,
    factory_model_id::{infer_factory_model_supports_images, is_factory_custom_model},
    factory_models::FactoryModelCatalogService,
    factory_text::{convert_factory_assistant_text, visible_factory_assistant_text},
    history_loader::{find_factory_session_file_by_session_id, to_timestamp},
    runtime_types::{
        FactoryExecutionRequest, FactoryResumeRequest, FactoryStartRequest, FactoryStartedSession,
        OnSessionActivated, assert_factory_execution_open, mark_factory_execution_started,
    },
    tool_use_converter::convert_factory_tool_use,
};

const FACTORY_NATIVE_PATH_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const FACTORY_ALLOWED_TOOLS: &str =
    "Read,LS,Execute,Edit,ApplyPatch,Grep,Glob,Create,WebSearch,FetchUrl,TodoWrite,Task";
const FACTORY_PLAN_PREFIX: &str = concat!(
    "You are operating in Garcon plan mode.\n",
    "Do not modify files, run mutating commands, or carry out implementation.\n",
    "Analyze the task, inspect the codebase, and respond with a concrete implementation plan only.",
);
const FACTORY_EFFORT_LADDER: &[&str] = &["max", "xhigh", "high", "medium", "low", "minimal"];

pub fn map_factory_reasoning_effort(
    mode: ThinkingMode,
    supported: &[String],
) -> Option<&'static str> {
    if mode == ThinkingMode::None || supported.is_empty() {
        return None;
    }
    let supports = |level: &str| {
        supported
            .iter()
            .any(|item| item.eq_ignore_ascii_case(level))
    };
    FACTORY_EFFORT_LADDER
        .iter()
        .position(|level| *level == mode.as_str())
        .and_then(|start| {
            FACTORY_EFFORT_LADDER[start..]
                .iter()
                .copied()
                .find(|level| supports(level))
        })
        .or_else(|| ["off", "none"].into_iter().find(|level| supports(level)))
}

pub fn build_factory_args(
    model: &str,
    session_id: Option<&str>,
    permission: PermissionMode,
    project_path: &str,
    effort: Option<&str>,
) -> Vec<String> {
    let mut args = [
        "exec",
        "--output-format",
        "debug",
        "--cwd",
        project_path,
        "--enabled-tools",
        FACTORY_ALLOWED_TOOLS,
    ]
    .map(str::to_owned)
    .to_vec();
    for (name, value) in [
        ("--model", Some(model)),
        ("--session-id", session_id),
        ("--reasoning-effort", effort),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            args.extend([name.to_owned(), value.to_owned()]);
        }
    }
    match permission {
        PermissionMode::AcceptEdits => args.extend(["--auto".to_owned(), "medium".to_owned()]),
        PermissionMode::BypassPermissions => args.push("--skip-permissions-unsafe".to_owned()),
        _ => {}
    }
    args
}

fn should_airgap_factory_invocation(model: &str, resume: bool) -> bool {
    // Droid cannot resume a custom session with airgap enabled.
    !resume && is_factory_custom_model(model)
}

fn build_factory_environment(
    config: &FactoryConfig,
    airgap: bool,
) -> ExecutorResult<IndexMap<OsString, OsString>> {
    let overrides = build_factory_cli_env(airgap, Some(&IndexMap::new()));
    let mut environment: IndexMap<_, _> = std::env::vars_os().collect();
    if !airgap {
        environment.shift_remove(OsStr::new("FACTORY_AIRGAP_ENABLED"));
    }
    environment.extend(
        overrides
            .into_iter()
            .map(|(key, value)| (key.into(), value.into())),
    );
    if let Some(key) = config.api_key()?.filter(|key| !key.is_empty()) {
        environment.insert("FACTORY_API_KEY".into(), key.into());
    }
    Ok(environment)
}

struct Prompt {
    text: String,
    cleanup: Option<PrivateTempDir>,
}

async fn build_factory_prompt(
    command: &str,
    images: &[AgentAttachment],
    supports_images: bool,
    permission: PermissionMode,
    directories: Option<&TaskTracker>,
) -> ExecutorResult<Prompt> {
    let mut text = if permission == PermissionMode::Plan {
        format!("{FACTORY_PLAN_PREFIX}\n\n{command}")
    } else {
        command.to_owned()
    };
    if images.is_empty() || !supports_images {
        return Ok(Prompt {
            text,
            cleanup: None,
        });
    }

    let directory =
        PrivateTempDir::create_in("factory-images-", std::env::temp_dir(), directories).await?;
    let mut paths = Vec::new();
    for (index, image) in images.iter().enumerate() {
        let Some((mime, data)) = image
            .data
            .strip_prefix("data:")
            .and_then(|data| data.split_once(';'))
        else {
            continue;
        };
        let Some(data) = data.strip_prefix("base64,").filter(|data| {
            !data.is_empty() && !data.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        }) else {
            continue;
        };
        if mime.is_empty() {
            continue;
        }
        let extension = match mime {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        let path = directory.path().join(format!("image-{index}.{extension}"));
        fs::write(&path, decode_image(data)?).await?;
        paths.push(format!("- {}", path.to_string_lossy()));
    }
    if !paths.is_empty() {
        text = format!(
            "The user attached image files.\nInspect them if relevant before answering.\n{}\n\n{text}",
            paths.join("\n")
        );
    }
    Ok(Prompt {
        text,
        cleanup: Some(directory),
    })
}

// Buffer.from accepts either base64 alphabet, ignores non-alphabet bytes, and ends at padding.
fn decode_image(data: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let mut bytes = data
        .bytes()
        .take_while(|&byte| byte != b'=')
        .filter_map(|byte| match byte {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'+' | b'/' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => Some(byte),
            _ => None,
        })
        .collect::<Vec<_>>();
    if bytes.len() % 4 == 1 {
        bytes.pop();
    }
    GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    )
    .decode(bytes)
}

async fn run_factory_exec(
    args: &[String],
    prompt: &str,
    config: &FactoryConfig,
    airgap: bool,
) -> ExecutorResult<String> {
    let binary = config.binary()?;
    let env = build_factory_environment(config, airgap)?;
    let path = env.get(OsStr::new("PATH")).map(OsString::as_os_str);
    let child = spawn_command(&binary, path, CommandStdin::Piped, |command| {
        command.args(args).env_clear().envs(&env);
    })
    .await?;
    collect_output(child, Some(prompt), "Factory", "Factory exec").await
}

pub async fn run_single_query(
    prompt: &str,
    options: &Value,
    signal: Option<AbortSignal>,
    config: &FactoryConfig,
    models: &FactoryModelCatalogService,
) -> ExecutorResult<String> {
    let model = options["model"].as_str().unwrap_or_default();
    let permission = normalize_permission_mode(&options["permissionMode"], DEFAULT_PERMISSION_MODE);
    let thinking = normalize_thinking_mode(&options["thinkingMode"], DEFAULT_THINKING_MODE);
    let cwd = match options["cwd"]
        .as_str()
        .or_else(|| options["projectPath"].as_str())
    {
        Some(cwd) => cwd.to_owned(),
        None => std::env::current_dir()?.to_string_lossy().into_owned(),
    };
    with_single_query_control(
        SingleQueryControlOptions {
            signal,
            timeout_ms: options.get("timeoutMs"),
        },
        |_| async move {
            if !model.is_empty() {
                models.get_model_metadata(model).await?;
            }
            let mut args = build_factory_args(
                model,
                None,
                permission,
                &cwd,
                (thinking != ThinkingMode::None).then(|| thinking.as_str()),
            );
            args[2] = "json".to_owned();
            let next = build_factory_prompt(prompt, &[], false, permission, None).await?;
            let stdout = run_factory_exec(
                &args,
                &next.text,
                config,
                should_airgap_factory_invocation(model, false),
            )
            .await?;
            let result = js_json::parse(&stdout)
                .map_err(|_| "Factory emitted invalid JSON for a single query")?;
            Ok(result["result"]
                .as_str()
                .map(visible_factory_assistant_text)
                .unwrap_or_default()
                .to_owned())
        },
    )
    .await
}

struct StartedTracker {
    observed: Cell<bool>,
    result: RefCell<Option<oneshot::Sender<ExecutorResult<FactoryStartedSession>>>>,
    on_activated: Option<OnSessionActivated>,
}

impl StartedTracker {
    fn settle(&self, outcome: ExecutorResult<FactoryStartedSession>) {
        if let Some(result) = self.result.take() {
            let _ = result.send(outcome);
        }
    }
}

type Turn = Rc<TurnState>;
type Session = Rc<SessionState>;
const COMMAND_DIAGNOSTICS: CommandDiagnostics = CommandDiagnostics {
    provider: "Factory",
    stdout_site: "factory_cli.read_stdout",
    abandoned_reader_site: "factory_cli.abandoned_reader",
    termination_site: "factory_cli.termination",
};

struct TurnState {
    operation: AgentRuntimeOperation,
    started_at: i64,
    cleanup: RefCell<Option<PrivateTempDir>>,
    completed: CancellationToken,
    aborted: Cell<bool>,
    source_retired: Cell<bool>,
    termination: RefCell<Option<Termination>>,
    process: RefCell<Option<Rc<CommandChild>>>,
    started: Option<StartedTracker>,
}

struct SessionState {
    chat_id: String,
    id: RefCell<String>,
    active: RefCell<Option<Turn>>,
    sources: RefCell<Vec<Turn>>,
    last_activity_at: Cell<i64>,
}

impl SessionState {
    fn exit_key(&self) -> String {
        let id = self.id.borrow();
        if id.is_empty() {
            format!("provisional start for chat {}", self.chat_id)
        } else {
            id.clone()
        }
    }
}

pub struct FactoryRuntimeOptions {
    pub native_path_discovery_timeout: Duration,
    pub termination_timings: TerminationTimings,
}

impl Default for FactoryRuntimeOptions {
    fn default() -> Self {
        Self {
            native_path_discovery_timeout: FACTORY_NATIVE_PATH_DISCOVERY_TIMEOUT,
            termination_timings: DEFAULT_TIMINGS,
        }
    }
}

struct Runtime {
    config: Rc<FactoryConfig>,
    logger: Rc<dyn AgentLogger>,
    models: Rc<FactoryModelCatalogService>,
    clock: Rc<dyn Clock>,
    native_path_discovery_timeout: Duration,
    exits: ProcessExitFence,
    session_tasks: TaskTracker,
    image_directories: TaskTracker,
    provisional: RefCell<Vec<Session>>,
    sessions: RefCell<IndexMap<String, Session>>,
    idle_purger: IdleSessionPurger,
    #[cfg(all(test, unix))]
    test_path_lookup: RefCell<Option<TestPathLookup>>,
}

#[derive(Clone)]
pub struct FactoryCliRuntime(Rc<Runtime>);

impl FactoryCliRuntime {
    pub fn new(
        config: Rc<FactoryConfig>,
        logger: Rc<dyn AgentLogger>,
        models: Rc<FactoryModelCatalogService>,
        clock: Rc<dyn Clock>,
        options: FactoryRuntimeOptions,
    ) -> Self {
        Self(Rc::new(Runtime {
            config,
            logger,
            models,
            clock,
            native_path_discovery_timeout: options.native_path_discovery_timeout,
            exits: ProcessExitFence::new(options.termination_timings),
            session_tasks: TaskTracker::new(),
            image_directories: TaskTracker::new(),
            provisional: RefCell::default(),
            sessions: RefCell::default(),
            idle_purger: IdleSessionPurger::default(),
            #[cfg(all(test, unix))]
            test_path_lookup: RefCell::default(),
        }))
    }

    fn session(&self, chat_id: &str, id: &str) -> Session {
        Rc::new(SessionState {
            chat_id: chat_id.to_owned(),
            id: RefCell::new(id.to_owned()),
            active: RefCell::default(),
            sources: RefCell::default(),
            last_activity_at: Cell::new(self.0.clock.now_ms()),
        })
    }

    fn turn(
        &self,
        operation: AgentRuntimeOperation,
        cleanup: Option<PrivateTempDir>,
        started: Option<StartedTracker>,
    ) -> Turn {
        Rc::new(TurnState {
            operation,
            started_at: self.0.clock.now_ms(),
            cleanup: RefCell::new(cleanup),
            completed: CancellationToken::new(),
            aborted: Cell::new(false),
            source_retired: Cell::new(false),
            termination: RefCell::default(),
            process: RefCell::default(),
            started,
        })
    }

    async fn prepare(
        &self,
        request: &FactoryStartRequest,
        session_id: Option<&str>,
    ) -> ExecutorResult<(Vec<String>, Prompt)> {
        self.assert_admitting()?;
        let execution = &request.execution;
        let metadata = if execution.model.is_empty() {
            None
        } else {
            self.0.models.get_model_metadata(&execution.model).await?
        };
        let effort = metadata
            .as_ref()
            .and_then(|model| model.reasoning_efforts.as_deref())
            .and_then(|supported| map_factory_reasoning_effort(execution.thinking_mode, supported));
        let supports_images = metadata.map_or_else(
            || infer_factory_model_supports_images(&execution.model),
            |model| model.supports_images,
        );
        let args = build_factory_args(
            &execution.model,
            session_id,
            execution.permission_mode,
            &execution.project_path,
            effort,
        );
        self.assert_admitting()?;
        let prompt = build_factory_prompt(
            &request.command,
            &request.images,
            supports_images,
            execution.permission_mode,
            Some(&self.0.image_directories),
        )
        .await?;
        Ok((args, prompt))
    }

    fn assert_admitting(&self) -> ExecutorResult<()> {
        if self.0.session_tasks.is_closed() {
            return Err("Factory runtime has shut down".into());
        }
        Ok(())
    }

    pub async fn start_session(
        &self,
        request: FactoryStartRequest,
    ) -> ExecutorResult<FactoryStartedSession> {
        assert_factory_execution_open(&request.execution)?;
        self.assert_admitting()?;
        let runtime = self.clone();
        spawn_started(
            self.0
                .session_tasks
                .track_future(async move { runtime.start_session_owned(request).await }),
        )
        .await?
    }

    async fn start_session_owned(
        &self,
        request: FactoryStartRequest,
    ) -> ExecutorResult<FactoryStartedSession> {
        let execution = &request.execution;
        let (args, prompt) = self.prepare(&request, None).await?;
        let session = self.session(&execution.chat_id, "");
        let (result, established) = oneshot::channel();
        let turn = self.turn(
            execution.operation.clone(),
            prompt.cleanup,
            Some(StartedTracker {
                observed: Cell::new(false),
                result: RefCell::new(Some(result)),
                on_activated: request.on_session_activated,
            }),
        );
        session.active.replace(Some(turn.clone()));
        let result = async {
            self.launch(&session, &turn, execution, &args, &prompt.text, false)
                .await?;
            let result = established.await??;
            assert_factory_execution_open(execution)?;
            self.assert_admitting()?;
            if self
                .0
                .sessions
                .borrow()
                .get(&result.agent_session_id)
                .is_some_and(|existing| existing.chat_id != execution.chat_id)
            {
                return Err(format!(
                    "Factory session {} is already bound to another chat",
                    result.agent_session_id
                )
                .into());
            }
            let superseded: Vec<_> = self
                .0
                .sessions
                .borrow()
                .values()
                .filter(|other| other.chat_id == session.chat_id)
                .cloned()
                .collect();
            for existing in superseded {
                self.retire_session(&existing);
            }
            self.0
                .sessions
                .borrow_mut()
                .insert(result.agent_session_id.clone(), session.clone());
            Ok::<_, Box<dyn std::error::Error>>(result)
        }
        .await;
        if let Err(error) = &result {
            self.rollback(&session, &turn, true, error.to_string())
                .await;
        }
        self.0
            .provisional
            .borrow_mut()
            .retain(|other| !Rc::ptr_eq(other, &session));
        result
    }

    pub async fn run_turn(&self, request: FactoryResumeRequest) -> ExecutorResult<()> {
        let execution = &request.start.execution;
        let id = &request.agent_session_id;
        let admission = execution.execution_admission.as_deref();
        assert_factory_execution_open(execution)?;
        self.assert_admitting()?;
        self.0.exits.wait(id, admission).await?;
        assert_factory_execution_open(execution)?;
        self.check_session(id, &execution.chat_id)?;

        let (args, prompt) = self.prepare(&request.start, Some(id)).await?;
        let mut session = self
            .0
            .sessions
            .borrow()
            .get(id)
            .cloned()
            .unwrap_or_else(|| self.session(&execution.chat_id, id));
        let turn = self.turn(execution.operation.clone(), prompt.cleanup, None);
        let result = async {
            self.0.exits.wait(id, admission).await?;
            assert_factory_execution_open(execution)?;
            self.assert_admitting()?;
            self.0.exits.assert_clear(id)?;
            self.check_session(id, &execution.chat_id)?;
            if let Some(current) = self.0.sessions.borrow().get(id) {
                session = current.clone();
            }
            session.active.replace(Some(turn.clone()));
            session.last_activity_at.set(self.0.clock.now_ms());
            self.0
                .sessions
                .borrow_mut()
                .insert(id.clone(), session.clone());
            self.launch(&session, &turn, execution, &args, &prompt.text, true)
                .await?;
            turn.completed.cancelled().await;
            Ok::<_, Box<dyn std::error::Error>>(())
        }
        .await;
        if let Err(error) = &result {
            self.rollback(&session, &turn, false, error.to_string())
                .await;
        }
        result
    }

    fn check_session(&self, id: &str, chat_id: &str) -> ExecutorResult<()> {
        if let Some(session) = self.0.sessions.borrow().get(id) {
            if session.chat_id != chat_id {
                return Err("Chat ID mismatch".into());
            }
            if session
                .active
                .borrow()
                .as_ref()
                .is_some_and(|turn| !turn.completed.is_cancelled())
            {
                return Err(format!("Session {id} is already running").into());
            }
        }
        Ok(())
    }

    async fn launch(
        &self,
        session: &Session,
        turn: &Turn,
        execution: &FactoryExecutionRequest,
        args: &[String],
        prompt: &str,
        resume: bool,
    ) -> ExecutorResult<()> {
        self.assert_admitting()?;
        mark_factory_execution_started(execution).await?;
        assert_factory_execution_open(execution)?;
        self.assert_admitting()?;
        if turn.aborted.get() {
            return Err("Factory session was retired before launch".into());
        }
        let binary = self.0.config.binary()?;
        self.0.exits.assert_clear(&session.exit_key())?;
        let env = build_factory_environment(
            &self.0.config,
            should_airgap_factory_invocation(&execution.model, resume),
        )?;
        let path = env.get(OsStr::new("PATH")).map(OsString::as_os_str);
        let mut child = spawn_command(&binary, path, CommandStdin::Piped, |command| {
            command
                .args(args)
                .current_dir(&execution.project_path)
                .env_clear()
                .envs(&env);
        })
        .await?;
        let mut stdin = child.take_stdin();
        let (child, readers) =
            CommandReaders::supervise(child, "Factory process stdout is unavailable")?;
        turn.process.replace(Some(child.clone()));
        session.sources.borrow_mut().push(turn.clone());
        if !resume {
            self.0.provisional.borrow_mut().push(session.clone());
        }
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
                let session = session.clone();
                move || session_log_id(&session)
            },
            {
                let (runtime, session, turn, child) =
                    (self.clone(), session.clone(), turn.clone(), child.clone());
                move |report| runtime.fail_abandoned_reader(&session, &turn, child, report)
            },
        );
        let signal = execution
            .execution_admission
            .as_ref()
            .map(|admission| admission.signal());
        assert_factory_execution_open(execution)?;
        let failed = {
            let sending =
                capture_single_query_input_failure(stdin.as_mut(), Some(prompt), "Factory");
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
        drop(stdin);
        if let Some(error) = failed {
            return Err(child
                .prompt_failure("Factory", error, &turn.aborted, signal)
                .await);
        }
        assert_factory_execution_open(execution)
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
        // Pipe draining is independent of event routing, including native path discovery.
        let (send, mut receive) = mpsc::channel(256);
        let read = async {
            let mut stdout = BufReader::new(stdout);
            let mut bytes = Vec::new();
            let mut first = true;
            let outcome = loop {
                match read_stdout_frame(&mut stdout, &mut bytes, max_bytes).await {
                    Ok(true) => {}
                    Ok(false) => break Ok(()),
                    Err(StdoutFrameReadError::TooLarge(error)) => {
                        break Err(AgentIntegrationError::new(
                            AgentIntegrationErrorCode::PROVIDER_FAILURE,
                            format!("Factory CLI {error}"),
                            false,
                            None,
                        ));
                    }
                    Err(StdoutFrameReadError::Io(error)) => {
                        self.0.logger.warn(
                            "Factory stdout read failed.",
                            Some(&fields([
                                ("sessionId", json!(&*session.id.borrow())),
                                ("error", json!(error.to_string())),
                            ])),
                        );
                        break Ok(());
                    }
                }
                let event = {
                    let text = String::from_utf8_lossy(&bytes);
                    let text = if std::mem::take(&mut first) {
                        text.strip_prefix('\u{feff}').unwrap_or(&text)
                    } else {
                        &text
                    };
                    if trim(text).is_empty() {
                        continue;
                    }
                    js_json::parse(text)
                };
                match event {
                    Ok(event) => {
                        if send.send(event).await.is_err() {
                            break Ok(());
                        }
                    }
                    Err(_) => self.0.logger.warn(
                        "Factory emitted invalid JSON.",
                        Some(&fields([("sessionId", json!(&*session.id.borrow()))])),
                    ),
                }
            };
            drop(send);
            outcome
        };
        let route = async {
            while let Some(event) = receive.recv().await {
                if let Err(error) = self.route_event(&session, &turn, &event).await {
                    self.0.logger.warn(
                        "Factory event routing failed.",
                        Some(&fields([
                            ("sessionId", json!(&*session.id.borrow())),
                            (
                                "eventType",
                                json!(event["type"].as_str().unwrap_or("unknown")),
                            ),
                            ("error", json!(error.to_string())),
                        ])),
                    );
                }
            }
        };
        let read_and_wait = async {
            read.await?;
            Ok::<_, AgentIntegrationError>(child.wait().await)
        };
        let (exit, ()) = tokio::join!(read_and_wait, route);
        let exit = match exit {
            Ok(exit) => exit,
            Err(error) => {
                // Drain accepted events before settling, but never wait for a bad peer to exit.
                self.fail_reader(&session, &turn, child, error.into());
                return;
            }
        };
        if exit.is_err() && turn.termination.borrow().is_none() {
            drop(self.0.exits.terminate(&session.exit_key(), child, || {}));
        }
        if !turn.completed.is_cancelled() && turn.termination.borrow().is_none() {
            if let Some(tracker) = &turn.started
                && tracker.result.borrow().is_some()
            {
                tracker.settle(Err(format!(
                    "Factory process exited before session init (code {})",
                    exit.unwrap_or(1)
                )
                .into()));
                self.complete_turn(&session, &turn);
            } else {
                self.complete_turn(&session, &turn);
                if !turn.aborted.get() {
                    self.publish_end(
                        &session,
                        &turn,
                        ProviderRunOutcome::Failed {
                            error: Some(AgentRunFailureDetail {
                                code: "PROVIDER_FAILURE".to_owned(),
                                message: Some(format!(
                                    "Factory process exited before completion (code {})",
                                    exit.unwrap_or(1)
                                )),
                            }),
                        },
                    );
                }
            }
        }
        retire_source(&session, &turn);
    }

    /// Settles a turn whose reader ended unsettled as one whose process exited early.
    fn fail_abandoned_reader(
        &self,
        session: &Session,
        turn: &Turn,
        child: Rc<CommandChild>,
        report: Option<&PanicReport>,
    ) {
        self.fail_reader(
            session,
            turn,
            child,
            report.map_or_else(|| "Factory stdout reader stopped".into(), panic_error),
        );
    }

    fn fail_reader(
        &self,
        session: &Session,
        turn: &Turn,
        child: Rc<CommandChild>,
        error: Box<dyn std::error::Error>,
    ) {
        if turn.termination.borrow().is_none() {
            // Fences the next launch until the killed child's exit is observed.
            drop(self.0.exits.terminate(&session.exit_key(), child, || {}));
        }
        if !turn.completed.is_cancelled() && turn.termination.borrow().is_none() {
            if let Some(tracker) = &turn.started
                && tracker.result.borrow().is_some()
            {
                tracker.settle(Err(error));
                self.complete_turn(session, turn);
            } else {
                self.complete_turn(session, turn);
                if !turn.aborted.get() {
                    self.publish_end(
                        session,
                        turn,
                        ProviderRunOutcome::Failed {
                            error: Some(AgentRunFailureDetail {
                                code: "PROVIDER_FAILURE".to_owned(),
                                message: Some(error.to_string()),
                            }),
                        },
                    );
                }
            }
        }
        retire_source(session, turn);
    }

    async fn discover_native_path(&self, id: &str) -> ExecutorResult<String> {
        let home = self.0.config.home_override()?;
        let signal = CancellationToken::new();
        let lookup = async {
            #[cfg(all(test, unix))]
            {
                let test_lookup = self.0.test_path_lookup.borrow().clone();
                if let Some(test_lookup) = test_lookup {
                    return test_lookup(signal.clone()).await;
                }
            }
            find_factory_session_file_by_session_id(id, home.as_deref(), Some(&signal)).await
        };
        let result = match timeout(self.0.native_path_discovery_timeout, lookup).await {
            Ok(result) => result?,
            Err(_) => {
                signal.cancel();
                return Err(format!(
                    "Factory timed out locating the JSONL transcript for session {id}"
                )
                .into());
            }
        };
        result.ok_or_else(|| {
            format!("Factory did not create a JSONL transcript path for session {id}").into()
        })
    }

    async fn route_event(
        &self,
        session: &Session,
        turn: &Turn,
        event: &Value,
    ) -> ExecutorResult<()> {
        test_fault::maybe_panic("factory_cli.route_event");
        if turn.source_retired.get() {
            return Ok(());
        }
        match event["type"].as_str() {
            Some("system") if event["subtype"] == "init" => {
                let Some(id) = event["session_id"].as_str().filter(|id| !id.is_empty()) else {
                    return Ok(());
                };
                let expected = session.id.borrow().clone();
                if !expected.is_empty() && expected != id {
                    self.0.logger.warn(
                        "Factory process changed session identity.",
                        Some(&fields([
                            ("expectedSessionId", json!(expected)),
                            ("sessionId", json!(id)),
                        ])),
                    );
                    return Ok(());
                }
                session.id.replace(id.to_owned());
                if let Some(tracker) = &turn.started
                    && !tracker.observed.replace(true)
                {
                    let native_path = self.discover_native_path(id).await;
                    if turn.source_retired.get() {
                        return Ok(());
                    }
                    let result = (|| {
                        let next = FactoryStartedSession {
                            agent_session_id: id.to_owned(),
                            native_path: Some(native_path?),
                        };
                        if let Some(activate) = &tracker.on_activated {
                            // A panicking activation fails startup as a thrown one does.
                            match contain_sync("factory_cli.session_activated", || activate(&next))
                            {
                                Ok(activated) => activated?,
                                Err(report) => {
                                    report.log_agent(
                                        &*self.0.logger,
                                        "Factory session activation failed.",
                                        &[("sessionId", json!(id))],
                                    );
                                    return Err(panic_error(&report));
                                }
                            }
                        }
                        Ok::<_, Box<dyn std::error::Error>>(next)
                    })();
                    if let Err(error) = &result {
                        self.0.logger.warn(
                            "Factory native path resolution failed.",
                            Some(&fields([
                                ("sessionId", json!(id)),
                                ("error", json!(error.to_string())),
                            ])),
                        );
                        drop(self.terminate(session, turn));
                    }
                    tracker.settle(result);
                }
            }
            Some("message") => {
                let timestamp = match to_timestamp(&event["timestamp"])? {
                    Some(time) => time,
                    None => to_iso_string(self.0.clock.now_ms())?,
                };
                if let Some(text) = event["text"].as_str() {
                    let messages = match event["role"].as_str() {
                        Some("assistant") => convert_factory_assistant_text(&timestamp, text),
                        Some("thinking") if !trim(text).is_empty() => {
                            vec![ChatMessage::Thinking(ThinkingMessage {
                                timestamp,
                                content: text.to_owned(),
                            })]
                        }
                        _ => Vec::new(),
                    };
                    if !messages.is_empty() {
                        self.publish_messages(session, turn, messages);
                    }
                }
            }
            Some("tool_call") => {
                let timestamp = to_iso_string(self.0.clock.now_ms())?;
                let part = json!({ "id": event["id"], "parameters": event["parameters"], "toolId": event["toolId"], "toolName": event["toolName"] });
                self.publish_messages(
                    session,
                    turn,
                    [ChatMessage::ToolUse(convert_factory_tool_use(
                        &timestamp, &part,
                    ))],
                );
            }
            Some("tool_result") => {
                self.publish_messages(
                    session,
                    turn,
                    [ChatMessage::ToolResult(ToolResultMessage::new(
                        to_iso_string(self.0.clock.now_ms())?,
                        event["id"].as_str().unwrap_or_default().to_owned(),
                        normalize_tool_result_content(
                            event.get("value").cloned().map(Opaque::from_value).as_ref(),
                        ),
                        is_truthy(&event["isError"]),
                        None,
                    ))],
                );
            }
            Some("completion" | "result")
                if !turn.completed.is_cancelled() && turn.termination.borrow().is_none() =>
            {
                self.complete_turn(session, turn);
                let final_response = (!turn.aborted.get())
                    .then(|| event["finalText"].as_str())
                    .flatten()
                    .map(|text| AgentFinalResponse::Text {
                        text: visible_factory_assistant_text(text).to_owned(),
                    });
                self.publish_end(
                    session,
                    turn,
                    ProviderRunOutcome::Finished { final_response },
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn publish_end(&self, session: &Session, turn: &Turn, outcome: ProviderRunOutcome) {
        self.publish(
            session,
            turn,
            AgentRuntimeEvent::RunEnded {
                run_id: turn.operation.run_id.clone(),
                outcome,
                working_directory: None,
            },
        );
    }

    fn publish_messages(
        &self,
        session: &Session,
        turn: &Turn,
        messages: impl IntoIterator<Item = ChatMessage>,
    ) {
        self.publish(
            session,
            turn,
            AgentRuntimeEvent::Rows {
                rows: runtime_rows(messages.into_iter().map(NativeSourced::new)),
            },
        );
    }

    // A publisher failure must not leave a turn waiting for settlement.
    fn publish(&self, session: &Session, turn: &Turn, event: AgentRuntimeEvent) {
        let event_type = runtime_event_type(&event);
        if let Err(report) = publish_contained(&turn.operation.publish, event) {
            report.warn_agent(
                &*self.0.logger,
                "Factory publisher rejected an event.",
                &[
                    ("sessionId", Value::String(session_log_id(session))),
                    ("eventType", json!(event_type)),
                ],
            );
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
        if let Some(directory) = turn.cleanup.take() {
            spawn_started(remove_images(directory));
        }
        turn.completed.cancel();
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
                    retire_source(session, turn);
                    self.complete_turn(session, turn);
                    return None;
                };
                let id = session.id.borrow().clone();
                let settled = self.0.exits.terminate(&session.exit_key(), process, {
                    let (runtime, session, turn) = (self.clone(), session.clone(), turn.clone());
                    move || {
                        retire_source(&session, &turn);
                        runtime.complete_turn(&session, &turn);
                    }
                });
                Some((id, settled))
            },
        )
    }

    async fn rollback(&self, session: &Session, turn: &Turn, remove_session: bool, error: String) {
        turn.aborted.set(true);
        turn.source_retired.set(true);
        if let Some(tracker) = &turn.started {
            tracker.settle(Err(error.into()));
        }
        let cleanup = turn.cleanup.take();
        session.last_activity_at.set(self.0.clock.now_ms());
        drop(self.terminate(session, turn));
        if remove_session {
            remove_current(&self.0.sessions, &session.id.borrow(), session);
        }
        if let Some(cleanup) = cleanup {
            remove_images(cleanup).await;
        }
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
        self.terminate(&session, &turn).await.map_err(Into::into)
    }

    pub fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.0
            .sessions
            .borrow()
            .iter()
            .filter_map(|(id, session)| {
                let active = session.active.borrow();
                let turn = active
                    .as_ref()
                    .filter(|turn| !turn.completed.is_cancelled())?;
                (!id.is_empty()).then(|| AgentRunningSession {
                    agent_session_id: id.clone(),
                    status: Some("running".to_owned()),
                    started_at: to_iso_string(turn.started_at).ok(),
                })
            })
            .collect()
    }

    fn retire_session(&self, session: &Session) {
        for turn in take_session_sources(&session.sources, &session.active) {
            turn.aborted.set(true);
            turn.source_retired.set(true);
            if let Some(tracker) = &turn.started {
                tracker.settle(Err("Factory session source retired".into()));
            }
            let termination = self.terminate(session, &turn);
            if !turn.completed.is_cancelled() {
                let (runtime, session) = (self.clone(), session.clone());
                self.0.session_tasks.spawn_local(async move {
                    let _ = termination.await;
                    // A retired turn releases its files and waiter even if its exit stays fenced.
                    runtime.complete_turn(&session, &turn);
                });
            }
        }
        remove_current(&self.0.sessions, &session.id.borrow(), session);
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
        self.0.idle_purger.stop();
        let sessions = self.0.sessions.take();
        let provisional = self.0.provisional.take();
        for session in sessions.into_values().chain(provisional) {
            self.retire_session(&session);
        }
        let runtime = self.clone();
        async move {
            runtime.0.session_tasks.wait().await;
            let result = runtime.0.exits.drain().await;
            runtime.0.image_directories.close();
            runtime.0.image_directories.wait().await;
            result
        }
    }
}

fn retire_source(session: &Session, turn: &Turn) {
    turn.source_retired.set(true);
    turn.process.take();
    session
        .sources
        .borrow_mut()
        .retain(|source| !Rc::ptr_eq(source, turn));
}

async fn remove_images(directory: PrivateTempDir) {
    let _ = directory.cleanup().await;
}

fn fields<const N: usize>(entries: [(&str, Value); N]) -> IndexMap<String, Opaque> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), Opaque::from_value(value)))
        .collect()
}

/// The session ID a Factory log names, before Droid reports one.
fn session_log_id(session: &Session) -> String {
    let id = session.id.borrow();
    if id.is_empty() {
        "pending".to_owned()
    } else {
        id.clone()
    }
}
