#![cfg(unix)]

use std::{cell::RefCell, os::unix::fs::PermissionsExt, path::Path, rc::Rc, time::Duration};

use garcon_agent_factory::{
    config::create_factory_config,
    factory_cli::{FactoryCliRuntime, run_single_query},
    factory_models::FactoryModelCatalogService,
    history_loader::load_factory_chat_messages,
    runtime_types::{FactoryExecutionRequest, FactoryResumeRequest, FactoryStartRequest},
};
use garcon_agents_common::{
    direct::conformance_host::conformance_host,
    execution::runtime_events::{AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome},
};
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{ChatMessage, ToolUseChatMessage},
};
use garcon_interface::{
    host::AgentEnvironmentReader, producer::AgentFinalResponse, resources::ExecutorResult,
};
use garcon_js::{Clock, ManualClock};
use serde_json::{Value, json};
use tokio::{fs, process::Command, task::LocalSet, time::timeout};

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

async fn install_fixture(root: &Path) -> Environment {
    let binary = root.join("droid.ts");
    fs::write(&binary, include_str!("fixtures/droid.ts"))
        .await
        .unwrap();
    fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))
        .await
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

async fn setup(root: &Path) -> FactoryCliRuntime {
    let config = Rc::new(create_factory_config(Rc::new(install_fixture(root).await)));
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
            let runtime = setup(root.path()).await;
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
async fn a_failed_start_does_not_publish_a_session_or_an_active_turn() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path()).await;
            for (prompt, message) in [
                (
                    "exit before init",
                    "Factory process exited before session init (code 7)",
                ),
                (
                    "missing native file",
                    "Factory did not create a JSONL transcript path for session missing",
                ),
            ] {
                let mut start = request(
                    root.path(),
                    prompt,
                    "synthetic-chat",
                    Rc::new(RefCell::new(Vec::new())),
                );
                start.on_session_activated =
                    Some(Rc::new(|_| panic!("published an unverified session")));
                let result = timeout(Duration::from_secs(10), runtime.start_session(start))
                    .await
                    .unwrap();
                assert_eq!(result.err().expect("start must fail").to_string(), message);
                assert!(runtime.running_sessions().is_empty());
            }
            runtime.shutdown();
        })
        .await;
}

#[tokio::test]
async fn the_one_shot_returns_visible_text_and_does_not_echo_invalid_output() {
    let root = tempfile::tempdir().unwrap();
    let config = Rc::new(create_factory_config(Rc::new(
        install_fixture(root.path()).await,
    )));
    let models = FactoryModelCatalogService::new(config.clone(), Rc::new(ManualClock::new(0)));
    let options = json!({ "cwd": root.path(), "timeoutMs": 5000 });
    assert_eq!(
        run_single_query("synthetic answer", &options, None, &config, &models)
            .await
            .unwrap(),
        "synthetic answer"
    );
    let error = run_single_query("invalid reply", &options, None, &config, &models)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Factory emitted invalid JSON for a single query"
    );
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
