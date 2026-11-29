#![cfg(unix)]

use std::{
    cell::{Cell, RefCell},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Stdio,
    rc::Rc,
    time::Duration,
};

use futures::FutureExt;
use garcon_agent_amp::{
    amp_cli::{AmpCliRuntime, create_thread, export_thread, run_single_query},
    config::{AmpConfig, create_amp_config},
    history_loader::load_amp_chat_messages,
    runtime_types::{AmpExecutionRequest, AmpResumeRequest, AmpStartRequest},
};
use garcon_agents_common::{
    direct::conformance_host::conformance_host,
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeOperation, ProviderRunOutcome, RuntimeSteerRequest,
    },
    lifecycle::process_exit_fence::DEFAULT_TIMINGS,
};
use garcon_base::errors::NamedError;
use garcon_contract::{chat_modes::PermissionMode, chat_types::ChatMessage};
use garcon_interface::{
    host::AgentEnvironmentReader,
    producer::AgentFinalResponse,
    resources::ExecutorResult,
    services::{AgentSteerRejectionReason, AgentSteerResult},
};
use garcon_js::{Clock, ManualClock};
use serde_json::{Value, json};
use tokio::{fs, io::AsyncWriteExt, process::Command, sync::Notify, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

const ID: &str = "T-00000000-0000-4000-8000-000000000001";
// The name is nowhere on the PATH of a test machine.
const MISSING: &str = "garcon-amp-missing-91d3c6";

struct Fixture(String);

impl AgentEnvironmentReader for Fixture {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "AMP_BINARY").then(|| self.0.clone()))
    }
}

async fn config(root: &Path) -> Rc<AmpConfig> {
    let binary = root.join("amp.ts");
    fs::write(&binary, include_str!("fixtures/amp.ts"))
        .await
        .unwrap();
    fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))
        .await
        .unwrap();
    Rc::new(create_amp_config(Rc::new(Fixture(
        binary.to_str().unwrap().to_owned(),
    ))))
}

fn request(
    root: &Path,
    command: &str,
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
    terminal: Rc<Notify>,
) -> AmpStartRequest {
    AmpStartRequest {
        command: command.to_owned(),
        on_session_activated: None,
        execution: AmpExecutionRequest {
            chat_id: "synthetic-chat".to_owned(),
            project_path: root.to_str().unwrap().to_owned(),
            model: "low".to_owned(),
            permission_mode: PermissionMode::BypassPermissions,
            attachments: Vec::new(),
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

#[tokio::test]
async fn publishes_web_input_suppresses_local_echoes_and_acknowledges_steering() {
    LocalSet::new().run_until(async {
        timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let host = conformance_host("amp", root.path()).unwrap();
            let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(946_684_800_000));
            let runtime = AmpCliRuntime::new(config(root.path()).await, host.logger, clock, DEFAULT_TIMINGS);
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

            runtime.run_turn(AmpResumeRequest { start: request(root.path(), "fail", events.clone(), terminal.clone()), agent_session_id: ID.to_owned() }).await.unwrap();
            terminal.notified().await;
            assert!(events.borrow().iter().any(|event| matches!(event, AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Failed { error: Some(error) }, .. } if error.message.as_deref() == Some("Amp process exited before result (code 7)"))));
            runtime.shutdown();
        }).await.unwrap();
    }).await;
}

#[tokio::test]
async fn replays_the_export_and_preserves_one_shot_exit_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path()).await;
    let host = conformance_host("amp", root.path()).unwrap();
    let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(0));
    let runtime = AmpCliRuntime::new(
        config.clone(),
        host.logger.clone(),
        clock.clone(),
        DEFAULT_TIMINGS,
    );
    let cwd = root.path().to_str().unwrap();
    let export = runtime.export_thread(ID, cwd, None).await.unwrap();
    let mut original = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/history.ts"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = original.stdin.take().unwrap();
    input
        .write_all(&serde_json::to_vec(&export).unwrap())
        .await
        .unwrap();
    drop(input);
    let original = original.wait_with_output().await.unwrap();
    assert!(
        original.status.success(),
        "{}",
        String::from_utf8_lossy(&original.stderr)
    );
    let history = load_amp_chat_messages(&export, clock.as_ref())
        .await
        .unwrap();
    assert_eq!(serde_json::to_vec(&history).unwrap(), original.stdout);
    assert_eq!(history.len(), 2);
    assert_eq!(
        runtime
            .export_thread("invalid", cwd, None)
            .await
            .unwrap_err()
            .to_string(),
        "Amp thread export is not valid JSON"
    );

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
        config(root.path()).await,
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
            runtime.export_thread("cancel-export", cwd, Some(&signal)),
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

// Answers the thread-creating CLI once and the missing binary afterwards.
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

fn failed_turns(events: &[AgentRuntimeEvent]) -> Vec<Value> {
    events
        .iter()
        .map(|event| match event {
            AgentRuntimeEvent::RunEnded {
                outcome: ProviderRunOutcome::Failed { error: Some(error) },
                ..
            } => json!({ "type": "run-ended", "message": error.message.clone() }),
            _ => json!({ "type": "other" }),
        })
        .collect()
}

#[tokio::test]
async fn a_cli_that_cannot_be_started_is_reported_as_the_original_reports_it() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let thread_cli = config(root.path()).await.binary().unwrap();
            let original = Command::new("bun")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/oracles/missing-binary.ts"
                ))
                .arg(MISSING)
                .arg(root.path())
                .arg(&thread_cli)
                .output()
                .await
                .unwrap();
            assert!(
                original.status.success(),
                "{}",
                String::from_utf8_lossy(&original.stderr)
            );
            let original: Value = garcon_js::json::from_slice(&original.stdout).unwrap();

            let host = conformance_host("amp", root.path()).unwrap();
            let cwd = root.path().to_str().unwrap();
            let new_runtime = |config: Rc<AmpConfig>| {
                AmpCliRuntime::new(
                    config,
                    host.logger.clone(),
                    Rc::new(ManualClock::new(0)),
                    DEFAULT_TIMINGS,
                )
            };
            let terminal = Rc::new(Notify::new());
            let missing = Rc::new(create_amp_config(Rc::new(Fixture(MISSING.to_owned()))));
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
            runtime.shutdown();

            // The thread is created by a CLI that exists; the turn is launched by the missing one.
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
            runtime.shutdown();

            assert_eq!(
                json!({
                    "reports": reports,
                    "startEvents": failed_turns(&start_events.borrow()),
                    "launchEvents": failed_turns(&launch_events.borrow()),
                }),
                original
            );
            let not_found = format!("Executable not found in $PATH: \"{MISSING}\"");
            for index in [0, 3, 4] {
                assert_eq!(original["reports"][index]["failure"], not_found, "{index}");
            }
            assert_eq!(
                original["launchEvents"][0]["message"],
                format!("Amp spawn failed: {not_found}")
            );
            assert!(original["startEvents"].as_array().unwrap().is_empty());
            assert!(running.is_empty());
        })
        .await;
}
