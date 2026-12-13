#![cfg(unix)]

use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_agent_factory::{
    FactoryAgentIntegration,
    config::create_factory_config,
    factory_cli::{FactoryCliRuntime, factory_cli_runtime, run_single_query},
    factory_models::FactoryModelCatalogService,
    history_loader::load_factory_chat_messages,
};
use garcon_agents_common::{
    cli_turn::request::{CliExecutionRequest, CliResumeRequest, CliStartRequest},
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, runtime_event_type,
    },
};
use garcon_base::errors::{ErrorInput, error_metadata, has_node_error_code};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{ChatMessage, ToolUseChatMessage},
};
use garcon_interface::{
    execution::AgentExecutionAdmission,
    host::{AgentEnvironmentReader, AgentLogger},
    integration::AgentIntegrationClass,
    producer::AgentFinalResponse,
    resources::ExecutorResult,
};
use garcon_js::{Clock, ManualClock};
use garcon_test_doubles::{ProducerProbe, RecordingLogger, conformance_host};
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

const CUSTOM_MODEL: &str = "custom:Symbolic-0";
const HOSTED_MODEL: &str = "claude-opus-4-6";

mod process_exit;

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
    garcon_cases::fixtures::write_executable(
        &binary,
        include_bytes!("../fixtures/droid.ts"),
        0o700,
    )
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
) -> CliStartRequest {
    CliStartRequest {
        execution: CliExecutionRequest {
            chat_id: chat_id.to_owned(),
            project_path: root.to_str().unwrap().to_owned(),
            model: String::new(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            operation: AgentRuntimeOperation {
                run_id: command.to_owned(),
                publish: Rc::new(move |event| events.borrow_mut().push(event)),
            },
            admission: None,
        },
        command: command.to_owned(),
        attachments: Vec::new(),
        on_session_activated: None,
    }
}

fn setup(root: &Path) -> FactoryCliRuntime {
    let host = conformance_host("factory", root).unwrap();
    setup_with_logger(root, host.logger)
}

fn setup_with_logger(root: &Path, logger: Rc<dyn AgentLogger>) -> FactoryCliRuntime {
    let config = Rc::new(create_factory_config(Rc::new(install_fixture(root))));
    configured_runtime(config, logger)
}

fn configured_runtime(
    config: Rc<garcon_agent_factory::config::FactoryConfig>,
    logger: Rc<dyn AgentLogger>,
) -> FactoryCliRuntime {
    let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(946_684_800_000));
    let models = Rc::new(FactoryModelCatalogService::new(
        config.clone(),
        clock.clone(),
    ));
    factory_cli_runtime(config, logger, models, clock, Default::default())
}

struct LaunchProxy;

#[async_trait::async_trait(?Send)]
impl garcon_interface::host::AgentProxyReader for LaunchProxy {
    async fn resolve(
        &self,
        _: tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<ProviderProxyPolicy> {
        Ok(ProviderProxyPolicy::Custom {
            http_proxy: None,
            https_proxy: Some("http://proxy.example:3128".into()),
            no_proxy: String::new(),
        })
    }
}
fn proxied_factory(root: &Path) -> Rc<garcon_agent_factory::config::FactoryConfig> {
    let mut env = install_fixture(root);
    let binary = root.join("proxy-droid");
    garcon_cases::fixtures::write_executable(
        &binary,
        br#"#!/bin/sh
[ "$HTTPS_PROXY" = http://proxy.example:3128 ] && [ "$https_proxy" = "$HTTPS_PROXY" ] || exit 81
[ "${HTTP_PROXY+x}${http_proxy+x}${ALL_PROXY+x}${all_proxy+x}" = "" ] || exit 82
[ "${NO_PROXY-unset}:${no_proxy-unset}" = : ] || exit 83
exec "${0%/*}/droid.ts" "$@"
"#,
        0o700,
    )
    .unwrap();
    env.binary = binary.to_str().unwrap().to_owned();
    Rc::new(create_factory_config(Rc::new(env)).with_proxy(Rc::new(LaunchProxy)))
}
#[tokio::test]
async fn starts_only_with_a_native_transcript_and_resumes_after_the_process_exits() {
    LocalSet::new().run_until(async {
        timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let logger = conformance_host("factory", root.path()).unwrap().logger;
            let runtime = configured_runtime(proxied_factory(root.path()), logger);
            let events = Rc::new(RefCell::new(Vec::new()));
            let initial = request(root.path(), "hold", "synthetic-chat", events.clone());
            let established = runtime.start_session(initial).await.unwrap();
            let id = established.agent_session_id;
            let path = established.native_path.unwrap();
            assert_eq!(runtime.running_sessions()[0].agent_session_id, id);
            assert!(runtime.abort(&id).await.unwrap());
            assert!(runtime.running_sessions().is_empty());
            assert!(events.borrow().is_empty());

            runtime.run_turn(CliResumeRequest {
                start: request(root.path(), "continued", "synthetic-chat", events.clone()), agent_session_id: id,
            }).await.unwrap();
            {
                let rows = events.borrow();
                assert!(matches!(&rows[0], AgentRuntimeEvent::Rows { rows } if matches!(&rows[0].message, ChatMessage::ToolUse(ToolUseChatMessage::List { path, .. }) if path.as_deref() == Some("."))));
                assert!(matches!(&rows[1], AgentRuntimeEvent::Rows { rows } if matches!(&rows[0].message, ChatMessage::ToolResult(_))));
                assert!(matches!(&rows[3], AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) }, .. } if text == "Reply: continued"));
            }

            let history = load_factory_chat_messages(&path, None, true).await.unwrap();
            let history: Vec<_> = history.into_iter().map(|row| row.value).collect();
            assert_eq!(serde_json::to_string(&history).unwrap(), r#"[{"timestamp":"2000-01-01T00:00:00.000Z","content":"Reply: continued","type":"assistant-message"}]"#);
            runtime.shutdown().await.unwrap();
        }).await.unwrap();
    }).await;
}

#[tokio::test]
async fn a_termination_that_panics_fails_every_abort_and_a_later_turn_on_the_session_runs() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let runtime = setup(root.path());
                let events = Rc::new(RefCell::new(Vec::new()));
                let initial = request(root.path(), "hold-exit", "synthetic-chat", events.clone());
                let id = runtime
                    .start_session(initial)
                    .await
                    .unwrap()
                    .agent_session_id;
                wait_for_marker(root.path(), "first-ready").await;
                let fault = test_fault::arm_once("factory_cli.termination");
                let mut first = std::pin::pin!(runtime.abort(&id));
                assert!(futures::poll!(&mut first).is_pending());
                let mut second = std::pin::pin!(runtime.abort(&id));
                assert!(futures::poll!(&mut second).is_pending());
                tokio::fs::write(root.path().join("allow-exit"), "")
                    .await
                    .unwrap();
                let (first, second) = tokio::join!(first, second);
                drop(fault);
                for result in [first, second] {
                    assert_eq!(
                        result.unwrap_err().to_string(),
                        "factory_cli.termination panicked: test fault at factory_cli.termination"
                    );
                }
                assert!(runtime.running_sessions().is_empty());
                runtime
                    .run_turn(CliResumeRequest {
                        start: request(root.path(), "continued", "synthetic-chat", events.clone()),
                        agent_session_id: id.clone(),
                    })
                    .await
                    .unwrap();
                assert!(events.borrow().iter().any(|event| matches!(
                    event,
                    AgentRuntimeEvent::RunEnded {
                        outcome: ProviderRunOutcome::Finished {
                            final_response: Some(AgentFinalResponse::Text { text })
                        },
                        ..
                    } if text == "Reply: continued"
                )));
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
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
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn routes_a_first_stdout_frame_that_starts_with_a_byte_order_mark() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let events = Rc::new(RefCell::new(Vec::new()));
            let start = request(root.path(), "byte-order-mark", "synthetic-chat", events);
            let started = timeout(Duration::from_secs(10), runtime.start_session(start))
                .await
                .expect("the init frame after a byte order mark was not routed")
                .unwrap();
            assert_eq!(started.agent_session_id, "synthetic");
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn refuses_to_resume_without_a_session_or_chat_id() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let events = Rc::new(RefCell::new(Vec::new()));
            let error = runtime
                .run_turn(CliResumeRequest {
                    start: request(root.path(), "continued", "synthetic-chat", events.clone()),
                    agent_session_id: String::new(),
                })
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Cannot resume without session ID");
            let error = runtime
                .run_turn(CliResumeRequest {
                    start: request(root.path(), "continued", "", events.clone()),
                    agent_session_id: "synthetic".to_owned(),
                })
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Cannot resume without chat ID");
            assert!(!root.path().join("droid-invocation.json").exists());
            assert!(events.borrow().is_empty());
            runtime.shutdown().await.unwrap();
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
            runtime.shutdown().await.unwrap();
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
            runtime.shutdown().await.unwrap();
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
            runtime.shutdown().await.unwrap();
        })
        .await;
}

struct EstablishedSource {
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
    published: Rc<Notify>,
}

impl EstablishedSource {
    async fn start(runtime: &FactoryCliRuntime, root: &Path) -> Self {
        let events = Rc::new(RefCell::new(Vec::new()));
        let published = Rc::new(Notify::new());
        let mut start = request(root, "collision-owner", "chat-a", events.clone());
        let publish = start.execution.operation.publish.clone();
        start.execution.operation.publish = Rc::new({
            let published = published.clone();
            move |event| {
                publish(event);
                published.notify_one();
            }
        });
        assert_eq!(
            runtime.start_session(start).await.unwrap().agent_session_id,
            "synthetic"
        );
        published.notified().await;
        assert_eq!(event_types(&events.borrow()), ["run-ended"]);
        Self { events, published }
    }

    async fn assert_still_publishes(&self, root: &Path) {
        tokio::fs::write(root.join("owner-output"), "")
            .await
            .unwrap();
        self.published.notified().await;
        assert_eq!(event_types(&self.events.borrow()), ["run-ended", "rows"]);
        assert!(
            matches!(&self.events.borrow()[1], AgentRuntimeEvent::Rows { rows }
            if matches!(&rows[0].message, ChatMessage::Assistant(message)
                if message.content == "still belongs to chat A"))
        );
    }
}

#[tokio::test]
async fn rejects_a_cross_chat_native_session_collision_without_rebinding_either_publisher() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let runtime = setup(root.path());
                let owner = EstablishedSource::start(&runtime, root.path()).await;
                let collision = Rc::new(RefCell::new(Vec::new()));
                let error = runtime
                    .start_session(request(
                        root.path(),
                        "collision-rejected",
                        "chat-b",
                        collision.clone(),
                    ))
                    .await
                    .err()
                    .expect("cross-chat binding must fail");
                assert!(error.to_string().contains("already bound to another chat"));
                wait_for_marker(root.path(), "unverified-child-terminated").await;
                let reuse = runtime
                    .run_turn(CliResumeRequest {
                        start: request(root.path(), "fence-next", "chat-b", collision.clone()),
                        agent_session_id: "synthetic".into(),
                    })
                    .await;
                assert!(
                    matches!(&reuse, Err(error) if error.to_string() == "Chat ID mismatch"),
                    "colliding rollback removed the established session: {reuse:?}"
                );
                owner.assert_still_publishes(root.path()).await;
                assert!(collision.borrow().is_empty());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_07_factory_unit_01_preserves_an_established_source_when_a_fresh_session_fails_to_spawn()
 {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let runtime = setup(root.path());
                let owner = EstablishedSource::start(&runtime, root.path()).await;
                tokio::fs::remove_file(root.path().join("droid.ts"))
                    .await
                    .unwrap();
                let error = runtime
                    .start_session(request(root.path(), "replacement", "chat-a", Rc::default()))
                    .await
                    .err()
                    .expect("replacement cannot spawn");
                assert!(
                    error.to_string().starts_with("Factory spawn failed: "),
                    "{error}"
                );
                assert!(
                    has_node_error_code(ErrorInput::Error(error.source().unwrap()), "ENOENT"),
                    "{error}"
                );
                owner.assert_still_publishes(root.path()).await;
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn rolls_back_a_synchronous_resume_spawn_failure_so_the_session_can_retry() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let runtime = setup(root.path());
                let binary = root.path().join("droid.ts");
                tokio::fs::remove_file(&binary).await.unwrap();
                let resume = |command| CliResumeRequest {
                    start: request(root.path(), command, "synthetic-chat", Rc::default()),
                    agent_session_id: "synthetic".to_owned(),
                };
                let error = runtime.run_turn(resume("first")).await.unwrap_err();
                assert!(
                    error.to_string().starts_with("Factory spawn failed: "),
                    "{error}"
                );
                assert!(
                    has_node_error_code(ErrorInput::Error(error.source().unwrap()), "ENOENT"),
                    "{error}"
                );
                assert!(runtime.running_sessions().is_empty());
                install_fixture(root.path());
                runtime.run_turn(resume("retry")).await.unwrap();
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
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
        timeout(Duration::from_secs(10), runtime.run_turn(CliResumeRequest {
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
        runtime.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn the_one_shot_returns_visible_text_and_does_not_echo_invalid_output() {
    let root = tempfile::tempdir().unwrap();
    let config = proxied_factory(root.path());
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

async fn wait_for_marker(root: &Path, name: &str) {
    let path = root.join(name);
    while !tokio::fs::try_exists(&path).await.unwrap() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn releases_session_sources_without_killing_a_sibling() {
    LocalSet::new()
        .run_until(async {
            for idle in [false, true] {
                timeout(Duration::from_secs(10), async {
                    let root = tempfile::tempdir().unwrap();
                    let runtime = setup(root.path());
                    let launch = |id: &'static str, chat, prompt| {
                        let start = request(root.path(), prompt, chat, Rc::default());
                        let runtime = runtime.clone();
                        tokio::task::spawn_local(async move {
                            runtime
                                .run_turn(CliResumeRequest {
                                    start,
                                    agent_session_id: id.into(),
                                })
                                .await
                                .unwrap();
                        })
                    };
                    let first = launch(
                        "owner",
                        "chat-a",
                        if idle {
                            "release-idle"
                        } else {
                            "release-active"
                        },
                    );
                    wait_for_marker(root.path(), "ready-owner").await;
                    let first = if idle {
                        first.await.unwrap();
                        None
                    } else {
                        Some(first)
                    };
                    let sibling = launch("sibling", "chat-b", "release-active");
                    wait_for_marker(root.path(), "ready-sibling").await;

                    runtime.release_session("wrong-chat", Some("owner"));
                    runtime.release_session("chat-a", None);
                    assert!(!root.path().join("retired-owner").exists());
                    runtime.release_session("chat-a", Some("owner"));
                    runtime.release_session("chat-a", Some("owner"));
                    wait_for_marker(root.path(), "retired-owner").await;
                    if let Some(first) = first {
                        first.await.unwrap();
                    }
                    assert!(!root.path().join("retired-sibling").exists());
                    assert!(!sibling.is_finished());
                    assert_eq!(runtime.running_sessions()[0].agent_session_id, "sibling");
                    runtime.shutdown().await.unwrap();
                    sibling.await.unwrap();
                })
                .await
                .unwrap();
            }
        })
        .await;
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
            runtime.shutdown().await.unwrap();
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
                runtime.run_turn(CliResumeRequest {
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
            runtime.shutdown().await.unwrap();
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
                runtime.run_turn(CliResumeRequest {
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
            runtime.shutdown().await.unwrap();
        })
        .await;
}

fn event_types(events: &[AgentRuntimeEvent]) -> Vec<&'static str> {
    events.iter().map(runtime_event_type).collect()
}

#[tokio::test]
async fn a_real_child_exiting_before_reading_a_large_prompt_reports_its_exit_code() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            tokio::fs::write(root.path().join("exit-before-reading"), "")
                .await
                .unwrap();
            let runtime = setup(root.path());
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut start = request(root.path(), "blocked", "synthetic-chat", events.clone());
            start.command = "x".repeat(4 * 1024 * 1024);
            let error = timeout(
                Duration::from_secs(10),
                runtime.run_turn(CliResumeRequest {
                    start,
                    agent_session_id: "synthetic".to_owned(),
                }),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(error.to_string().contains("code 3"), "{error}");
            assert!(events.borrow().iter().all(|event| match event {
                AgentRuntimeEvent::RunEnded {
                    outcome: ProviderRunOutcome::Failed { error: Some(error) },
                    ..
                } => {
                    error
                        .message
                        .as_deref()
                        .is_some_and(|message| message.contains("code 3"))
                }
                AgentRuntimeEvent::RunEnded { .. } => false,
                _ => true,
            }));
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn kills_and_rolls_back_a_process_whose_prompt_write_fails_synchronously() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                tokio::fs::write(root.path().join("close-prompt-input"), "")
                    .await
                    .unwrap();
                let runtime = setup(root.path());
                let mut start = request(root.path(), "blocked", "synthetic-chat", Rc::default());
                start.command = "x".repeat(4 * 1024 * 1024);
                let error = runtime
                    .run_turn(CliResumeRequest {
                        start,
                        agent_session_id: "synthetic".to_owned(),
                    })
                    .await
                    .unwrap_err();
                assert!(
                    error.to_string().starts_with("Factory spawn failed: "),
                    "{error}"
                );
                assert!(
                    has_node_error_code(ErrorInput::Error(error.source().unwrap()), "EPIPE"),
                    "{error}"
                );
                wait_for_marker(root.path(), "closed-prompt-terminated").await;
                while !runtime.running_sessions().is_empty() {
                    tokio::task::yield_now().await;
                }
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[derive(Default)]
struct Admission {
    signal: CancellationToken,
    marked: Cell<bool>,
    hold: Option<(Notify, Notify)>,
    reason: Option<&'static str>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    fn abort_reason(&self) -> Option<String> {
        self.reason.map(str::to_owned)
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.marked.set(true);
        if let Some((entered, release)) = &self.hold {
            entered.notify_one();
            release.notified().await;
        }
        Ok(())
    }
}

#[tokio::test]
async fn release_during_admission_prevents_a_late_spawn() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let runtime = setup(root.path());
                tokio::fs::remove_file(root.path().join("droid.ts"))
                    .await
                    .unwrap();
                let mut start = request(root.path(), "hold", "synthetic-chat", Rc::default());
                let admission = Rc::new(Admission {
                    hold: Some(Default::default()),
                    ..Default::default()
                });
                start.execution.admission = Some(admission.clone());
                let running = tokio::task::spawn_local({
                    let runtime = runtime.clone();
                    async move {
                        runtime
                            .run_turn(CliResumeRequest {
                                start,
                                agent_session_id: "synthetic".to_owned(),
                            })
                            .await
                    }
                });
                let (entered, release) = admission.hold.as_ref().unwrap();
                entered.notified().await;
                runtime.release_session("synthetic-chat", Some("synthetic"));
                release.notify_one();
                let error = running.await.unwrap().unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Factory spawn failed: Factory session was retired before launch"
                );
                assert!(runtime.running_sessions().is_empty());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn does_not_spawn_after_admission_closes_during_asynchronous_setup() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let runtime = setup(root.path());
                tokio::fs::write(root.path().join("hold-catalog"), "")
                    .await
                    .unwrap();
                let mut start = request(root.path(), "continue", "synthetic-chat", Rc::default());
                start.execution.model = HOSTED_MODEL.to_owned();
                let admission = Rc::new(Admission::default());
                start.execution.admission = Some(admission.clone());
                let resume = tokio::task::spawn_local({
                    let runtime = runtime.clone();
                    async move {
                        runtime
                            .run_turn(CliResumeRequest {
                                start,
                                agent_session_id: "synthetic".to_owned(),
                            })
                            .await
                    }
                });
                let entered = root.path().join("catalog-entered");
                while !tokio::fs::try_exists(&entered).await.unwrap() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                admission.signal.cancel();
                tokio::fs::write(root.path().join("catalog-release"), "")
                    .await
                    .unwrap();
                let error = resume.await.unwrap().unwrap_err();
                assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
                assert!(!admission.marked.get());
                assert!(!root.path().join("droid-invocation.json").exists());
                assert!(runtime.running_sessions().is_empty());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_failed_launch_reaches_its_producer_once_through_the_existing_settlement() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let cwd = root.path().to_str().unwrap();
            let missing = "garcon-factory-missing-4e8b1d";
            let mut host = conformance_host("factory", root.path()).unwrap();
            host.environment = Rc::new(Environment {
                binary: missing.to_owned(),
                home: cwd.to_owned(),
            });
            let integration = FactoryAgentIntegration.create(host);
            let failure =
                format!("Factory spawn failed: Executable not found in $PATH: \"{missing}\"");

            let start = ProducerProbe::bind(&integration, "failed-start")
                .await
                .unwrap();
            let error = integration
                .execution
                .start_with_admission(
                    start
                        .start_request(&integration, cwd, "fixture prompt")
                        .unwrap(),
                    None,
                    None,
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), failure);
            assert!(start.run_ends().is_empty());

            let resume = ProducerProbe::bind(&integration, "failed-resume")
                .await
                .unwrap();
            integration
                .execution
                .resume_with_admission(
                    resume
                        .resume_request(&integration, cwd, "synthetic", "fixture prompt")
                        .unwrap(),
                    None,
                    None,
                )
                .await
                .unwrap();
            resume.run_ended().await;
            tokio::task::yield_now().await;
            assert_eq!(resume.run_ends(), [Some(failure)]);
        })
        .await;
}

#[tokio::test]
async fn a_cli_that_cannot_be_started_is_reported_as_the_original_reports_it() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let missing = "garcon-factory-missing-4e8b1d";
        let host = conformance_host("factory", root.path()).unwrap();
        let config = Rc::new(create_factory_config(Rc::new(Environment {
            binary: missing.to_owned(),
            home: root.path().to_str().unwrap().to_owned(),
        })));
        let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(0));
        let models = Rc::new(FactoryModelCatalogService::new(config.clone(), clock.clone()));
        let runtime = factory_cli_runtime(config.clone(), host.logger, models.clone(), clock, Default::default());
        let options = json!({ "projectPath": root.path(), "thinkingMode": "none", "model": "synthetic/model" });
        let events = Rc::new(RefCell::new(Vec::new()));
        let reports = json!([
            { "label": "single query", "failure": run_single_query(" fixture prompt \n", &options, None, &config, &models).await.err().map(|error| error.to_string()) },
            { "label": "start", "failure": runtime.start_session(request(root.path(), "fixture prompt", "synthetic-chat", events.clone())).await.err().map(|error| error.to_string()) },
        ]);
        let running = runtime.running_sessions();
        runtime.shutdown().await.unwrap();

        let not_found = format!("Executable not found in $PATH: \"{missing}\"");
        assert_eq!(
            reports,
            json!([
                {"label": "single query", "failure": not_found},
                {"label": "start", "failure": format!("Factory spawn failed: {not_found}")}
            ])
        );
        assert!(events.borrow().is_empty());
        assert!(running.is_empty());
    }).await;
}

#[tokio::test]
async fn keeps_malformed_output_and_stderr_content_out_of_diagnostics() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let logger = Rc::new(RecordingLogger::default());
                let runtime = setup_with_logger(root.path(), logger.clone());
                runtime
                    .run_turn(CliResumeRequest {
                        start: request(root.path(), "diagnostics", "synthetic-chat", Rc::default()),
                        agent_session_id: "synthetic".to_owned(),
                    })
                    .await
                    .unwrap();
                logger
                    .wait_for(|message, _| message == "Factory emitted invalid JSON.")
                    .await;
                logger
                    .wait_for(|message, _| message == "Factory stderr output.")
                    .await;
                assert!(
                    !logger
                        .diagnostics()
                        .contains("synthetic-private-transcript-content")
                );
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_08_factory_unit_01_contains_a_closed_prior_publisher_without_disturbing_the_current_turn()
 {
    LocalSet::new().run_until(overlapping_turns(true)).await;
}

#[tokio::test]
async fn tlv5_l07_06_factory_unit_01_keeps_a_prior_process_bound_to_its_publisher_until_that_source_closes()
 {
    LocalSet::new().run_until(overlapping_turns(false)).await;
}

async fn overlapping_turns(close_publisher: bool) {
    timeout(Duration::from_secs(20), async {
        let root = tempfile::tempdir().unwrap();
        let logger = Rc::new(RecordingLogger::default());
        let runtime = setup_with_logger(root.path(), logger.clone());

        let closed = Rc::new(Cell::new(false));
        let first = Rc::new(RefCell::new(Vec::new()));
        let first_row = Rc::new(Notify::new());
        let mut start = request(root.path(), "first", "synthetic-chat", first.clone());
        let publish = start.execution.operation.publish.clone();
        start.execution.operation.run_id = "run-stale".to_owned();
        start.execution.operation.publish = Rc::new({
            let closed = closed.clone();
            let first_row = first_row.clone();
            move |event| {
                assert!(!closed.get(), "Transcript producer sink is closed");
                let is_row = matches!(event, AgentRuntimeEvent::Rows { .. });
                publish(event);
                if is_row {
                    first_row.notify_one();
                }
            }
        });
        let prior_publisher = Rc::downgrade(&start.execution.operation.publish);
        let id = "overlapping-session";
        runtime
            .run_turn(CliResumeRequest {
                start,
                agent_session_id: id.to_owned(),
            })
            .await
            .unwrap();
        assert_eq!(event_types(&first.borrow()), ["run-ended"]);
        assert!(prior_publisher.upgrade().is_some());
        closed.set(close_publisher);

        let second = Rc::new(RefCell::new(Vec::new()));
        let mut start = request(root.path(), "second", "synthetic-chat", second.clone());
        start.execution.operation.run_id = "run-current".to_owned();
        let resumed = tokio::task::spawn_local({
            let runtime = runtime.clone();
            async move {
                runtime
                    .run_turn(CliResumeRequest {
                        start,
                        agent_session_id: id.to_owned(),
                    })
                    .await
            }
        });
        let waiting = root.path().join("second-waiting");
        while !tokio::fs::try_exists(&waiting).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::fs::write(root.path().join("first-output"), "")
            .await
            .unwrap();
        if close_publisher {
            logger
                .wait_for(|message, _| message == "Factory publisher rejected an event.")
                .await;
        } else {
            first_row.notified().await;
        }
        while prior_publisher.upgrade().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(second.borrow().is_empty());
        assert!(!resumed.is_finished());

        tokio::fs::write(root.path().join("second-output"), "")
            .await
            .unwrap();
        resumed.await.unwrap().unwrap();
        {
            let first = first.borrow();
            let second = second.borrow();
            if close_publisher {
                assert_eq!(event_types(&first), ["run-ended"]);
                assert!(
                    logger.has(|message, details| {
                        message == "Factory publisher rejected an event."
                            && details["eventType"] == "rows"
                            && details["error"] == "Transcript producer sink is closed"
                            && details["sessionId"] == id
                    }),
                    "{}",
                    logger.diagnostics()
                );
            } else {
                assert_eq!(event_types(&first), ["run-ended", "rows"]);
                assert!(matches!(&first[1], AgentRuntimeEvent::Rows { rows }
                    if matches!(&rows[0].message, ChatMessage::Assistant(message)
                        if message.content == "rejected stale output")));
            }
            assert_eq!(event_types(&second), ["rows", "run-ended"]);
            assert!(matches!(&second[0], AgentRuntimeEvent::Rows { rows }
                if matches!(&rows[0].message, ChatMessage::Assistant(message)
                    if message.content == "accepted current output")));
        }
        runtime.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn publishes_output_before_the_process_exit_failure_on_its_own_operation() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = setup(root.path());
            let events = Rc::new(RefCell::new(Vec::new()));
            let prompt = "factory resume then exit";
            timeout(
                Duration::from_secs(10),
                runtime.run_turn(CliResumeRequest {
                    start: request(root.path(), prompt, "synthetic-chat", events.clone()),
                    agent_session_id: "synthetic".to_owned(),
                }),
            )
            .await
            .unwrap()
            .unwrap();
            {
                let events = events.borrow();
                assert!(matches!(events.as_slice(), [
                    AgentRuntimeEvent::Rows { rows },
                    AgentRuntimeEvent::RunEnded {
                        run_id,
                        outcome: ProviderRunOutcome::Failed { error: Some(error) },
                        ..
                    },
                ] if matches!(rows.as_slice(), [row] if matches!(&row.message,
                    ChatMessage::Assistant(message) if message.content == "Reply: factory resume then exit"))
                    && run_id == prompt && error.code == "PROVIDER_FAILURE"
                    && error.message.as_deref() == Some("Factory process exited before completion (code 7)")));
            }
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
fn live_processes_naming(markers: &[&str]) -> usize {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let command = std::fs::read(path.join("cmdline")).ok()?;
            let stat = std::fs::read_to_string(path.join("stat")).ok()?;
            let exited = stat
                .rsplit_once(") ")
                .is_some_and(|(_, fields)| fields.starts_with('Z'));
            let command = String::from_utf8_lossy(&command);
            (!exited && markers.iter().all(|marker| command.contains(marker))).then_some(())
        })
        .count()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_panicking_event_route_kills_the_child_fails_the_start_and_admits_the_next() {
    use garcon_agents_common::lifecycle::process_exit_fence::PreviousProcessNotExited;
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let marker = root.path().to_str().unwrap().to_owned();
                let logger = Rc::new(RecordingLogger::default());
                let runtime = setup_with_logger(
                    root.path(),
                    Rc::new(PanicsOnError {
                        message: "Factory stdout reader failed.",
                        recorded: logger.clone(),
                    }),
                );
                let fault = test_fault::arm_once("factory_cli.route_event");
                let error = runtime
                    .start_session(request(
                        root.path(),
                        "hold",
                        "synthetic-chat",
                        Rc::default(),
                    ))
                    .await
                    .err()
                    .expect("the start must fail");
                drop(fault);
                assert_eq!(
                    error.to_string(),
                    "factory_cli.read_stdout panicked: test fault at factory_cli.route_event"
                );
                assert!(runtime.running_sessions().is_empty());
                while live_processes_naming(&[&marker]) > 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                assert!(logger.has(|message, _| message == "Factory stdout reader failed."));

                let started = loop {
                    match runtime
                        .start_session(request(
                            root.path(),
                            "hold",
                            "synthetic-chat",
                            Rc::default(),
                        ))
                        .await
                    {
                        Ok(started) => break started,
                        Err(error)
                            if error
                                .source()
                                .is_some_and(|cause| cause.is::<PreviousProcessNotExited>()) =>
                        {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        Err(error) => panic!("the next start failed: {error}"),
                    }
                };
                assert!(runtime.abort(&started.agent_session_id).await.unwrap());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
struct PanicsOnError {
    message: &'static str,
    recorded: Rc<RecordingLogger>,
}

#[cfg(target_os = "linux")]
impl garcon_interface::host::AgentLogger for PanicsOnError {
    fn debug(
        &self,
        message: &str,
        fields: Option<&indexmap::IndexMap<String, garcon_js::json::Opaque>>,
    ) {
        self.recorded.debug(message, fields);
    }

    fn info(
        &self,
        message: &str,
        fields: Option<&indexmap::IndexMap<String, garcon_js::json::Opaque>>,
    ) {
        self.recorded.info(message, fields);
    }

    fn warn(
        &self,
        message: &str,
        fields: Option<&indexmap::IndexMap<String, garcon_js::json::Opaque>>,
    ) {
        self.recorded.warn(message, fields);
    }

    fn error(
        &self,
        message: &str,
        fields: Option<&indexmap::IndexMap<String, garcon_js::json::Opaque>>,
    ) {
        self.recorded.error(message, fields);
        assert_ne!(message, self.message, "planted logger panic");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_reader_dropped_before_its_first_poll_still_kills_the_child_and_ends_the_turn() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().to_str().unwrap().to_owned();
    let runtime = setup(root.path());
    let established = LocalSet::new();
    let id = established
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let initial = request(root.path(), "hold", "synthetic-chat", Rc::default());
                let id = runtime
                    .start_session(initial)
                    .await
                    .unwrap()
                    .agent_session_id;
                assert!(runtime.abort(&id).await.unwrap());
                runtime
                    .run_turn(CliResumeRequest {
                        start: request(root.path(), "continued", "synthetic-chat", Rc::default()),
                        agent_session_id: id.clone(),
                    })
                    .await
                    .unwrap();
                while live_processes_naming(&[&marker]) > 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                id
            })
            .await
            .unwrap()
        })
        .await;
    drop(established);

    let events = Rc::new(RefCell::new(Vec::new()));
    let launching = LocalSet::new();
    launching
        .run_until(async {
            let resume = runtime.run_turn(CliResumeRequest {
                start: request(root.path(), "hold", "synthetic-chat", events.clone()),
                agent_session_id: id.clone(),
            });
            let mut resume = std::pin::pin!(resume);
            timeout(Duration::from_secs(10), async {
                loop {
                    assert!(
                        futures::poll!(&mut resume).is_pending(),
                        "the resume settled before spawning its process"
                    );
                    if live_processes_naming(&[&marker]) > 0 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        })
        .await;
    drop(launching);

    assert!(matches!(
        events.borrow().last(),
        Some(AgentRuntimeEvent::RunEnded {
            outcome: ProviderRunOutcome::Failed { error: Some(error) },
            ..
        }) if error.message.as_deref() == Some("Factory stdout reader stopped")
    ));
    assert!(runtime.running_sessions().is_empty());
    timeout(Duration::from_secs(5), async {
        while live_processes_naming(&[&marker]) > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the dropped reader left its child running");
}

#[cfg(target_os = "linux")]
fn process_running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, fields)| !fields.starts_with('Z'))
    })
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_kill_guard_alone_ends_a_turn_child_when_its_reader_panics() {
    use garcon_agent_factory::factory_cli::FactoryRuntimeOptions;
    use garcon_agents_common::lifecycle::process_exit_fence::TerminationTimings;
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(20), async {
                let root = tempfile::tempdir().unwrap();
                let binary = root.path().join("droid");
                let script = r#"#!/bin/sh
if [ "$1" = exec ] && [ "$2" = --help ]; then
  printf '%s\n' 'Available Models:' '  claude-opus-4-6              Claude Opus 4.6 (default)'
  exit 0
fi
trap '' TERM
echo $$ > turn-pid
cat > /dev/null
while [ ! -f go ]; do sleep 0.01; done
printf '%s\n' '{"type":"system","subtype":"init","session_id":"synthetic"}'
exec sleep 60
"#;
                garcon_cases::fixtures::write_executable(&binary, script.as_bytes(), 0o700)
                    .unwrap();
                let config = Rc::new(create_factory_config(Rc::new(Environment {
                    binary: binary.to_str().unwrap().to_owned(),
                    home: root.path().to_str().unwrap().to_owned(),
                })));
                let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(946_684_800_000));
                let models = Rc::new(FactoryModelCatalogService::new(
                    config.clone(),
                    clock.clone(),
                ));
                let runtime = factory_cli_runtime(
                    config,
                    Rc::new(RecordingLogger::default()),
                    models,
                    clock,
                    FactoryRuntimeOptions {
                        termination_timings: TerminationTimings {
                            term_ms: 60_000,
                            kill_ms: 60_000,
                        },
                        ..Default::default()
                    },
                );
                let fault = test_fault::arm_once("factory_cli.route_event");
                let start = runtime.start_session(request(
                    root.path(),
                    "hold",
                    "synthetic-chat",
                    Rc::default(),
                ));
                let (started, pid) = tokio::join!(start, async {
                    let path = root.path().join("turn-pid");
                    let pid = loop {
                        if let Ok(text) = tokio::fs::read_to_string(&path).await
                            && let Ok(pid) = text.trim().parse::<i32>()
                        {
                            break pid;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    };
                    assert!(process_running(pid));
                    tokio::fs::write(root.path().join("go"), "").await.unwrap();
                    pid
                });
                drop(fault);
                assert_eq!(
                    started.err().map(|error| error.to_string()),
                    Some(
                        "factory_cli.read_stdout panicked: test fault at factory_cli.route_event"
                            .to_owned()
                    )
                );
                timeout(Duration::from_secs(2), async {
                    while process_running(pid) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("only the kill guard could have ended the child");
            })
            .await
            .unwrap();
        })
        .await;
}
