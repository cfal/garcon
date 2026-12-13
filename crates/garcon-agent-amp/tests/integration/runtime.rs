#![cfg(unix)]

use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use futures::FutureExt;
use garcon_agent_amp::{
    AmpAgentIntegration,
    amp_auth::get_amp_auth_status,
    amp_cli::{AmpCliRuntime, AmpProtocol, create_thread, export_thread, run_single_query},
    config::{AmpConfig, create_amp_config},
    history_loader::load_amp_chat_messages,
};
use garcon_agents_common::{
    cli_turn::request::{CliExecutionRequest, CliResumeRequest, CliStartRequest},
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, RuntimeSteerRequest,
        runtime_event_type,
    },
    lifecycle::process_exit_fence::{DEFAULT_TIMINGS, TerminationTimings},
    test_support::assert_cli_probe_skipped,
};
use garcon_base::errors::{ErrorInput, NamedError, error_metadata, has_node_error_code};
use garcon_contract::provider_proxy::ProviderProxyPolicy;
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::ChatMessage,
};
use garcon_interface::{
    execution::AgentExecutionAdmission,
    host::AgentEnvironmentReader,
    integration::AgentIntegrationClass,
    producer::AgentFinalResponse,
    resources::ExecutorResult,
    services::{AgentSteerRejectionReason, AgentSteerResult},
};
use garcon_js::{Clock, ManualClock};
use garcon_test_doubles::{ProducerProbe, RecordingLogger, conformance_host};
use serde_json::{Value, json};
use tokio::{fs, sync::Notify, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

const ID: &str = "T-00000000-0000-4000-8000-000000000001";
const SIBLING_ID: &str = "T-00000000-0000-4000-8000-000000000002";
const MISSING: &str = "garcon-amp-missing-91d3c6";

mod process_exit;

struct Fixture(String);

impl AgentEnvironmentReader for Fixture {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "AMP_BINARY").then(|| self.0.clone()))
    }
}

fn install_fixture(root: &Path) -> Fixture {
    let binary = root.join("amp.ts");
    garcon_cases::fixtures::write_executable(&binary, include_bytes!("../fixtures/amp.ts"), 0o700)
        .unwrap();
    Fixture(binary.to_str().unwrap().to_owned())
}

fn config(root: &Path) -> Rc<AmpConfig> {
    Rc::new(create_amp_config(Rc::new(install_fixture(root))))
}

fn request(
    root: &Path,
    command: &str,
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
    terminal: Rc<Notify>,
) -> CliStartRequest {
    CliStartRequest {
        command: command.to_owned(),
        attachments: Vec::new(),
        on_session_activated: None,
        execution: CliExecutionRequest {
            chat_id: "synthetic-chat".to_owned(),
            project_path: root.to_str().unwrap().to_owned(),
            model: "low".to_owned(),
            permission_mode: PermissionMode::BypassPermissions,
            thinking_mode: ThinkingMode::None,
            admission: None,
            operation: AgentRuntimeOperation {
                run_id: command.to_owned(),
                publish: Rc::new(move |event| {
                    let ended = matches!(event, AgentRuntimeEvent::RunEnded { .. });
                    events.borrow_mut().push(event);
                    if ended {
                        terminal.notify_one();
                    }
                }),
            },
        },
    }
}

#[derive(Default)]
struct LaunchProxy(std::cell::Cell<usize>);

#[async_trait::async_trait(?Send)]
impl garcon_interface::host::AgentProxyReader for LaunchProxy {
    async fn resolve(
        &self,
        _: tokio_util::sync::CancellationToken,
    ) -> ExecutorResult<ProviderProxyPolicy> {
        self.0.set(self.0.get() + 1);
        Ok(ProviderProxyPolicy::Custom {
            http_proxy: None,
            https_proxy: Some("http://proxy.example:3128".into()),
            no_proxy: String::new(),
        })
    }
}
fn proxied_amp(root: &Path, proxy: Rc<LaunchProxy>) -> Rc<AmpConfig> {
    if !root.join("amp.ts").exists() {
        install_fixture(root);
    }
    Rc::new(
        scripted_amp(
            root,
            r#"#!/bin/sh
[ "$HTTPS_PROXY" = http://proxy.example:3128 ] && [ "$https_proxy" = "$HTTPS_PROXY" ] || exit 81
[ "${HTTP_PROXY+x}${http_proxy+x}${ALL_PROXY+x}${all_proxy+x}" = "" ] || exit 82
[ "${NO_PROXY-unset}:${no_proxy-unset}" = : ] || exit 83
exec "${0%/*}/amp.ts" "$@"
"#,
        )
        .with_proxy(proxy),
    )
}
#[tokio::test]
async fn starts_steer_preparation_before_the_caller_can_continue() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(20), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let terminal = Rc::new(Notify::new());
                let events = Rc::new(RefCell::new(Vec::new()));
                runtime
                    .start_session(request(root.path(), "hold", events, terminal.clone()))
                    .await
                    .unwrap();
                let prepared = Rc::new(Cell::new(false));
                let release = Rc::new(Notify::new());
                let steer = runtime.steer(RuntimeSteerRequest {
                    question_reply: None,
                    chat_id: "synthetic-chat".to_owned(),
                    project_path: root.path().to_str().unwrap().to_owned(),
                    agent_session_id: ID.to_owned(),
                    native_session: None,
                    target: Some(runtime.capture_steer_target(ID).unwrap()),
                    input: "continue".to_owned(),
                    client_message_id: "held-steer".to_owned(),
                    prepare_delivery: Rc::new({
                        let prepared = prepared.clone();
                        let release = release.clone();
                        move || {
                            let prepared = prepared.clone();
                            let release = release.clone();
                            async move {
                                prepared.set(true);
                                release.notified().await;
                                Ok(())
                            }
                            .boxed_local()
                        }
                    }),
                });
                tokio::pin!(steer);
                assert!(futures::poll!(&mut steer).is_pending());
                assert!(
                    prepared.get(),
                    "preparation must start on the caller's poll"
                );

                release.notify_one();
                assert_eq!(steer.await.unwrap(), AgentSteerResult::Accepted);
                terminal.notified().await;
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn publishes_amp_web_inputs_suppresses_local_echoes_and_acknowledges_steering() {
    LocalSet::new().run_until(async {
        timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("amp", root.path()).unwrap();
            let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(946_684_800_000));
            let runtime = AmpCliRuntime::new(AmpProtocol::new(config(root.path())), host.logger, clock, DEFAULT_TIMINGS);
            let events = Rc::new(RefCell::new(Vec::new()));
            let terminal = Rc::new(Notify::new());
            let started = runtime.start_session(request(root.path(), "hold", events.clone(), terminal.clone())).await.unwrap();
            assert_eq!(started.agent_session_id, ID);
            assert_eq!(started.native_path.as_deref(), Some(format!("!amp:{ID}").as_str()));
            assert!(events.borrow().iter().any(|event| matches!(event, AgentRuntimeEvent::Steerable)));
            let target = runtime.capture_steer_target(ID).unwrap();
            let steer = |target| RuntimeSteerRequest {
                question_reply: None, chat_id: "synthetic-chat".to_owned(), project_path: root.path().to_str().unwrap().to_owned(),
                agent_session_id: ID.to_owned(), native_session: None, target: Some(target), input: "continue".to_owned(),
                client_message_id: "synthetic-steer".to_owned(), prepare_delivery: Rc::new(|| async { Ok(()) }.boxed_local()),
            };
            assert_eq!(runtime.steer(steer(target.clone())).await.unwrap(), AgentSteerResult::Accepted);
            terminal.notified().await;
            assert!(matches!(runtime.steer(steer(target)).await.unwrap(), AgentSteerResult::Rejected { reason: AgentSteerRejectionReason::NoActiveTurn, .. }));
            {
                let events = events.borrow();
                let user_rows: Vec<_> = events.iter().filter_map(|event| match event { AgentRuntimeEvent::Rows { rows } => Some(rows.as_slice()), _ => None })
                    .flatten().filter_map(|row| match &row.message { ChatMessage::User(user) => Some(user.content.as_str()), _ => None }).collect();
                assert_eq!(user_rows, ["web input"]);
                assert!(events.iter().any(|event| matches!(event, AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Finished { final_response: Some(AgentFinalResponse::Text { text }) }, .. } if text == "Reply: continue")));
            }

            let prior_events = events.borrow().len();
            let failure_events = Rc::new(RefCell::new(Vec::new()));
            let failed = Rc::new(Notify::new());
            runtime.run_turn(CliResumeRequest { start: request(root.path(), "fail", failure_events.clone(), failed.clone()), agent_session_id: ID.to_owned() }).await.unwrap();
            failed.notified().await;
            assert_eq!(events.borrow().len(), prior_events);
            {
                let failure_events = failure_events.borrow();
                let output = failure_events.iter().filter(|event| !matches!(event, AgentRuntimeEvent::Steerable)).collect::<Vec<_>>();
                assert!(matches!(output.as_slice(), [AgentRuntimeEvent::RunEnded {
                    run_id, outcome: ProviderRunOutcome::Failed { error: Some(error) }, ..
                }] if run_id == "fail" && error.message.as_deref() == Some("Amp process exited before result (code 7)")));
            }
            runtime.shutdown().await.unwrap();
        }).await.unwrap();
    }).await;
}

#[tokio::test]
async fn passes_only_the_current_mode_to_one_shot_amp_execution() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let host = conformance_host("amp", root.path()).unwrap();
    let result = run_single_query(
        "hello",
        &json!({
            "cwd": root.path(), "model": "high", "thinkingMode":"xhigh",
        }),
        None,
        &config,
        host.logger.as_ref(),
    )
    .await
    .unwrap();
    assert_eq!(result, "hello\nsecond");
    let args: Vec<String> = garcon_js::json::from_slice(
        &fs::read(root.path().join("single-query-args"))
            .await
            .unwrap(),
    )
    .unwrap();
    let index = args.iter().position(|arg| arg == "--mode").unwrap();
    assert_eq!(args[index + 1], "high");
    assert!(!args.iter().any(|arg| arg == "--effort"));
}

#[tokio::test]
async fn collects_output_before_input_and_preserves_process_failure_with_exit() {
    let root = tempfile::tempdir().unwrap();
    let binary = root.path().join("synthetic-amp");
    let config = create_amp_config(Rc::new(Fixture(binary.to_str().unwrap().to_owned())));
    let logger = RecordingLogger::default();
    let prompt = "x".repeat(512 * 1024);
    for code in [0, 1] {
        let script = format!(
            "#!/bin/sh\nexec 0<&-\ndd if=/dev/zero bs=65536 count=8 2>/dev/null\nprintf 'Synthetic authentication failure\\n' >&2\nexit {code}\n"
        );
        garcon_cases::fixtures::write_executable(&binary, script.as_bytes(), 0o700).unwrap();
        let error = run_single_query(
            &prompt,
            &json!({"cwd": root.path(), "timeoutMs": 5000}),
            None,
            &config,
            &logger,
        )
        .await
        .unwrap_err();
        if code == 0 {
            assert!(
                has_node_error_code(ErrorInput::Error(error.as_ref()), "EPIPE"),
                "{error}"
            );
        } else {
            assert_eq!(
                error.to_string(),
                "Amp command failed with code 1: Synthetic authentication failure"
            );
        }
    }
}

#[tokio::test]
async fn reports_the_run_steerable_once_its_amp_process_is_registered() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("amp", root.path()).unwrap();
            let runtime = Rc::new(AmpCliRuntime::new(
                AmpProtocol::new(config(root.path())),
                host.logger,
                Rc::new(ManualClock::new(0)),
                DEFAULT_TIMINGS,
            ));
            let events = Rc::new(RefCell::new(Vec::new()));
            let terminal = Rc::new(Notify::new());
            let mut start = request(root.path(), "hold", events.clone(), terminal);
            let publish = start.execution.operation.publish.clone();
            let runtime_ref = Rc::downgrade(&runtime);
            start.execution.operation.publish = Rc::new(move |event| {
                if matches!(event, AgentRuntimeEvent::Steerable) {
                    assert!(
                        runtime_ref
                            .upgrade()
                            .unwrap()
                            .capture_steer_target(ID)
                            .is_some()
                    );
                }
                publish(event);
            });
            let session = timeout(Duration::from_secs(5), runtime.start_session(start))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(session.agent_session_id, ID);
            assert_eq!(
                events
                    .borrow()
                    .iter()
                    .filter(|event| matches!(event, AgentRuntimeEvent::Steerable))
                    .count(),
                1
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn names_a_thread_export_that_is_not_json_without_echoing_it() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let error = export_thread("invalid", root.path().to_str().unwrap(), None, &config)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Amp thread export is not valid JSON");
}

fn scripted_amp(root: &Path, script: &str) -> AmpConfig {
    let binary = root.join("scripted-amp");
    garcon_cases::fixtures::write_executable(&binary, script.as_bytes(), 0o700).unwrap();
    create_amp_config(Rc::new(Fixture(binary.to_str().unwrap().to_owned())))
}

#[tokio::test]
async fn exports_a_thread_larger_than_a_pipe_buffer_without_truncation() {
    let root = tempfile::tempdir().unwrap();
    let config = scripted_amp(
        root.path(),
        "#!/bin/sh\n\
         head -c 1048576 /dev/zero | tr '\\0' e >&2\n\
         printf '{\"created\":0,\"messages\":[],\"padding\":\"'\n\
         head -c 8388608 /dev/zero | tr '\\0' a\n\
         printf '\"}'\n",
    );
    let export = timeout(
        Duration::from_secs(20),
        export_thread(ID, root.path().to_str().unwrap(), None, &config),
    )
    .await
    .expect("the export finished while the child filled both pipes")
    .unwrap();
    assert_eq!(
        export["padding"].as_str().map(str::len),
        Some(8 * 1024 * 1024)
    );
    assert_eq!(export["messages"], json!([]));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelling_an_export_mid_output_kills_the_child_and_returns_an_abort_error() {
    let root = tempfile::tempdir().unwrap();
    let config = scripted_amp(
        root.path(),
        "#!/bin/sh\n\
         echo $$ > export-pid\n\
         printf '{\"padding\":\"'\n\
         head -c 4194304 /dev/zero | tr '\\0' a\n\
         touch export-written\n\
         exec sleep 60\n",
    );
    let signal = CancellationToken::new();
    let cwd = root.path().to_str().unwrap();
    let written = root.path().join("export-written");
    let cancel = async {
        while !fs::try_exists(&written).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        signal.cancel();
    };
    let (result, ()) = timeout(Duration::from_secs(10), async {
        tokio::join!(export_thread(ID, cwd, Some(&signal), &config), cancel)
    })
    .await
    .expect("the export observed cancellation while the child held stdout");
    let error = result.unwrap_err();
    assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
    let pid: i32 = fs::read_to_string(root.path().join("export-pid"))
        .await
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    timeout(Duration::from_secs(2), async {
        while process_running(pid) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the cancelled export left its child running");
}

#[tokio::test]
async fn resolves_startsession_on_thread_init_before_the_turn_finishes() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(5), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let proxy = Rc::new(LaunchProxy::default());
                let runtime = Rc::new(AmpCliRuntime::new(
                    AmpProtocol::new(proxied_amp(root.path(), proxy.clone())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                ));
                let events = Rc::new(RefCell::new(Vec::new()));
                let terminal = Rc::new(Notify::new());
                let mut start = request(root.path(), "hold", events.clone(), terminal.clone());
                let runtime_ref = Rc::downgrade(&runtime);
                let publish = start.execution.operation.publish.clone();
                start.execution.operation.publish = Rc::new(move |event| {
                    if matches!(event, AgentRuntimeEvent::RunEnded { .. }) {
                        assert!(runtime_ref.upgrade().unwrap().running_sessions().is_empty());
                    }
                    publish(event);
                });
                let session = runtime.start_session(start).await.unwrap();
                assert_eq!(proxy.0.get(), 1);
                assert_eq!(session.agent_session_id, ID);
                assert_eq!(
                    session.native_path.as_deref(),
                    Some(format!("!amp:{ID}").as_str())
                );
                assert_eq!(runtime.running_sessions().len(), 1);
                assert!(
                    !events
                        .borrow()
                        .iter()
                        .any(|event| matches!(event, AgentRuntimeEvent::RunEnded { .. }))
                );
                let steer = RuntimeSteerRequest {
                    question_reply: None,
                    chat_id: "synthetic-chat".into(),
                    project_path: root.path().to_str().unwrap().into(),
                    agent_session_id: ID.into(),
                    native_session: None,
                    target: runtime.capture_steer_target(ID),
                    input: "continue".into(),
                    client_message_id: "steer".into(),
                    prepare_delivery: Rc::new(|| async { Ok(()) }.boxed_local()),
                };
                assert_eq!(
                    runtime.steer(steer).await.unwrap(),
                    AgentSteerResult::Accepted
                );
                terminal.notified().await;
                assert!(runtime.running_sessions().is_empty());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn replays_the_export_and_preserves_one_shot_exit_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let host = conformance_host("amp", root.path()).unwrap();
    let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(0));
    let runtime = AmpCliRuntime::new(
        AmpProtocol::new(config.clone()),
        host.logger.clone(),
        clock.clone(),
        DEFAULT_TIMINGS,
    );
    let cwd = root.path().to_str().unwrap();
    let export = runtime
        .protocol()
        .export_thread(ID, cwd, None)
        .await
        .unwrap();
    let history = load_amp_chat_messages(&export, clock.as_ref())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_string(&history).unwrap(),
        r#"[{"timestamp":"2000-01-01T00:00:00.000Z","content":"fixture","type":"user-message"},{"timestamp":"2000-01-01T00:00:00.000Z","content":"Reply to fixture","type":"assistant-message"}]"#
    );
    assert_eq!(history.len(), 2);
    assert_eq!(
        runtime
            .protocol()
            .export_thread("invalid", cwd, None)
            .await
            .unwrap_err()
            .to_string(),
        "Amp thread export is not valid JSON"
    );

    let config = proxied_amp(root.path(), Rc::new(LaunchProxy::default()));
    let options = json!({ "cwd": cwd, "timeoutMs": 5000, "model": "low" });
    assert_eq!(
        run_single_query("synthetic", &options, None, &config, host.logger.as_ref())
            .await
            .unwrap(),
        "synthetic\nsecond"
    );
    assert_eq!(
        run_single_query("fail", &options, None, &config, host.logger.as_ref())
            .await
            .unwrap_err()
            .to_string(),
        "Amp command failed with code 9: Synthetic diagnostic"
    );
}

#[tokio::test]
async fn cancelling_an_in_flight_export_returns_an_abort_error() {
    let root = tempfile::tempdir().unwrap();
    let host = conformance_host("amp", root.path()).unwrap();
    let runtime = AmpCliRuntime::new(
        AmpProtocol::new(config(root.path())),
        host.logger,
        Rc::new(ManualClock::new(0)),
        DEFAULT_TIMINGS,
    );
    let signal = CancellationToken::new();
    let cwd = root.path().to_str().unwrap();
    let started = root.path().join("export-started");
    let cancel = async {
        while !fs::try_exists(&started).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        signal.cancel();
    };
    let (result, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(
            runtime
                .protocol()
                .export_thread("cancel-export", cwd, Some(&signal)),
            cancel
        )
    })
    .await
    .expect("the child started and the export observed cancellation");
    let error = result.unwrap_err();
    let error = error.downcast_ref::<NamedError>().unwrap();
    assert_eq!(error.name, "AbortError");
    assert_eq!(error.message, "The operation was aborted.");
    assert_eq!(error.code, None);
}

struct Vanishing {
    thread_cli: String,
    missing: String,
    reads: Cell<u32>,
}

impl AgentEnvironmentReader for Vanishing {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "AMP_BINARY").then(|| {
            if self.reads.replace(self.reads.get() + 1) == 0 {
                self.thread_cli.clone()
            } else {
                self.missing.clone()
            }
        }))
    }
}

fn launch_failure(label: &str, result: ExecutorResult<impl std::fmt::Debug>) -> Value {
    json!({ "label": label, "failure": result.err().map(|error| error.to_string()) })
}

#[tokio::test]
async fn a_failed_launch_reaches_its_producer_once_through_the_existing_settlement() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let cwd = root.path().to_str().unwrap();
            let mut host = conformance_host("amp", root.path()).unwrap();
            host.environment = Rc::new(Vanishing {
                thread_cli: config(root.path()).binary().unwrap(),
                missing: MISSING.to_owned(),
                reads: Cell::new(0),
            });
            let integration = AmpAgentIntegration.create(host);
            let failure = format!("Amp spawn failed: Executable not found in $PATH: \"{MISSING}\"");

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
                        .resume_request(&integration, cwd, ID, "fixture prompt")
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
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let thread_cli = config(root.path()).binary().unwrap();
            let host = conformance_host("amp", root.path()).unwrap();
            let cwd = root.path().to_str().unwrap();
            let new_runtime = |config: Rc<AmpConfig>| {
                AmpCliRuntime::new(
                    AmpProtocol::new(config),
                    host.logger.clone(),
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                )
            };
            let terminal = Rc::new(Notify::new());
            let missing = Rc::new(create_amp_config(Rc::new(Fixture(MISSING.to_owned()))));
            let auth =
                assert_cli_probe_skipped(OsStr::new(MISSING), 1, get_amp_auth_status(&missing))
                    .await;
            let runtime = new_runtime(missing.clone());
            let start_events = Rc::new(RefCell::new(Vec::new()));
            let mut reports = vec![
                launch_failure(
                    "single query",
                    run_single_query(
                        " fixture prompt \n",
                        &json!({ "projectPath": cwd }),
                        None,
                        &missing,
                        host.logger.as_ref(),
                    )
                    .await,
                ),
                launch_failure("export", export_thread(ID, cwd, None, &missing).await),
                launch_failure("create thread", create_thread(cwd, &missing).await),
                launch_failure(
                    "start",
                    runtime
                        .start_session(request(
                            root.path(),
                            "fixture prompt",
                            start_events.clone(),
                            terminal.clone(),
                        ))
                        .await
                        .map(|_| ()),
                ),
            ];
            runtime.shutdown().await.unwrap();

            let vanishing = Rc::new(create_amp_config(Rc::new(Vanishing {
                thread_cli,
                missing: MISSING.to_owned(),
                reads: Cell::new(0),
            })));
            let runtime = new_runtime(vanishing);
            let launch_events = Rc::new(RefCell::new(Vec::new()));
            reports.push(launch_failure(
                "turn launch",
                runtime
                    .start_session(request(
                        root.path(),
                        "fixture prompt",
                        launch_events.clone(),
                        terminal,
                    ))
                    .await
                    .map(|_| ()),
            ));
            let running = runtime.running_sessions();
            runtime.shutdown().await.unwrap();

            let not_found = format!("Executable not found in $PATH: \"{MISSING}\"");
            let expected = ["single query", "export", "create thread", "start"]
                .map(|label| json!({"label": label, "failure": not_found}))
                .into_iter()
                .chain([json!({"label": "turn launch", "failure": format!("Amp spawn failed: {not_found}")})])
                .collect::<Vec<_>>();
            assert_eq!(reports, expected);
            assert_eq!(
                json!(auth),
                json!({"authenticated": false, "canReauth": false, "label": "Amp", "source": "none"})
            );
            assert!(launch_events.borrow().is_empty());
            assert!(start_events.borrow().is_empty());
            assert!(running.is_empty());
        })
        .await;
}

#[tokio::test]
async fn keeps_malformed_output_and_stderr_content_out_of_diagnostics() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let logger = Rc::new(RecordingLogger::default());
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    logger.clone(),
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let events = Rc::new(RefCell::new(Vec::new()));
                let terminal = Rc::new(Notify::new());
                runtime
                    .start_session(request(
                        root.path(),
                        "diagnostics",
                        events.clone(),
                        terminal.clone(),
                    ))
                    .await
                    .unwrap();
                terminal.notified().await;
                for expected in [
                    "Amp emitted invalid JSON.",
                    "Amp stderr output.",
                    "Amp process exited.",
                ] {
                    logger
                        .wait_for(|message, fields| {
                            message == expected && fields["sessionId"] == ID
                        })
                        .await;
                }
                assert!(
                    !logger
                        .diagnostics()
                        .contains("synthetic-private-transcript-content")
                );
                assert!(matches!(
                    events.borrow().last(),
                    Some(AgentRuntimeEvent::RunEnded {
                        outcome: ProviderRunOutcome::Finished { .. },
                        ..
                    })
                ));
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn releases_session_sources_without_killing_a_sibling() {
    LocalSet::new()
        .run_until(async {
            for idle in [false, true] {
                timeout(Duration::from_secs(10), async {
                    let root = tempfile::tempdir().unwrap();
                    let logger = Rc::new(RecordingLogger::default());
                    let runtime = AmpCliRuntime::new(
                        AmpProtocol::new(config(root.path())),
                        logger.clone(),
                        Rc::new(ManualClock::new(0)),
                        DEFAULT_TIMINGS,
                    );
                    let terminal = Rc::new(Notify::new());
                    let first_command = if idle { "hold-after-result" } else { "hold" };
                    runtime
                        .start_session(request(
                            root.path(),
                            first_command,
                            Rc::default(),
                            terminal.clone(),
                        ))
                        .await
                        .unwrap();
                    if idle {
                        terminal.notified().await;
                    }
                    assert_eq!(runtime.capture_steer_target(ID).is_none(), idle);

                    let admitted = Rc::new(Notify::new());
                    let mut sibling =
                        request(root.path(), "hold", Rc::default(), Rc::new(Notify::new()));
                    sibling.execution.chat_id = "sibling-chat".to_owned();
                    sibling.execution.operation.publish = Rc::new({
                        let admitted = admitted.clone();
                        move |event| {
                            if matches!(event, AgentRuntimeEvent::Steerable) {
                                admitted.notify_one();
                            }
                        }
                    });
                    let sibling_turn = tokio::task::spawn_local({
                        let runtime = runtime.clone();
                        async move {
                            runtime
                                .run_turn(CliResumeRequest {
                                    start: sibling,
                                    agent_session_id: SIBLING_ID.to_owned(),
                                })
                                .await
                                .unwrap();
                        }
                    });
                    admitted.notified().await;

                    let exited = |id| {
                        move |message: &str, fields: &Value| {
                            message == "Amp process exited." && fields["sessionId"] == id
                        }
                    };
                    runtime.release_session("wrong-chat", Some(ID));
                    runtime.release_session("synthetic-chat", None);
                    assert!(!logger.has(exited(ID)));
                    assert_eq!(runtime.capture_steer_target(ID).is_none(), idle);
                    runtime.release_session("synthetic-chat", Some(ID));
                    runtime.release_session("synthetic-chat", Some(ID));
                    logger.wait_for(exited(ID)).await;
                    assert!(runtime.capture_steer_target(ID).is_none());
                    assert!(runtime.capture_steer_target(SIBLING_ID).is_some());
                    assert!(!logger.has(exited(SIBLING_ID)));

                    runtime.shutdown().await.unwrap();
                    sibling_turn.await.unwrap();
                })
                .await
                .unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_a_native_thread_collision_without_disturbing_the_original_chat() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let owner = Rc::new(RefCell::new(Vec::new()));
                let terminal = Rc::new(Notify::new());
                runtime
                    .start_session(request(
                        root.path(),
                        "hold",
                        owner.clone(),
                        terminal.clone(),
                    ))
                    .await
                    .unwrap();
                let colliding = Rc::new(RefCell::new(Vec::new()));
                let mut collision = request(
                    root.path(),
                    "second",
                    colliding.clone(),
                    Rc::new(Notify::new()),
                );
                collision.execution.chat_id = "other-chat".to_owned();
                let error = runtime
                    .start_session(collision)
                    .await
                    .err()
                    .expect("collision must fail");
                assert!(error.to_string().contains("already bound to another chat"));
                let target = runtime.capture_steer_target(ID).unwrap();
                assert_eq!(
                    runtime
                        .steer(RuntimeSteerRequest {
                            question_reply: None,
                            chat_id: "synthetic-chat".to_owned(),
                            project_path: root.path().to_str().unwrap().to_owned(),
                            agent_session_id: ID.to_owned(),
                            native_session: None,
                            target: Some(target),
                            input: "second".to_owned(),
                            client_message_id: "synthetic-steer".to_owned(),
                            prepare_delivery: Rc::new(|| async { Ok(()) }.boxed_local()),
                        })
                        .await
                        .unwrap(),
                    AgentSteerResult::Accepted
                );
                terminal.notified().await;
                assert_amp_reply(&owner.borrow());
                assert!(colliding.borrow().is_empty());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn marks_aborted_sessions_safely_and_allows_a_later_resume_on_the_same_thread() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let start = request(root.path(), "hold", Rc::default(), Rc::new(Notify::new()));
                let started = runtime.start_session(start).await.unwrap();
                assert!(runtime.abort(&started.agent_session_id).await.unwrap());
                assert!(runtime.running_sessions().is_empty());
                let resumed = Rc::new(RefCell::new(Vec::new()));
                runtime
                    .run_turn(CliResumeRequest {
                        start: request(
                            root.path(),
                            "second",
                            resumed.clone(),
                            Rc::new(Notify::new()),
                        ),
                        agent_session_id: started.agent_session_id,
                    })
                    .await
                    .unwrap();
                assert_amp_reply(&resumed.borrow());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_termination_that_panics_fails_every_abort_and_a_later_turn_on_the_session_runs() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let start = request(
                    root.path(),
                    "hold-exit",
                    Rc::default(),
                    Rc::new(Notify::new()),
                );
                let started = runtime.start_session(start).await.unwrap();
                wait_for_marker(root.path(), "first-ready").await;
                let id = started.agent_session_id;
                let fault = test_fault::arm_once("amp_cli.termination");
                let mut first = std::pin::pin!(runtime.abort(&id));
                assert!(futures::poll!(&mut first).is_pending());
                let mut second = std::pin::pin!(runtime.abort(&id));
                assert!(futures::poll!(&mut second).is_pending());
                fs::write(root.path().join("allow-exit"), "").await.unwrap();
                let (first, second) = tokio::join!(first, second);
                drop(fault);
                for result in [first, second] {
                    assert_eq!(
                        result.unwrap_err().to_string(),
                        "amp_cli.termination panicked: test fault at amp_cli.termination"
                    );
                }
                assert!(runtime.running_sessions().is_empty());
                let resumed = Rc::new(RefCell::new(Vec::new()));
                runtime
                    .run_turn(CliResumeRequest {
                        start: request(
                            root.path(),
                            "second",
                            resumed.clone(),
                            Rc::new(Notify::new()),
                        ),
                        agent_session_id: id.clone(),
                    })
                    .await
                    .unwrap();
                assert_amp_reply(&resumed.borrow());
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

fn assert_amp_reply(events: &[AgentRuntimeEvent]) {
    let mut events = events
        .iter()
        .filter(|event| !matches!(event, AgentRuntimeEvent::Steerable));
    let Some(AgentRuntimeEvent::Rows { rows }) = events.next() else {
        panic!("the turn published no rows");
    };
    assert!(matches!(rows.as_slice(), [row] if matches!(&row.message,
        ChatMessage::Assistant(message) if message.content == "accepted current output")));
    assert!(matches!(
        events.next(),
        Some(AgentRuntimeEvent::RunEnded {
            outcome: ProviderRunOutcome::Finished { .. },
            ..
        })
    ));
    assert!(events.next().is_none());
}

#[derive(Default)]
struct Admission {
    signal: CancellationToken,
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
        if let Some((entered, release)) = &self.hold {
            entered.notify_one();
            release.notified().await;
        }
        Ok(())
    }
}

async fn wait_for_marker(root: &Path, name: &str) {
    let path = root.join(name);
    while !fs::try_exists(&path).await.unwrap() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn admission_cancellation_rejects_a_real_blocked_pipe_write_after_child_exit() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let logger = Rc::new(RecordingLogger::default());
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    logger.clone(),
                    Rc::new(ManualClock::new(0)),
                    TerminationTimings {
                        term_ms: 3_000,
                        kill_ms: 1_000,
                    },
                );
                fs::write(root.path().join("block-input"), "")
                    .await
                    .unwrap();
                let events = Rc::new(RefCell::new(Vec::new()));
                let mut start = request(
                    root.path(),
                    "blocked",
                    events.clone(),
                    Rc::new(Notify::new()),
                );
                let signal = CancellationToken::new();
                start.execution.admission = Some(Rc::new(Admission {
                    signal: signal.clone(),
                    hold: None,
                    reason: None,
                }));
                start.command = "x".repeat(4 * 1024 * 1024);
                let starting = tokio::task::spawn_local({
                    let runtime = runtime.clone();
                    async move { runtime.start_session(start).await }
                });
                wait_for_marker(root.path(), "input-blocked").await;
                assert!(!starting.is_finished());
                signal.cancel();
                wait_for_marker(root.path(), "input-terminated").await;
                assert!(!starting.is_finished(), "the blocked pipe is still open");

                fs::write(root.path().join("exit-blocked-input"), "")
                    .await
                    .unwrap();
                let error = starting
                    .await
                    .unwrap()
                    .err()
                    .expect("launch write must fail");
                assert!(
                    has_node_error_code(ErrorInput::Error(error.as_ref()), "EPIPE"),
                    "{error}"
                );
                logger
                    .wait_for(|message, fields| {
                        message == "Amp process exited." && fields["sessionId"] == ID
                    })
                    .await;
                assert!(runtime.running_sessions().is_empty());
                assert!(!events.borrow().iter().any(|event| matches!(
                    event,
                    AgentRuntimeEvent::Steerable | AgentRuntimeEvent::RunEnded { .. }
                )));
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[derive(Clone, Copy, Debug)]
enum StopPath {
    Signal,
    Abort,
    Release,
    Shutdown,
}

#[tokio::test]
async fn a_real_child_exiting_before_reading_a_large_prompt_reports_its_exit_code() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            fs::write(root.path().join("exit-before-reading"), "")
                .await
                .unwrap();
            let host = conformance_host("amp", root.path()).unwrap();
            let runtime = AmpCliRuntime::new(
                AmpProtocol::new(config(root.path())),
                host.logger,
                Rc::new(ManualClock::new(0)),
                DEFAULT_TIMINGS,
            );
            let events = Rc::new(RefCell::new(Vec::new()));
            let mut start = request(
                root.path(),
                "blocked",
                events.clone(),
                Rc::new(Notify::new()),
            );
            start.command = "x".repeat(4 * 1024 * 1024);
            let error = timeout(
                Duration::from_secs(10),
                runtime.run_turn(CliResumeRequest {
                    start,
                    agent_session_id: ID.to_owned(),
                }),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(error.to_string().contains("code 3"), "{error}");
            assert!(
                !events
                    .borrow()
                    .iter()
                    .any(|event| matches!(event, AgentRuntimeEvent::RunEnded { .. }))
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_pending_write_remains_reachable_by() {
    LocalSet::new()
        .run_until(async {
            for resume in [false, true] {
                for action in [
                    StopPath::Signal,
                    StopPath::Abort,
                    StopPath::Release,
                    StopPath::Shutdown,
                ] {
                    timeout(Duration::from_secs(10), stop_pending_write(resume, action))
                        .await
                        .unwrap_or_else(|_| {
                            panic!("blocked write: resume={resume}, action={action:?}")
                        });
                }
            }
        })
        .await;
}

async fn stop_pending_write(resume: bool, action: StopPath) {
    let root = tempfile::tempdir().unwrap();
    let logger = Rc::new(RecordingLogger::default());
    let runtime = AmpCliRuntime::new(
        AmpProtocol::new(config(root.path())),
        logger.clone(),
        Rc::new(ManualClock::new(0)),
        TerminationTimings {
            term_ms: 3_000,
            kill_ms: 1_000,
        },
    );
    for marker in ["block-input", "drain-blocked-input"] {
        fs::write(root.path().join(marker), "").await.unwrap();
    }
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut start = request(
        root.path(),
        "blocked",
        events.clone(),
        Rc::new(Notify::new()),
    );
    let signal = CancellationToken::new();
    start.execution.admission = Some(Rc::new(Admission {
        signal: signal.clone(),
        hold: None,
        reason: None,
    }));
    start.command = "x".repeat(4 * 1024 * 1024);
    let launch = tokio::task::spawn_local({
        let runtime = runtime.clone();
        async move {
            if resume {
                runtime
                    .run_turn(CliResumeRequest {
                        start,
                        agent_session_id: ID.to_owned(),
                    })
                    .await
            } else {
                runtime.start_session(start).await.map(drop)
            }
        }
    });
    wait_for_marker(root.path(), "input-blocked").await;
    assert!(!launch.is_finished(), "the child did not read its prompt");
    let mut stopping = None;
    let mut shutdown = None;
    match action {
        StopPath::Signal => signal.cancel(),
        StopPath::Abort => {
            let runtime = runtime.clone();
            stopping = Some(tokio::task::spawn_local(
                async move { runtime.abort(ID).await },
            ));
        }
        StopPath::Release => runtime.release_session("synthetic-chat", Some(ID)),
        StopPath::Shutdown => shutdown = Some(runtime.shutdown()),
    }
    wait_for_marker(root.path(), "input-terminated").await;
    fs::write(root.path().join("exit-blocked-input"), "")
        .await
        .unwrap();
    let error = launch.await.unwrap().unwrap_err();
    match action {
        StopPath::Signal => assert_eq!(error_metadata(error.as_ref()).name, "AbortError"),
        _ => assert_eq!(
            error.to_string(),
            "Amp spawn failed: Amp session was retired before launch"
        ),
    }
    if let Some(stopping) = stopping {
        assert!(stopping.await.unwrap().unwrap());
    }
    if let Some(shutdown) = shutdown {
        shutdown.await.unwrap();
    }
    while !runtime.running_sessions().is_empty() {
        tokio::task::yield_now().await;
    }
    assert!(
        !events
            .borrow()
            .iter()
            .any(|event| matches!(event, AgentRuntimeEvent::Steerable))
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn release_during_admission_prevents_a_late_spawn() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                fs::remove_file(root.path().join("amp.ts")).await.unwrap();
                let mut start = request(root.path(), "hold", Rc::default(), Rc::new(Notify::new()));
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
                                agent_session_id: ID.to_owned(),
                            })
                            .await
                    }
                });
                let (entered, release) = admission.hold.as_ref().unwrap();
                entered.notified().await;
                runtime.release_session("synthetic-chat", Some(ID));
                release.notify_one();
                let error = running.await.unwrap().unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Amp spawn failed: Amp session was retired before launch"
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
async fn shutdown_during_admission_refuses_the_launch_as_a_shut_down_runtime() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let events = Rc::new(RefCell::new(Vec::new()));
                let mut start =
                    request(root.path(), "hold", events.clone(), Rc::new(Notify::new()));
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
                                agent_session_id: ID.to_owned(),
                            })
                            .await
                    }
                });
                let (entered, release) = admission.hold.as_ref().unwrap();
                entered.notified().await;
                let shutdown = runtime.shutdown();
                release.notify_one();
                let error = running.await.unwrap().unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Amp spawn failed: Amp runtime has shut down"
                );
                assert!(events.borrow().is_empty());
                shutdown.await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_fence_raised_during_admission_refuses_the_launch() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(20), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    TerminationTimings {
                        term_ms: 10_000,
                        kill_ms: 1_000,
                    },
                );
                runtime
                    .run_turn(CliResumeRequest {
                        start: request(
                            root.path(),
                            "linger-then-flood",
                            Rc::default(),
                            Rc::new(Notify::new()),
                        ),
                        agent_session_id: ID.to_owned(),
                    })
                    .await
                    .unwrap();
                let events = Rc::new(RefCell::new(Vec::new()));
                let mut next = request(root.path(), "hold", events.clone(), Rc::new(Notify::new()));
                let admission = Rc::new(Admission {
                    hold: Some(Default::default()),
                    ..Default::default()
                });
                next.execution.admission = Some(admission.clone());
                let running = tokio::task::spawn_local({
                    let runtime = runtime.clone();
                    async move {
                        runtime
                            .run_turn(CliResumeRequest {
                                start: next,
                                agent_session_id: ID.to_owned(),
                            })
                            .await
                    }
                });
                let (entered, release) = admission.hold.as_ref().unwrap();
                entered.notified().await;
                fs::write(root.path().join("flood"), "").await.unwrap();
                while runtime.exits().assert_clear(ID).is_ok() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                release.notify_one();
                let error = running.await.unwrap().unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Amp spawn failed: A previous process for this session has not exited"
                );
                assert!(events.borrow().is_empty());
                fs::write(root.path().join("allow-exit"), "").await.unwrap();
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_start_whose_caller_leaves_during_admission_still_launches_before_shutdown() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let mut start = request(root.path(), "release-idle", Rc::default(), Rc::new(Notify::new()));
                let admission = Rc::new(Admission {
                    hold: Some(Default::default()),
                    ..Default::default()
                });
                start.execution.admission = Some(admission.clone());
                let (entered, release) = admission.hold.as_ref().unwrap();
                tokio::select! {
                    _ = runtime.start_session(start) => panic!("the start finished while its admission was held"),
                    () = entered.notified() => {}
                }
                release.notify_one();
                wait_for_marker(root.path(), &format!("ready-{ID}")).await;
                runtime.shutdown().await.unwrap();
                assert!(root.path().join(format!("retired-{ID}")).exists());
            })
            .await
            .unwrap();
        })
        .await;
}

async fn fail_on_prompt_write(root: &Path, runtime: &AmpCliRuntime) {
    fs::write(root.join("close-prompt-input"), "")
        .await
        .unwrap();
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut start = request(
        root,
        "failed-prompt",
        events.clone(),
        Rc::new(Notify::new()),
    );
    start.command = "x".repeat(4 * 1024 * 1024);
    let error = runtime
        .start_session(start)
        .await
        .err()
        .expect("closed stdin must fail");
    assert!(
        error.to_string().starts_with("Amp spawn failed: "),
        "{error}"
    );
    assert!(
        has_node_error_code(ErrorInput::Error(error.source().unwrap()), "EPIPE"),
        "{error}"
    );
    wait_for_marker(root, "closed-prompt-terminated").await;
    assert!(events.borrow().is_empty());
    assert!(runtime.running_sessions().is_empty());
    fs::remove_file(root.join("close-prompt-input"))
        .await
        .unwrap();
}

#[tokio::test]
async fn kills_and_rolls_back_a_process_whose_prompt_write_fails_synchronously() {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let host = conformance_host("amp", root.path()).unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    host.logger,
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                fail_on_prompt_write(root.path(), &runtime).await;
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_07_amp_unit_01_retires_an_established_source_only_after_a_fresh_session_starts_successfully()
 {
    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let logger = Rc::new(RecordingLogger::default());
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    logger.clone(),
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let events = Rc::new(RefCell::new(Vec::new()));
                let terminal = Rc::new(Notify::new());
                let showed_row = Rc::new(Notify::new());
                let mut established =
                    request(root.path(), "established", events.clone(), terminal.clone());
                let publish = established.execution.operation.publish.clone();
                established.execution.operation.publish = Rc::new({
                    let showed_row = showed_row.clone();
                    move |event| {
                        let row = matches!(event, AgentRuntimeEvent::Rows { .. });
                        publish(event);
                        if row {
                            showed_row.notify_one();
                        }
                    }
                });
                runtime.start_session(established).await.unwrap();
                terminal.notified().await;
                fs::write(root.path().join("thread-id"), SIBLING_ID)
                    .await
                    .unwrap();
                fail_on_prompt_write(root.path(), &runtime).await;
                let first_exited = |message: &str, fields: &Value| {
                    message == "Amp process exited." && fields["sessionId"] == ID
                };
                assert!(!logger.has(first_exited));
                fs::write(root.path().join("first-output"), "")
                    .await
                    .unwrap();
                showed_row.notified().await;
                assert!(
                    matches!(events.borrow().last(), Some(AgentRuntimeEvent::Rows { rows })
                if matches!(&rows[0].message, ChatMessage::Assistant(message)
                    if message.content == "rejected stale output"))
                );
                let before = events.borrow().len();

                let replacement = runtime
                    .start_session(request(
                        root.path(),
                        "hold",
                        Rc::default(),
                        Rc::new(Notify::new()),
                    ))
                    .await
                    .unwrap();
                assert_eq!(replacement.agent_session_id, SIBLING_ID);
                logger.wait_for(first_exited).await;
                assert_eq!(events.borrow().len(), before);
                runtime.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_08_amp_unit_01_contains_a_closed_prior_publisher_without_disturbing_the_current_turn()
 {
    LocalSet::new().run_until(overlapping_turns(true)).await;
}

#[tokio::test]
async fn tlv5_l07_06_amp_unit_01_routes_trailing_output_from_a_prior_process_through_its_original_operation()
 {
    LocalSet::new().run_until(overlapping_turns(false)).await;
}

async fn overlapping_turns(close_publisher: bool) {
    timeout(Duration::from_secs(20), async {
        let root = tempfile::tempdir().unwrap();
        let logger = Rc::new(RecordingLogger::default());
        let runtime = AmpCliRuntime::new(
            AmpProtocol::new(config(root.path())),
            logger.clone(),
            Rc::new(ManualClock::new(0)),
            DEFAULT_TIMINGS,
        );
        let closed = Rc::new(Cell::new(false));
        let first = Rc::new(RefCell::new(Vec::new()));
        let first_terminal = Rc::new(Notify::new());
        let mut start = request(root.path(), "first", first.clone(), first_terminal.clone());
        let publish = start.execution.operation.publish.clone();
        start.execution.operation.run_id = "run-stale".to_owned();
        start.execution.operation.publish = Rc::new({
            let closed = closed.clone();
            move |event| {
                assert!(!closed.get(), "Transcript producer sink is closed");
                publish(event);
            }
        });
        let prior_publisher = Rc::downgrade(&start.execution.operation.publish);
        runtime.start_session(start).await.unwrap();
        first_terminal.notified().await;
        assert!(prior_publisher.upgrade().is_some());
        closed.set(close_publisher);

        let second = Rc::new(RefCell::new(Vec::new()));
        let admitted = Rc::new(Notify::new());
        let mut start = request(
            root.path(),
            "gated-second",
            second.clone(),
            Rc::new(Notify::new()),
        );
        start.execution.operation.run_id = "run-current".to_owned();
        let publish = start.execution.operation.publish.clone();
        start.execution.operation.publish = Rc::new({
            let admitted = admitted.clone();
            move |event| {
                if matches!(event, AgentRuntimeEvent::Steerable) {
                    admitted.notify_one();
                } else {
                    publish(event);
                }
            }
        });
        let resumed = tokio::task::spawn_local({
            let runtime = runtime.clone();
            async move {
                runtime
                    .run_turn(CliResumeRequest {
                        start,
                        agent_session_id: ID.to_owned(),
                    })
                    .await
            }
        });
        admitted.notified().await;
        fs::write(root.path().join("first-output"), "")
            .await
            .unwrap();
        logger
            .wait_for(|message, _| message == "Amp process exited.")
            .await;
        while prior_publisher.upgrade().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(second.borrow().is_empty());
        assert!(!resumed.is_finished());
        {
            let first = first.borrow();
            let events = first
                .iter()
                .filter(|event| !matches!(event, AgentRuntimeEvent::Steerable))
                .collect::<Vec<_>>();
            let types = events
                .iter()
                .map(|event| runtime_event_type(event))
                .collect::<Vec<_>>();
            if close_publisher {
                assert_eq!(types, ["run-ended"]);
                assert!(logger.has(|message, details| {
                    message == "Amp publisher rejected an event."
                        && details["eventType"] == "rows"
                        && details["error"] == "Transcript producer sink is closed"
                }));
            } else {
                assert_eq!(types, ["run-ended", "rows"]);
                assert!(matches!(events[1], AgentRuntimeEvent::Rows { rows }
                    if matches!(&rows[0].message, ChatMessage::Assistant(message)
                        if message.content == "rejected stale output")));
            }
        }
        fs::write(root.path().join("second-output"), "")
            .await
            .unwrap();
        resumed.await.unwrap().unwrap();
        assert_amp_reply(&second.borrow());
        runtime.shutdown().await.unwrap();
    })
    .await
    .unwrap();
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
async fn a_panicking_stdout_handler_kills_the_child_fails_the_turn_and_admits_a_resume() {
    use garcon_agents_common::lifecycle::process_exit_fence::PreviousProcessNotExited;
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(10), async {
                let root = tempfile::tempdir().unwrap();
                let marker = root.path().to_str().unwrap().to_owned();
                let logger = Rc::new(RecordingLogger::default());
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(config(root.path())),
                    Rc::new(PanicsOnError {
                        message: "Amp stdout reader failed.",
                        recorded: logger.clone(),
                    }),
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                );
                let events = Rc::new(RefCell::new(Vec::new()));
                let terminal = Rc::new(Notify::new());
                let fault = test_fault::arm_once("amp_cli.route_message");
                let started = runtime
                    .start_session(request(
                        root.path(),
                        "hold",
                        events.clone(),
                        terminal.clone(),
                    ))
                    .await
                    .unwrap();
                terminal.notified().await;
                drop(fault);
                assert!(matches!(
                    events.borrow().last(),
                    Some(AgentRuntimeEvent::RunEnded {
                        outcome: ProviderRunOutcome::Failed { error: Some(error) },
                        ..
                    }) if error.message.as_deref()
                        == Some("amp_cli.read_stdout panicked: test fault at amp_cli.route_message")
                ));
                while live_processes_naming(&[&marker]) > 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                assert!(runtime.running_sessions().is_empty());

                let resumed = loop {
                    let resumed = Rc::new(RefCell::new(Vec::new()));
                    match runtime
                        .run_turn(CliResumeRequest {
                            start: request(
                                root.path(),
                                "second",
                                resumed.clone(),
                                Rc::new(Notify::new()),
                            ),
                            agent_session_id: started.agent_session_id.clone(),
                        })
                        .await
                    {
                        Ok(()) => break resumed,
                        Err(error) if error.is::<PreviousProcessNotExited>() => {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        Err(error) => panic!("the resume failed: {error}"),
                    }
                };
                assert_amp_reply(&resumed.borrow());
                assert!(logger.has(|message, _| message == "Amp stdout reader failed."));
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
    let turn_process = [marker.as_str(), "--stream-json-input"];
    let runtime = AmpCliRuntime::new(
        AmpProtocol::new(config(root.path())),
        Rc::new(RecordingLogger::default()),
        Rc::new(ManualClock::new(0)),
        DEFAULT_TIMINGS,
    );
    let events = Rc::new(RefCell::new(Vec::new()));
    let launching = LocalSet::new();
    launching
        .run_until(async {
            let start = runtime.start_session(request(
                root.path(),
                "hold",
                events.clone(),
                Rc::new(Notify::new()),
            ));
            let mut start = std::pin::pin!(start);
            timeout(Duration::from_secs(10), async {
                while futures::poll!(&mut start).is_pending()
                    && live_processes_naming(&turn_process) == 0
                {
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
        }) if error.message.as_deref() == Some("Amp stdout reader stopped")
    ));
    assert!(runtime.running_sessions().is_empty());
    timeout(Duration::from_secs(5), async {
        while live_processes_naming(&turn_process) > 0 {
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
async fn assert_ends_promptly(pid: i32) {
    timeout(Duration::from_secs(2), async {
        while process_running(pid) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("only the kill guard could have ended the child");
}

#[cfg(target_os = "linux")]
async fn wait_for_pid(root: &Path, name: &str) -> i32 {
    wait_for_marker(root, name).await;
    loop {
        if let Ok(pid) = fs::read_to_string(root.join(name))
            .await
            .unwrap()
            .trim()
            .parse()
        {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[cfg(target_os = "linux")]
fn guard_only_amp(root: &Path) -> Rc<AmpConfig> {
    let binary = root.join("amp");
    let script = format!(
        r#"#!/bin/sh
trap '' TERM
if [ "$1" = threads ] && [ "$2" = new ]; then
  if [ -f hold-creation ]; then
    echo $$ > creation-pid
    while :; do sleep 1; done
  fi
  echo "Created {ID}"
  exit 0
fi
echo $$ > turn-pid
while [ ! -f go ]; do sleep 0.01; done
printf '%s\n' '{{"type":"system","subtype":"init","thread_id":"{ID}"}}'
exec sleep 60
"#
    );
    garcon_cases::fixtures::write_executable(&binary, script.as_bytes(), 0o700).unwrap();
    Rc::new(create_amp_config(Rc::new(Fixture(
        binary.to_str().unwrap().to_owned(),
    ))))
}

#[cfg(target_os = "linux")]
const PATIENT_FENCE: TerminationTimings = TerminationTimings {
    term_ms: 60_000,
    kill_ms: 60_000,
};

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_kill_guard_alone_ends_a_turn_child_when_its_reader_panics() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(20), async {
                let root = tempfile::tempdir().unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(guard_only_amp(root.path())),
                    Rc::new(RecordingLogger::default()),
                    Rc::new(ManualClock::new(0)),
                    PATIENT_FENCE,
                );
                let events = Rc::new(RefCell::new(Vec::new()));
                let terminal = Rc::new(Notify::new());
                let fault = test_fault::arm_once("amp_cli.route_message");
                runtime
                    .start_session(request(
                        root.path(),
                        "hold",
                        events.clone(),
                        terminal.clone(),
                    ))
                    .await
                    .unwrap();
                let pid = wait_for_pid(root.path(), "turn-pid").await;
                assert!(process_running(pid));

                fs::write(root.path().join("go"), "").await.unwrap();
                terminal.notified().await;
                drop(fault);
                assert_ends_promptly(pid).await;
            })
            .await
            .unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_kill_guard_alone_ends_a_thread_creation_child_when_its_scope_panics() {
    use garcon_base::panic_containment::{contain_future, test_fault};

    LocalSet::new()
        .run_until(async {
            timeout(Duration::from_secs(20), async {
                let root = tempfile::tempdir().unwrap();
                fs::write(root.path().join("hold-creation"), "")
                    .await
                    .unwrap();
                let runtime = AmpCliRuntime::new(
                    AmpProtocol::new(guard_only_amp(root.path())),
                    Rc::new(RecordingLogger::default()),
                    Rc::new(ManualClock::new(0)),
                    PATIENT_FENCE,
                );
                let marker = [root.path().to_str().unwrap(), "threads", "new"];
                let fault = test_fault::arm_once("amp_cli.thread_creation");
                let unwound = contain_future(
                    "amp_test.start",
                    runtime.start_session(request(
                        root.path(),
                        "hold",
                        Rc::default(),
                        Rc::new(Notify::new()),
                    )),
                )
                .await;
                drop(fault);
                assert!(unwound.is_err());
                timeout(Duration::from_secs(2), async {
                    while live_processes_naming(&marker) > 0 {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("only the kill guard could have ended the creation child");
            })
            .await
            .unwrap();
        })
        .await;
}
