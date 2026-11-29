#![cfg(unix)]

use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    time::Duration,
};

use garcon_agent_factory::{
    config::create_factory_config,
    factory_cli::{FactoryCliRuntime, run_single_query},
    factory_models::FactoryModelCatalogService,
    history_loader::load_factory_chat_messages,
    runtime_types::{FactoryExecutionRequest, FactoryResumeRequest, FactoryStartRequest},
};
use garcon_agents_common::{
    direct::conformance_host::conformance_host,
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, runtime_event_type,
    },
};
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{ChatMessage, ToolUseChatMessage},
};
use garcon_interface::{
    host::{AgentEnvironmentReader, AgentLogger},
    producer::AgentFinalResponse,
    resources::ExecutorResult,
};
use garcon_js::{Clock, ManualClock, json::Opaque};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{process::Command, task::LocalSet, time::timeout};

const CUSTOM_MODEL: &str = "custom:Symbolic-0";
const HOSTED_MODEL: &str = "claude-opus-4-6";

struct Environment {
    binary: String,
    home: String,
}

impl AgentEnvironmentReader for Environment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok(match name {
            "FACTORY_BINARY" => Some(self.binary.clone()),
            "FACTORY_HOME_OVERRIDE" => Some(self.home.clone()),
            _ => None,
        })
    }
}

fn install_fixture(root: &Path) -> Environment {
    let binary = root.join("droid.ts");
    garcon_cases::fixtures::write_executable(&binary, include_bytes!("fixtures/droid.ts"), 0o700)
        .unwrap();
    Environment {
        binary: binary.to_str().unwrap().to_owned(),
        home: root.to_str().unwrap().to_owned(),
    }
}

fn request(
    root: &Path,
    command: &str,
    chat_id: &str,
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
) -> FactoryStartRequest {
    FactoryStartRequest {
        execution: FactoryExecutionRequest {
            chat_id: chat_id.to_owned(),
            project_path: root.to_str().unwrap().to_owned(),
            model: String::new(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            operation: AgentRuntimeOperation {
                run_id: command.to_owned(),
                publish: Rc::new(move |event| events.borrow_mut().push(event)),
            },
            execution_admission: None,
        },
        command: command.to_owned(),
        images: Vec::new(),
        on_session_activated: None,
    }
}

fn setup(root: &Path) -> FactoryCliRuntime {
    let config = Rc::new(create_factory_config(Rc::new(install_fixture(root))));
    let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(946_684_800_000));
    let models = Rc::new(FactoryModelCatalogService::new(
        config.clone(),
        clock.clone(),
    ));
    let host = conformance_host("factory", root).unwrap();
    FactoryCliRuntime::new(config, host.logger, models, clock, Default::default())
}

#[tokio::test]
async fn starts_only_with_a_native_transcript_and_resumes_after_the_process_exits() {
    LocalSet::new().run_until(async {
        timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let events = Rc::new(RefCell::new(Vec::new()));
            let initial = request(root.path(), "hold", "synthetic-chat", events.clone());
            let established = runtime.start_session(initial).await.unwrap();
            let id = established.agent_session_id;
            let path = established.native_path.unwrap();
            assert_eq!(runtime.running_sessions()[0].agent_session_id, id);
            assert!(runtime.abort(&id).await.unwrap());
            assert!(runtime.running_sessions().is_empty());
            assert!(events.borrow().is_empty());

            runtime.run_turn(FactoryResumeRequest {
                start: request(root.path(), "continued", "synthetic-chat", events.clone()), agent_session_id: id,
            }).await.unwrap();
            {
                let rows = events.borrow();
                assert!(matches!(&rows[0], AgentRuntimeEvent::Rows { rows } if matches!(&rows[0].message, ChatMessage::ToolUse(ToolUseChatMessage::List { path, .. }) if path.as_deref() == Some("."))));
                assert!(matches!(&rows[1], AgentRuntimeEvent::Rows { rows } if matches!(&rows[0].message, ChatMessage::ToolResult(_))));
                assert!(matches!(&rows[3], AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) }, .. } if text == "Reply: continued"));
            }

            let original = Command::new("bun").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/history.ts")).arg(&path).output().await.unwrap();
            assert!(original.status.success(), "{}", String::from_utf8_lossy(&original.stderr));
            let history = load_factory_chat_messages(&path, None, true).await.unwrap();
            let history: Vec<_> = history.into_iter().map(|row| row.value).collect();
            assert_eq!(serde_json::to_vec(&history).unwrap(), original.stdout);
            runtime.shutdown();
        }).await.unwrap();
    }).await;
}

#[tokio::test]
async fn resolves_startsession_on_system_init_before_the_turn_finishes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut start = request(root.path(), "hold", "synthetic-chat", events.clone());
            start.execution.model = HOSTED_MODEL.to_owned();
            let started = timeout(Duration::from_secs(10), runtime.start_session(start))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(started.agent_session_id, "synthetic");
            let path = root.path().join(".factory/sessions/synthetic.jsonl");
            assert_eq!(started.native_path.as_deref(), path.to_str());
            assert!(events.borrow().is_empty());
            assert_eq!(
                runtime.running_sessions()[0].agent_session_id,
                started.agent_session_id
            );
            let invocation = invocation(root.path()).await;
            assert_auto_updates_disabled(&invocation);
            assert!(invocation["env"].get("FACTORY_AIRGAP_ENABLED").is_none());
            assert!(runtime.abort(&started.agent_session_id).await.unwrap());
            runtime.shutdown();
        })
        .await;
}

#[tokio::test]
async fn resolves_startsession_to_the_real_factory_jsonl_path_when_available() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let path = root.path().join(".factory/sessions/synthetic.jsonl");
            let activated = Rc::new(RefCell::new(None));
            let mut start = request(root.path(), "hold", "synthetic-chat", Rc::default());
            start.on_session_activated = Some(Rc::new({
                let activated = activated.clone();
                move |started| {
                    activated.replace(Some((
                        started.agent_session_id.clone(),
                        started.native_path.clone(),
                    )));
                    Ok(())
                }
            }));
            let started = timeout(Duration::from_secs(10), runtime.start_session(start))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(started.agent_session_id, "synthetic");
            assert_eq!(started.native_path.as_deref(), path.to_str());
            assert_eq!(
                *activated.borrow(),
                Some((started.agent_session_id.clone(), started.native_path))
            );
            assert!(path.is_file());
            assert!(runtime.abort(&started.agent_session_id).await.unwrap());
            runtime.shutdown();
        })
        .await;
}

#[tokio::test]
async fn a_failed_start_does_not_publish_a_session_or_an_active_turn() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            assert_failed_start(
                &runtime,
                root.path(),
                "exit before init",
                "Factory process exited before session init (code 7)",
            )
            .await;
            runtime.shutdown();
        })
        .await;
}

async fn assert_failed_start(
    runtime: &FactoryCliRuntime,
    root: &Path,
    prompt: &str,
    message: &str,
) {
    let mut start = request(root, prompt, "synthetic-chat", Rc::default());
    start.on_session_activated = Some(Rc::new(|_| panic!("published an unverified session")));
    let result = timeout(Duration::from_secs(10), runtime.start_session(start))
        .await
        .unwrap();
    assert_eq!(result.err().expect("start must fail").to_string(), message);
    assert!(runtime.running_sessions().is_empty());
}

#[tokio::test]
async fn rejects_startsession_when_factory_does_not_expose_a_real_jsonl_path() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            assert_failed_start(
                &runtime,
                root.path(),
                "missing native file",
                "Factory did not create a JSONL transcript path for session missing",
            )
            .await;
            timeout(Duration::from_secs(10), async {
                let marker = root.path().join("unverified-child-terminated");
                while !tokio::fs::try_exists(&marker).await.unwrap() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the child with no transcript must be terminated");
            runtime.shutdown();
        })
        .await;
}

#[tokio::test]
async fn continues_an_existing_session_and_emits_assistant_messages() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let runtime = setup(root.path());
        let id = "factory-resumed";
        let events = Rc::new(RefCell::new(Vec::new()));
        let running_at_terminal = Rc::new(Cell::new(None));
        let mut start = request(root.path(), "factory resume", "synthetic-chat", events.clone());
        start.execution.model = HOSTED_MODEL.to_owned();
        start.execution.thinking_mode = ThinkingMode::Medium;
        start.execution.permission_mode = PermissionMode::AcceptEdits;
        let publish = start.execution.operation.publish.clone();
        start.execution.operation.publish = Rc::new({
            let runtime = runtime.clone();
            let running_at_terminal = running_at_terminal.clone();
            move |event| {
                if matches!(event, AgentRuntimeEvent::RunEnded { .. }) {
                    running_at_terminal.set(Some(runtime.running_sessions().iter().any(|session| session.agent_session_id == id)));
                }
                publish(event);
            }
        });
        timeout(Duration::from_secs(10), runtime.run_turn(FactoryResumeRequest {
            start, agent_session_id: id.to_owned(),
        })).await.unwrap().unwrap();
        assert!(matches!(events.borrow().as_slice(), [
            AgentRuntimeEvent::Rows { rows },
            AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) }, .. },
        ] if matches!(rows.as_slice(), [row] if matches!(&row.message, ChatMessage::Assistant(message) if message.content == "factory reply"))
            && text == "Final A.\n\nFinal B."));
        assert_eq!(running_at_terminal.get(), Some(false));
        let invocation = invocation(root.path()).await;
        assert!(invocation["env"].get("FACTORY_AIRGAP_ENABLED").is_none());
        assert_eq!(arg_value(&invocation, "--session-id"), Some(id));
        runtime.shutdown();
    }).await;
}

#[tokio::test]
async fn the_one_shot_returns_visible_text_and_does_not_echo_invalid_output() {
    let root = tempfile::tempdir().unwrap();
    let config = Rc::new(create_factory_config(Rc::new(install_fixture(root.path()))));
    let models = FactoryModelCatalogService::new(config.clone(), Rc::new(ManualClock::new(0)));
    let options = json!({ "cwd": root.path(), "timeoutMs": 5000 });
    assert_eq!(
        run_single_query("synthetic answer", &options, None, &config, &models)
            .await
            .unwrap(),
        "synthetic answer"
    );
    let error = run_single_query("invalid reply", &options, None, &config, &models).await;
    assert_invalid_single_query(error);
}

fn assert_invalid_single_query(result: ExecutorResult<String>) {
    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Factory emitted invalid JSON for a single query"
    );
    assert!(error.downcast_ref::<serde_json::Error>().is_none());
}

async fn invocation(root: &Path) -> Value {
    let bytes = tokio::fs::read(root.join("droid-invocation.json"))
        .await
        .unwrap();
    garcon_js::json::from_slice(&bytes).unwrap()
}

fn assert_auto_updates_disabled(invocation: &Value) {
    assert_eq!(
        invocation["env"]["FACTORY_DROID_AUTO_UPDATE_ENABLED"],
        "false"
    );
    assert_eq!(invocation["env"]["FACTORYD_DISABLE_AUTO_UPDATE"], "true");
    assert_eq!(invocation["env"]["DROID_DISABLE_AUTO_UPDATE"], "true");
}

fn arg_value<'a>(invocation: &'a Value, flag: &str) -> Option<&'a str> {
    let args = invocation["args"].as_array().unwrap();
    let at = args.iter().position(|arg| arg == flag)?;
    args.get(at + 1)?.as_str()
}

async fn query(root: &Path, prompt: &str, model: &str, effort: &str) -> ExecutorResult<String> {
    let config = Rc::new(create_factory_config(Rc::new(install_fixture(root))));
    let models = FactoryModelCatalogService::new(config.clone(), Rc::new(ManualClock::new(0)));
    let options = json!({ "cwd": root, "model": model, "thinkingMode": effort, "timeoutMs": 5000 });
    LocalSet::new()
        .run_until(run_single_query(prompt, &options, None, &config, &models))
        .await
}

#[tokio::test]
async fn enables_factory_airgap_for_custom_model_one_shot_execution() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(
        query(root.path(), "hello", CUSTOM_MODEL, "none")
            .await
            .unwrap(),
        "hello"
    );
    let invocation = invocation(root.path()).await;
    assert_auto_updates_disabled(&invocation);
    assert_eq!(invocation["env"]["FACTORY_AIRGAP_ENABLED"], "1");
}

#[tokio::test]
async fn does_not_enable_factory_airgap_for_hosted_model_one_shot_execution() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(
        query(root.path(), "hello", HOSTED_MODEL, "none")
            .await
            .unwrap(),
        "hello"
    );
    let invocation = invocation(root.path()).await;
    assert_auto_updates_disabled(&invocation);
    assert!(invocation["env"].get("FACTORY_AIRGAP_ENABLED").is_none());
}

#[tokio::test]
async fn names_a_one_shot_reply_that_is_not_json_without_echoing_it() {
    let root = tempfile::tempdir().unwrap();
    assert_invalid_single_query(query(root.path(), "invalid reply", HOSTED_MODEL, "none").await);
}

#[tokio::test]
async fn forwards_exact_one_shot_effort_without_the_interactive_fallback_ladder() {
    let root = tempfile::tempdir().unwrap();
    query(root.path(), "hello", HOSTED_MODEL, "ultra")
        .await
        .unwrap();
    assert_eq!(
        arg_value(&invocation(root.path()).await, "--reasoning-effort"),
        Some("ultra")
    );
    query(root.path(), "hello", HOSTED_MODEL, "none")
        .await
        .unwrap();
    let invocation = invocation(root.path()).await;
    assert!(
        !invocation["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--reasoning-effort")
    );
}

#[tokio::test]
async fn enables_factory_airgap_for_custom_model_sessions() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let mut start = request(root.path(), "hold", "synthetic-chat", Rc::default());
            start.execution.model = CUSTOM_MODEL.to_owned();
            let started = timeout(Duration::from_secs(10), runtime.start_session(start))
                .await
                .unwrap()
                .unwrap();
            let invocation = invocation(root.path()).await;
            assert_auto_updates_disabled(&invocation);
            assert_eq!(invocation["env"]["FACTORY_AIRGAP_ENABLED"], "1");
            assert_eq!(arg_value(&invocation, "--model"), Some(CUSTOM_MODEL));
            assert!(runtime.abort(&started.agent_session_id).await.unwrap());
            runtime.shutdown();
        })
        .await;
}

#[tokio::test]
async fn keeps_custom_model_resume_online_while_preserving_the_model_argument() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let mut start = request(root.path(), "continued", "synthetic-chat", Rc::default());
            start.execution.model = CUSTOM_MODEL.to_owned();
            timeout(
                Duration::from_secs(10),
                runtime.run_turn(FactoryResumeRequest {
                    start,
                    agent_session_id: "custom-synthetic".to_owned(),
                }),
            )
            .await
            .unwrap()
            .unwrap();
            let invocation = invocation(root.path()).await;
            assert_auto_updates_disabled(&invocation);
            assert!(invocation["env"].get("FACTORY_AIRGAP_ENABLED").is_none());
            assert_eq!(arg_value(&invocation, "--model"), Some(CUSTOM_MODEL));
            assert_eq!(
                arg_value(&invocation, "--session-id"),
                Some("custom-synthetic")
            );
            runtime.shutdown();
        })
        .await;
}

#[tokio::test]
async fn does_not_add_factory_unsafe_bypass_flags_for_manual_bypass() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let mut start = request(root.path(), "continued", "synthetic-chat", Rc::default());
            start.execution.model = HOSTED_MODEL.to_owned();
            start.execution.permission_mode = PermissionMode::ManualBypass;
            timeout(
                Duration::from_secs(10),
                runtime.run_turn(FactoryResumeRequest {
                    start,
                    agent_session_id: "manual-synthetic".to_owned(),
                }),
            )
            .await
            .unwrap()
            .unwrap();
            let invocation = invocation(root.path()).await;
            let args = invocation["args"].as_array().unwrap();
            assert!(
                !args
                    .iter()
                    .any(|arg| arg == "--auto" || arg == "--skip-permissions-unsafe")
            );
            runtime.shutdown();
        })
        .await;
}

fn event_types(events: &[AgentRuntimeEvent]) -> Vec<&'static str> {
    events
        .iter()
        .map(|event| match event {
            AgentRuntimeEvent::Rows { .. } => "rows",
            AgentRuntimeEvent::Session { .. } => "session",
            AgentRuntimeEvent::Notice { .. } => "notice",
            AgentRuntimeEvent::Permission { .. } => "permission",
            AgentRuntimeEvent::RunEnded { .. } => "run-ended",
            AgentRuntimeEvent::Steerable => "steerable",
        })
        .collect()
}

#[tokio::test]
async fn a_cli_that_cannot_be_started_is_reported_as_the_original_reports_it() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        // The name is nowhere on the PATH of a test machine.
        let missing = "garcon-factory-missing-4e8b1d";
        let original = Command::new("bun")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/missing-binary.ts"))
            .arg(missing)
            .arg(root.path())
            .output()
            .await
            .unwrap();
        assert!(original.status.success(), "{}", String::from_utf8_lossy(&original.stderr));
        let original: Value = garcon_js::json::from_slice(&original.stdout).unwrap();

        let host = conformance_host("factory", root.path()).unwrap();
        let config = Rc::new(create_factory_config(Rc::new(Environment {
            binary: missing.to_owned(),
            home: root.path().to_str().unwrap().to_owned(),
        })));
        let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(0));
        let models = Rc::new(FactoryModelCatalogService::new(config.clone(), clock.clone()));
        let runtime = FactoryCliRuntime::new(config.clone(), host.logger, models.clone(), clock, Default::default());
        let options = json!({ "projectPath": root.path(), "thinkingMode": "none", "model": "synthetic/model" });
        let events = Rc::new(RefCell::new(Vec::new()));
        let reports = json!([
            { "label": "single query", "failure": run_single_query(" fixture prompt \n", &options, None, &config, &models).await.err().map(|error| error.to_string()) },
            { "label": "start", "failure": runtime.start_session(request(root.path(), "fixture prompt", "synthetic-chat", events.clone())).await.err().map(|error| error.to_string()) },
        ]);
        let running = runtime.running_sessions();
        runtime.shutdown();

        assert_eq!(
            json!({ "reports": reports, "events": event_types(&events.borrow()) }),
            original
        );
        let not_found = format!("Executable not found in $PATH: \"{missing}\"");
        assert_eq!(original["reports"][0]["failure"], not_found);
        assert_eq!(original["reports"][1]["failure"], not_found);
        assert!(running.is_empty());
    }).await;
}

#[derive(Default)]
struct WarningLogger {
    warnings: RefCell<Vec<(String, Value)>>,
}

impl AgentLogger for WarningLogger {
    fn debug(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        let fields = fields
            .map(|fields| {
                Value::Object(
                    fields
                        .iter()
                        .map(|(key, value)| (key.clone(), value.as_value().clone()))
                        .collect(),
                )
            })
            .unwrap_or(Value::Null);
        self.warnings
            .borrow_mut()
            .push((message.to_owned(), fields));
    }
    fn error(&self, _message: &str, _fields: Option<&IndexMap<String, Opaque>>) {}
}

#[tokio::test]
async fn tlv5_l07_08_factory_unit_01_contains_a_closed_prior_publisher_without_disturbing_the_current_turn()
 {
    // The prior publisher panics by design; keep its message out of the test output.
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let closed = LocalSet::new()
        .run_until(async { tokio::task::spawn_local(closed_prior_publisher()).await })
        .await;
    std::panic::set_hook(previous_hook);
    if let Err(error) = closed {
        panic!("{error}");
    }
}

async fn closed_prior_publisher() {
    timeout(Duration::from_secs(20), async {
        let root = tempfile::tempdir().unwrap();
        let config = Rc::new(create_factory_config(Rc::new(install_fixture(root.path()))));
        let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(946_684_800_000));
        let models = Rc::new(FactoryModelCatalogService::new(
            config.clone(),
            clock.clone(),
        ));
        let logger = Rc::new(WarningLogger::default());
        let runtime =
            FactoryCliRuntime::new(config, logger.clone(), models, clock, Default::default());
        let id = "factory-session-closed-publisher";
        let start = |command: &str, publish: Rc<dyn Fn(AgentRuntimeEvent)>| FactoryStartRequest {
            execution: FactoryExecutionRequest {
                chat_id: "chat-closed-publisher".to_owned(),
                project_path: root.path().to_str().unwrap().to_owned(),
                model: String::new(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                operation: AgentRuntimeOperation {
                    run_id: command.to_owned(),
                    publish,
                },
                execution_admission: None,
            },
            command: command.to_owned(),
            images: Vec::new(),
            on_session_activated: None,
        };
        let closed = Rc::new(Cell::new(false));
        let first_types = Rc::new(RefCell::new(Vec::new()));
        let first_turn = FactoryResumeRequest {
            start: start(
                "first",
                Rc::new({
                    let closed = Rc::clone(&closed);
                    let first_types = Rc::clone(&first_types);
                    move |event| {
                        if closed.get() {
                            panic!("Transcript producer sink is closed");
                        }
                        first_types
                            .borrow_mut()
                            .push(runtime_event_type(&event).to_owned());
                    }
                }),
            ),
            agent_session_id: id.to_owned(),
        };
        runtime.run_turn(first_turn).await.unwrap();
        closed.set(true);

        let second = Rc::new(RefCell::new(Vec::new()));
        let resume = FactoryResumeRequest {
            start: start(
                "second",
                Rc::new({
                    let second = Rc::clone(&second);
                    move |event| {
                        if matches!(event, AgentRuntimeEvent::Steerable) {
                            return;
                        }
                        second.borrow_mut().push(event);
                    }
                }),
            ),
            agent_session_id: id.to_owned(),
        };
        let second_turn = tokio::task::spawn_local({
            let runtime = runtime.clone();
            async move { runtime.run_turn(resume).await }
        });
        // The prior process trails its output once its turn has ended.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if logger
                .warnings
                .borrow()
                .iter()
                .any(|(message, _)| message == "Factory publisher rejected an event.")
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the rejected trailing output was not reported"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        timeout(Duration::from_secs(10), second_turn)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        runtime.shutdown();

        assert_eq!(*first_types.borrow(), ["run-ended"]);
        let second = second.borrow();
        let types = second.iter().map(runtime_event_type).collect::<Vec<_>>();
        assert_eq!(types, ["rows", "run-ended"]);
        let Some(AgentRuntimeEvent::Rows { rows }) = second.first() else {
            panic!("the current turn published no rows");
        };
        assert_eq!(
            serde_json::to_value(&rows[0].message).unwrap()["content"],
            "accepted current output"
        );
        assert!(
            logger.warnings.borrow().iter().any(|(message, details)| {
                message == "Factory publisher rejected an event."
                    && details["eventType"] == "rows"
                    && details["error"] == "Transcript producer sink is closed"
            }),
            "{:?}",
            logger.warnings
        );
    })
    .await
    .unwrap();
}
