#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, unix))]
type TestPathLookup =
    Rc<dyn Fn(CancellationToken) -> LocalBoxFuture<'static, ExecutorResult<Option<String>>>>;

use garcon_agents_common::execution::provider_proxy::{apply_proxy, launch_proxy};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use std::{
    cell::RefCell,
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
    cli_turn::{
        CliTurnProtocol, TurnEnd,
        request::{CliExecutionRequest, CliResumeRequest, CliStartRequest, CliStartedSession},
        runtime::{CliSession, CliTurn, CliTurnRuntime, PendingStart, fields},
    },
    execution::runtime_events::{ProviderRunOutcome, panic_error},
    lifecycle::{
        command_runner::{CommandDiagnostics, CommandStdin, collect_output, spawn_command},
        process_exit_fence::{DEFAULT_TIMINGS, TerminationTimings},
    },
    shared::{
        normalize_util::normalize_tool_result_content,
        private_temp_dir::PrivateTempDir,
        single_query_control::{SingleQueryControlOptions, with_single_query_control},
        single_query_input::capture_single_query_input_failure,
    },
};
use garcon_base::event_loop::spawn_started;
use garcon_base::panic_containment::{contain_sync, test_fault};
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{
        DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, PermissionMode, ThinkingMode,
        normalize_permission_mode, normalize_thinking_mode,
    },
    chat_types::{ChatMessage, ThinkingMessage, ToolResultMessage},
};
use garcon_interface::{
    abort_signal::AbortSignal, host::AgentLogger, producer::AgentFinalResponse,
    resources::ExecutorResult,
};
use garcon_js::{
    Clock,
    json::{self as js_json, Opaque, is_truthy},
    to_iso_string, trim,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{fs, time::timeout};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    config::FactoryConfig,
    factory_env::build_factory_cli_env,
    factory_model_id::{infer_factory_model_supports_images, is_factory_custom_model},
    factory_models::FactoryModelCatalogService,
    factory_text::{convert_factory_assistant_text, visible_factory_assistant_text},
    history_loader::{find_factory_session_file_by_session_id, to_timestamp},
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

pub(crate) fn map_factory_reasoning_effort(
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

pub(crate) fn build_factory_args(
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
    proxy: &ProviderProxyPolicy,
) -> ExecutorResult<String> {
    let binary = config.binary()?;
    let env = build_factory_environment(config, airgap)?;
    let path = env.get(OsStr::new("PATH")).map(OsString::as_os_str);
    let child = spawn_command(&binary, path, CommandStdin::Piped, |command| {
        command.args(args).env_clear().envs(&env);
        apply_proxy(command, proxy);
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
        |signal| async move {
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
            let proxy = launch_proxy(None, config.proxy.as_ref(), signal.token()).await?;
            signal.throw_if_aborted()?;
            let stdout = run_factory_exec(
                &args,
                &next.text,
                config,
                should_airgap_factory_invocation(model, false),
                &proxy,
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

type Session = Rc<CliSession<FactoryProtocol>>;
type Turn = Rc<CliTurn<FactoryProtocol>>;
const COMMAND_DIAGNOSTICS: CommandDiagnostics = CommandDiagnostics {
    provider: "Factory",
    stdout_site: "factory_cli.read_stdout",
    abandoned_reader_site: "factory_cli.abandoned_reader",
    termination_site: "factory_cli.termination",
};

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

pub type FactoryCliRuntime = CliTurnRuntime<FactoryProtocol>;

pub fn factory_cli_runtime(
    config: Rc<FactoryConfig>,
    logger: Rc<dyn AgentLogger>,
    models: Rc<FactoryModelCatalogService>,
    clock: Rc<dyn Clock>,
    options: FactoryRuntimeOptions,
) -> FactoryCliRuntime {
    CliTurnRuntime::new(
        FactoryProtocol {
            config,
            models,
            native_path_discovery_timeout: options.native_path_discovery_timeout,
            image_directories: TaskTracker::new(),
            #[cfg(all(test, unix))]
            test_path_lookup: RefCell::default(),
        },
        logger,
        clock,
        options.termination_timings,
    )
}

pub struct FactoryProtocol {
    config: Rc<FactoryConfig>,
    models: Rc<FactoryModelCatalogService>,
    native_path_discovery_timeout: Duration,
    image_directories: TaskTracker,
    #[cfg(all(test, unix))]
    test_path_lookup: RefCell<Option<TestPathLookup>>,
}

pub struct FactoryTurn {
    cleanup: RefCell<Option<PrivateTempDir>>,
}

impl CliTurnProtocol for FactoryProtocol {
    type Turn = FactoryTurn;

    const DIAGNOSTICS: &'static CommandDiagnostics = &COMMAND_DIAGNOSTICS;
    const MISSING_STDOUT: &'static str = "Factory process stdout is unavailable";

    async fn start_session(
        runtime: &FactoryCliRuntime,
        request: CliStartRequest,
    ) -> ExecutorResult<CliStartedSession> {
        request.execution.assert_open()?;
        runtime.assert_admitting()?;
        let owner = runtime.clone();
        spawn_started(runtime.track(async move { start_session_owned(&owner, request).await }))
            .await?
    }

    async fn run_turn(
        runtime: &FactoryCliRuntime,
        request: CliResumeRequest,
    ) -> ExecutorResult<()> {
        let execution = &request.start.execution;
        let id = &request.agent_session_id;
        let admission = execution.admission.as_deref();
        execution.assert_open()?;
        runtime.assert_admitting()?;
        if id.is_empty() {
            return Err("Cannot resume without session ID".into());
        }
        if execution.chat_id.is_empty() {
            return Err("Cannot resume without chat ID".into());
        }
        runtime.exits().wait(id, admission).await?;
        execution.assert_open()?;
        runtime.check_resumable(id, &execution.chat_id)?;

        let (args, prompt) = prepare(runtime, &request.start, Some(id)).await?;
        let mut session = runtime
            .session(id)
            .unwrap_or_else(|| runtime.new_session(id, &execution.chat_id));
        let turn = runtime.new_turn(
            execution.operation.clone(),
            FactoryTurn {
                cleanup: RefCell::new(prompt.cleanup),
            },
            None,
        );
        let result = async {
            runtime.exits().wait(id, admission).await?;
            execution.assert_open()?;
            runtime.assert_admitting()?;
            runtime.exits().assert_clear(id)?;
            runtime.check_resumable(id, &execution.chat_id)?;
            if let Some(current) = runtime.session(id) {
                session = current;
            }
            session.activate(turn.clone());
            session.touch(runtime.now_ms());
            runtime.insert_session(id.clone(), session.clone());
            launch(
                runtime,
                &session,
                &turn,
                execution,
                &args,
                &prompt.text,
                true,
            )
            .await
            .map_err(|error| runtime.launch_failure(error, execution.signal()))?;
            turn.completed().await;
            Ok::<_, Box<dyn std::error::Error>>(())
        }
        .await;
        if let Err(error) = &result {
            rollback(runtime, &session, &turn, false, error.to_string()).await;
        }
        result
    }

    async fn route(
        runtime: &FactoryCliRuntime,
        session: &Session,
        turn: &Turn,
        event: &Value,
    ) -> ExecutorResult<()> {
        route_event(runtime, session, turn, event).await
    }

    fn exited_before_end(code: i32) -> String {
        format!("Factory process exited before completion (code {code})")
    }

    fn turn_ended(_runtime: &FactoryCliRuntime, turn: &CliTurn<Self>, end: TurnEnd<'_>) {
        if let TurnEnd::Completed = end
            && let Some(directory) = turn.state().cleanup.take()
        {
            spawn_started(remove_images(directory));
        }
    }

    async fn drained(&self) {
        self.image_directories.close();
        self.image_directories.wait().await;
    }
}

async fn prepare(
    runtime: &FactoryCliRuntime,
    request: &CliStartRequest,
    session_id: Option<&str>,
) -> ExecutorResult<(Vec<String>, Prompt)> {
    runtime.assert_admitting()?;
    let protocol = runtime.protocol();
    let execution = &request.execution;
    let metadata = if execution.model.is_empty() {
        None
    } else {
        protocol.models.get_model_metadata(&execution.model).await?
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
    runtime.assert_admitting()?;
    let prompt = build_factory_prompt(
        &request.command,
        &request.attachments,
        supports_images,
        execution.permission_mode,
        Some(&protocol.image_directories),
    )
    .await?;
    Ok((args, prompt))
}

async fn start_session_owned(
    runtime: &FactoryCliRuntime,
    request: CliStartRequest,
) -> ExecutorResult<CliStartedSession> {
    let execution = &request.execution;
    let (args, prompt) = prepare(runtime, &request, None).await?;
    let session = runtime.new_session("", &execution.chat_id);
    let (start, established) = PendingStart::new(request.on_session_activated);
    let turn = runtime.new_turn(
        execution.operation.clone(),
        FactoryTurn {
            cleanup: RefCell::new(prompt.cleanup),
        },
        Some(start),
    );
    session.activate(turn.clone());
    let result = async {
        launch(
            runtime,
            &session,
            &turn,
            execution,
            &args,
            &prompt.text,
            false,
        )
        .await
        .map_err(|error| runtime.launch_failure(error, execution.signal()))?;
        let result = established.await??;
        execution.assert_open()?;
        runtime.assert_admitting()?;
        if runtime.bound_to_other_chat(&result.agent_session_id, &execution.chat_id) {
            return Err(format!(
                "Factory session {} is already bound to another chat",
                result.agent_session_id
            )
            .into());
        }
        runtime.retire_superseded(&session);
        runtime.insert_session(result.agent_session_id.clone(), session.clone());
        Ok::<_, Box<dyn std::error::Error>>(result)
    }
    .await;
    if let Err(error) = &result {
        rollback(runtime, &session, &turn, true, error.to_string()).await;
    }
    runtime.remove_provisional(&session);
    result
}

async fn launch(
    runtime: &FactoryCliRuntime,
    session: &Session,
    turn: &Turn,
    execution: &CliExecutionRequest,
    args: &[String],
    prompt: &str,
    resume: bool,
) -> ExecutorResult<()> {
    runtime
        .launch(session, turn, async {
            runtime.assert_admitting()?;
            let proxy = launch_proxy(
                None,
                runtime.protocol().config.proxy.as_ref(),
                &execution.signal().cloned().unwrap_or_default(),
            )
            .await?;
            execution.assert_open()?;
            runtime.assert_admitting()?;
            assert_not_retired(turn)?;
            execution.mark_started().await?;
            execution.assert_open()?;
            runtime.assert_admitting()?;
            assert_not_retired(turn)?;
            let config = &runtime.protocol().config;
            let binary = config.binary()?;
            runtime.exits().assert_clear(&session.exit_key())?;
            let env = build_factory_environment(
                config,
                should_airgap_factory_invocation(&execution.model, resume),
            )?;
            let path = env.get(OsStr::new("PATH")).map(OsString::as_os_str);
            let mut child = spawn_command(&binary, path, CommandStdin::Piped, |command| {
                command
                    .args(args)
                    .current_dir(&execution.project_path)
                    .env_clear()
                    .envs(&env);
                apply_proxy(command, &proxy);
            })
            .await?;
            let mut stdin = child.take_stdin();
            let child = runtime.spawn_turn(session, turn, child)?;
            if !resume {
                runtime.add_provisional(session);
            }
            let signal = execution.signal();
            execution.assert_open()?;
            runtime
                .deliver_prompt(session, turn, &child, signal, async move {
                    capture_single_query_input_failure(stdin.as_mut(), Some(prompt), "Factory")
                        .await
                })
                .await?;
            execution.assert_open()?;
            assert_not_retired(turn)
        })
        .await
}

fn assert_not_retired(turn: &Turn) -> ExecutorResult<()> {
    if turn.is_aborted() {
        return Err("Factory session was retired before launch".into());
    }
    Ok(())
}

async fn discover_native_path(runtime: &FactoryCliRuntime, id: &str) -> ExecutorResult<String> {
    let protocol = runtime.protocol();
    let home = protocol.config.home_override()?;
    let signal = CancellationToken::new();
    let lookup = async {
        #[cfg(all(test, unix))]
        {
            let test_lookup = protocol.test_path_lookup.borrow().clone();
            if let Some(test_lookup) = test_lookup {
                return test_lookup(signal.clone()).await;
            }
        }
        find_factory_session_file_by_session_id(id, home.as_deref(), Some(&signal)).await
    };
    let result = match timeout(protocol.native_path_discovery_timeout, lookup).await {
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

pub(crate) async fn route_event(
    runtime: &FactoryCliRuntime,
    session: &Session,
    turn: &Turn,
    event: &Value,
) -> ExecutorResult<()> {
    test_fault::maybe_panic("factory_cli.route_event");
    if turn.is_source_retired() {
        return Ok(());
    }
    match event["type"].as_str() {
        Some("system") if event["subtype"] == "init" => {
            let Some(id) = event["session_id"].as_str().filter(|id| !id.is_empty()) else {
                return Ok(());
            };
            let expected = session.id();
            if !expected.is_empty() && expected != id {
                runtime.logger().warn(
                    "Factory process changed session identity.",
                    Some(&fields([
                        ("expectedSessionId", json!(expected)),
                        ("sessionId", json!(id)),
                    ])),
                );
                return Ok(());
            }
            session.set_id(id);
            if let Some(start) = turn.pending_start()
                && start.observe()
            {
                let native_path = discover_native_path(runtime, id).await;
                if turn.is_source_retired() {
                    return Ok(());
                }
                let result = (|| {
                    let next = CliStartedSession {
                        agent_session_id: id.to_owned(),
                        native_path: Some(native_path?),
                    };
                    if let Some(activate) = start.on_activated() {
                        match contain_sync("factory_cli.session_activated", || activate(&next)) {
                            Ok(activated) => activated?,
                            Err(report) => {
                                report.log_agent(
                                    &**runtime.logger(),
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
                    runtime.logger().warn(
                        "Factory native path resolution failed.",
                        Some(&fields([
                            ("sessionId", json!(id)),
                            ("error", json!(error.to_string())),
                        ])),
                    );
                    drop(runtime.terminate(session, turn));
                }
                start.settle(result);
            }
        }
        Some("message") => {
            let timestamp = match to_timestamp(&event["timestamp"])? {
                Some(time) => time,
                None => to_iso_string(runtime.now_ms())?,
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
                    runtime.publish_rows(session, turn, messages);
                }
            }
        }
        Some("tool_call") => {
            let timestamp = to_iso_string(runtime.now_ms())?;
            let part = json!({ "id": event["id"], "parameters": event["parameters"], "toolId": event["toolId"], "toolName": event["toolName"] });
            runtime.publish_rows(
                session,
                turn,
                [ChatMessage::ToolUse(convert_factory_tool_use(
                    &timestamp, &part,
                ))],
            );
        }
        Some("tool_result") => {
            runtime.publish_rows(
                session,
                turn,
                [ChatMessage::ToolResult(ToolResultMessage::new(
                    to_iso_string(runtime.now_ms())?,
                    event["id"].as_str().unwrap_or_default().to_owned(),
                    normalize_tool_result_content(
                        event.get("value").cloned().map(Opaque::from_value).as_ref(),
                    ),
                    is_truthy(&event["isError"]),
                    None,
                ))],
            );
        }
        Some("completion" | "result") if !turn.is_completed() && !turn.is_terminating() => {
            let final_response = (!turn.is_aborted())
                .then(|| event["finalText"].as_str())
                .flatten()
                .map(|text| AgentFinalResponse::Text {
                    text: visible_factory_assistant_text(text).to_owned(),
                });
            runtime.end_turn(
                session,
                turn,
                ProviderRunOutcome::Finished { final_response },
            );
        }
        _ => {}
    }
    Ok(())
}

async fn rollback(
    runtime: &FactoryCliRuntime,
    session: &Session,
    turn: &Turn,
    remove_session: bool,
    error: String,
) {
    turn.mark_aborted();
    turn.mark_source_retired();
    if let Some(start) = turn.pending_start() {
        start.settle(Err(error.into()));
    }
    let cleanup = turn.state().cleanup.take();
    session.touch(runtime.now_ms());
    drop(runtime.terminate(session, turn));
    if remove_session {
        runtime.remove_session(&session.id(), session);
    }
    if let Some(cleanup) = cleanup {
        remove_images(cleanup).await;
    }
}

async fn remove_images(directory: PrivateTempDir) {
    let _ = directory.cleanup().await;
}
