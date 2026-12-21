use std::path::Path;

use garcon_agents_common::execution::runtime_events::{AgentRuntimeOperation, PrepareDelivery};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::execution::AgentExecutionAdmission;
use garcon_test_doubles::conformance_host;
use tokio::{io::AsyncWriteExt, process::Command, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    config::create_pi_config,
    lazy_runtime::PiRuntime,
    rpc_client::{PiRpcClient, PiRpcClientOptions},
};

fn runtime(root: &Path) -> PiRpcRuntime {
    let host = conformance_host("pi", root).unwrap();
    let config = Rc::new(create_pi_config(host.environment));
    let models = Rc::new(PiModelCatalogService::new(config.clone()));
    PiRpcRuntime::new(config, host.logger, models)
}

async fn steerable_session(runtime: &PiRpcRuntime) -> Session {
    let mut command = Command::new("cat");
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let mut child = ProcessGroupChild::spawn(command).await.unwrap();
    let stdin = child.take_stdin().unwrap();
    let stdout = child.take_stdout().unwrap();
    let process = PiProcess::supervise(child);
    let client = PiRpcClient::new(
        Some(Box::new(stdin)),
        Some(Box::new(stdout)),
        process.exit_receiver(),
        process.killed_flag(),
        PiRpcClientOptions {
            on_event: Rc::new(|_| {}),
            on_malformed: Rc::new(|_| {}),
            on_stdout_overflow: Rc::new(|_| {}),
        },
    );
    let id = "pi-steer-session";
    let turn = Rc::new(RefCell::new(PiActiveTurn {
        operation: AgentRuntimeOperation {
            run_id: "steer".into(),
            publish: Rc::new(|_| {}),
        },
        bound: true,
        stop_requested: false,
        pending_steer_confirmations: Vec::new(),
        settlement: Settlement::Running,
        completion: Completion::Pending,
        failure_message: None,
        final_response: None,
        steering_queue: Vec::new(),
        follow_up_queue: Vec::new(),
        settle: None,
    }));
    let session = Rc::new(RefCell::new(PiRpcSession {
        generation: 0,
        state: SessionState::Active,
        id: id.to_owned(),
        chat_id: "chat-1".to_owned(),
        native_path: None,
        model: "fake/model".to_owned(),
        thinking: None,
        process: Some(process),
        client: Some(client),
        turn: Some(turn),
        native_run_open: true,
        conversation_observed: true,
        delivery_reservations: 0,
        pending_finish: false,
        start_time: 0,
        last_activity_at: 0,
        exit_promise: None,
    }));
    runtime
        .0
        .sessions
        .borrow_mut()
        .insert(id.to_owned(), session.clone());
    runtime.0.live.borrow_mut().push(session.clone());
    session
}

#[tokio::test]
async fn a_second_settle_during_steering_preserves_evidence_of_a_restarted_run() {
    LocalSet::new()
        .run_until(timeout(std::time::Duration::from_secs(12), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            session.borrow_mut().delivery_reservations = 1;
            for kind in ["agent_settled", "agent_start", "agent_settled"] {
                runtime
                    .route_event(&session, 0, &json!({"type": kind}))
                    .unwrap();
            }
            assert!(!session.borrow().native_run_open);
            assert!(session.borrow().pending_finish);
            assert_eq!(session.borrow().state, SessionState::Active);
            session.borrow_mut().delivery_reservations = 0;
            runtime.flush_pending_finish(&session);
            assert_eq!(
                session.borrow().state,
                SessionState::Retiring,
                "restarted session was reusable"
            );
            let retired = session.borrow().exit_promise.clone().unwrap();
            retired.await.unwrap();
            assert!(runtime.0.sessions.borrow().is_empty());
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn oversized_stdout_retires_the_session_and_fails_the_active_turn() {
    LocalSet::new()
        .run_until(timeout(std::time::Duration::from_secs(12), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let (process, _held_client, turn) = {
                let state = session.borrow();
                (
                    state.process.clone().unwrap(),
                    state.client.clone().unwrap(),
                    state.turn.clone().unwrap(),
                )
            };
            let published = Rc::new(RefCell::new(Vec::new()));
            turn.borrow_mut().operation.publish = Rc::new({
                let published = published.clone();
                move |event| published.borrow_mut().push(event)
            });
            let accepted = Rc::new(RefCell::new(Vec::new()));
            let frame = br#"{"type":"within_limit"}"#;
            let (mut stdout, read) = tokio::io::duplex(128);
            let client = PiRpcClient::new_with_stdout_cap(
                Some(Box::new(tokio::io::sink())),
                Some(Box::new(read)),
                process.exit_receiver(),
                process.killed_flag(),
                PiRpcClientOptions {
                    on_event: Rc::new({
                        let accepted = accepted.clone();
                        move |event| accepted.borrow_mut().push(event["type"].clone())
                    }),
                    on_malformed: Rc::new(|_| panic!("expected a framed event")),
                    on_stdout_overflow: Rc::new({
                        let runtime = runtime.clone();
                        let session = Rc::downgrade(&session);
                        move |message| runtime.handle_stdout_overflow(&session.upgrade().unwrap(), 0, message)
                    }),
                },
                frame.len(),
            );
            session.borrow_mut().client = Some(client.clone());
            let pending = client.send_unbounded(command("get_state", []), None);
            stdout.write_all(frame).await.unwrap();
            stdout.write_all(b"\n").await.unwrap();
            stdout.write_all(&vec![b'x'; frame.len() + 1]).await.unwrap();

            let failure = timeout(std::time::Duration::from_secs(5), pending)
                .await
                .unwrap_or_else(|_| panic!(
                    "Pi RPC did not fail the pending call after {} oversized frame bytes without LF",
                    frame.len() + 1
                ))
                .unwrap_err();
            let failure = failure.downcast_ref::<PiRpcTransportError>().unwrap();
            let message = "Pi RPC emitted an oversized JSON frame";
            assert_eq!(failure.to_string(), message);
            assert_eq!(*accepted.borrow(), ["within_limit"]);
            assert!(matches!(
                published.borrow().as_slice(),
                [AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Failed { error: Some(detail) }, .. }]
                    if detail.code == "PROVIDER_FAILURE" && detail.message.as_deref() == Some(message)
            ));
            assert!(client.exited().await.is_some());
            let retired = session.borrow().exit_promise.clone().unwrap();
            retired.await.unwrap();
            assert!(runtime.0.sessions.borrow().is_empty());
            assert_eq!(client.check_stdout().unwrap_err().to_string(), message);
        }))
        .await
        .expect("Pi RPC did not complete oversized stdout teardown");
}

#[derive(Default)]
struct PromptAdmission {
    signal: CancellationToken,
    started: Cell<bool>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for PromptAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.started.set(true);
        Ok(())
    }
}

#[tokio::test]
async fn idle_stdout_overflow_rejects_dispatch_before_marking_the_run_started() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let process = session.borrow().process.clone().unwrap();
            let (observed, overflow) = oneshot::channel();
            let observed = RefCell::new(Some(observed));
            let client = PiRpcClient::new_with_stdout_cap(
                Some(Box::new(tokio::io::sink())),
                Some(Box::new(&b"xx"[..])),
                process.exit_receiver(),
                process.killed_flag(),
                PiRpcClientOptions {
                    on_event: Rc::new(|_| panic!("unexpected stdout event")),
                    on_malformed: Rc::new(|_| panic!("unexpected malformed frame")),
                    on_stdout_overflow: Rc::new(move |_| {
                        observed.take().unwrap().send(()).unwrap()
                    }),
                },
                1,
            );
            {
                let mut session = session.borrow_mut();
                session.state = SessionState::Idle;
                session.turn = None;
                session.client = Some(client);
            }
            timeout(std::time::Duration::from_secs(5), overflow)
                .await
                .expect("Pi RPC did not report overflow after two bytes with a one-byte cap")
                .unwrap();
            let admission = Rc::new(PromptAdmission::default());
            let request = PiExecutionRequest {
                chat_id: "chat-1".into(),
                project_path: "/synthetic".into(),
                model: "fake/model".into(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                operation: AgentRuntimeOperation {
                    run_id: "idle-overflow".into(),
                    publish: Rc::new(|_| panic!("unexpected runtime event")),
                },
                execution_admission: Some(admission.clone()),
                command: "hello".into(),
                images: vec![],
                env_overrides: None,
            };
            let prompt =
                prepare_pi_rpc_prompt(&request.command, request.permission_mode, &[]).unwrap();
            let result = runtime.dispatch_prompt(&session, &request, prompt).await;
            runtime.shutdown().await.unwrap();
            let error = result.err().expect("overflow must reject the prompt");
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(error.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
            assert_eq!(error.message, "Pi RPC emitted an oversized JSON frame");
            assert!(
                !admission.started.get(),
                "overflowed client marked the run started"
            );
        })
        .await;
}

fn steer_request(
    runtime: &PiRpcRuntime,
    session: &Session,
    prepare_delivery: PrepareDelivery,
) -> RuntimeSteerRequest {
    let id = session.borrow().id.clone();
    RuntimeSteerRequest {
        question_reply: None,
        chat_id: "chat-1".into(),
        project_path: "/synthetic".into(),
        agent_session_id: id.clone(),
        native_session: None,
        target: Some(runtime.capture_steer_target(&id).unwrap()),
        input: "guidance".into(),
        client_message_id: "input".into(),
        prepare_delivery,
    }
}

#[tokio::test]
async fn final_output_closes_steering_before_settlement_until_pi_continues() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let id = session.borrow().id.clone();
            let output = json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "stopReason": "stop",
                    "content": [{"type": "text", "text": "Synthetic request"}]
                }
            });
            runtime.route_event(&session, 0, &output).unwrap();
            assert!(runtime.capture_steer_target(&id).is_none());
            let custom = json!({
                "role": "custom", "customType": "synthetic", "content": "Extension notice",
                "display": true, "timestamp": 0
            });
            for kind in ["message_start", "message_end"] {
                let event = json!({"type": kind, "message": custom});
                runtime.route_event(&session, 0, &event).unwrap();
                assert!(runtime.capture_steer_target(&id).is_none());
            }
            runtime
                .route_event(&session, 0, &json!({"type": "turn_start"}))
                .unwrap();
            assert!(runtime.capture_steer_target(&id).is_some());

            runtime.route_event(&session, 0, &output).unwrap();
            let start = json!({"type": "message_start", "message": {"role": "assistant"}});
            runtime.route_event(&session, 0, &start).unwrap();
            assert!(runtime.capture_steer_target(&id).is_some());

            let mut tool = output.clone();
            let call = json!({
                "type": "toolCall", "name": "bash", "id": "call", "arguments": {}
            });
            tool["message"]["content"]
                .as_array_mut()
                .unwrap()
                .push(call);
            runtime.route_event(&session, 0, &tool).unwrap();
            assert!(runtime.capture_steer_target(&id).is_some());

            let mut error = tool.clone();
            error["message"]["stopReason"] = json!("error");
            let mut aborted = tool.clone();
            aborted["message"]["stopReason"] = json!("aborted");
            let mut empty = output.clone();
            empty["message"]["content"] = json!([]);
            for boundary in [
                error,
                aborted,
                empty,
                json!({"type": "agent_end", "willRetry": false}),
            ] {
                runtime.route_event(&session, 0, &boundary).unwrap();
                assert!(runtime.capture_steer_target(&id).is_none());
                runtime
                    .route_event(&session, 0, &json!({"type": "turn_start"}))
                    .unwrap();
                assert!(runtime.capture_steer_target(&id).is_some());
            }

            runtime.route_event(&session, 0, &output).unwrap();
            let settled = json!({"type": "agent_settled"});
            runtime.route_event(&session, 0, &settled).unwrap();
            assert!(session.borrow().turn.is_none());
        })
        .await;
}

#[tokio::test]
async fn starts_steering_preparation_before_the_caller_can_continue() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let prepared = Rc::new(Cell::new(false));
            let (release, held) = oneshot::channel();
            let held = RefCell::new(Some(held));
            let steer = runtime.steer(steer_request(
                &runtime,
                &session,
                Rc::new({
                    let prepared = prepared.clone();
                    move || {
                        let prepared = prepared.clone();
                        let held = held.borrow_mut().take().unwrap();
                        async move {
                            prepared.set(true);
                            let _ = held.await;
                            Ok(())
                        }
                        .boxed_local()
                    }
                }),
            ));
            tokio::pin!(steer);

            assert!(futures::poll!(&mut steer).is_pending());
            assert!(
                prepared.get(),
                "preparation must start on the caller's poll"
            );

            release.send(()).unwrap();
            session.borrow().client.as_ref().unwrap().dispose("test");
            assert!(
                matches!(steer.await.unwrap(), AgentSteerResult::Failed { .. }),
                "a disposed client fails the steering"
            );
        })
        .await;
}

#[tokio::test]
async fn keeps_a_ready_steering_preparation_from_continuing_in_the_callers_stack() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime).await;
            let turn = session.borrow().turn.clone().unwrap();
            let steer = runtime.steer(steer_request(
                &runtime,
                &session,
                Rc::new(move || {
                    let turn = turn.clone();
                    async move {
                        turn.borrow_mut().settlement = Settlement::Settled;
                        Ok(())
                    }
                    .boxed_local()
                }),
            ));
            tokio::pin!(steer);

            assert!(futures::poll!(&mut steer).is_pending());
            assert_eq!(
                session.borrow().delivery_reservations,
                1,
                "the steer continued in the caller's stack"
            );
            assert_eq!(
                steer.await.unwrap(),
                rejected_pi_steer(
                    Reason::TurnChanged,
                    "The active Pi turn settled before steering"
                )
            );
            assert_eq!(session.borrow().delivery_reservations, 0);
        })
        .await;
}

#[tokio::test]
async fn retires_an_already_exited_process_after_the_callers_stack() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let process = PiProcess::supervise(
                ProcessGroupChild::spawn({
                    let mut command = Command::new("sh");
                    command.args(["-c", "exit 0"]);
                    command
                })
                .await
                .unwrap(),
            );
            let mut exit = process.exit_receiver();
            assert_eq!(*exit.wait_for(Option::is_some).await.unwrap(), Some(0));

            let id = "pi-finished-session";
            let session = Rc::new(RefCell::new(PiRpcSession {
                generation: 0,
                state: SessionState::Active,
                id: id.to_owned(),
                chat_id: "chat-1".to_owned(),
                native_path: None,
                model: "fake/model".to_owned(),
                thinking: None,
                process: Some(process),
                client: None,
                turn: None,
                native_run_open: false,
                conversation_observed: true,
                delivery_reservations: 0,
                pending_finish: false,
                start_time: 0,
                last_activity_at: 0,
                exit_promise: None,
            }));
            runtime
                .0
                .sessions
                .borrow_mut()
                .insert(id.to_owned(), session.clone());
            runtime.0.live.borrow_mut().push(session.clone());

            let retired = runtime.retire(&session, "test release", PiRetireOptions::default());
            assert_eq!(session.borrow().state, SessionState::Retiring);
            assert!(session.borrow().process.is_some());
            assert!(runtime.session(id).is_some());
            assert_eq!(runtime.0.live.borrow().len(), 1);

            retired.await.unwrap();
            assert!(session.borrow().process.is_none());
            assert!(runtime.session(id).is_none());
            assert!(runtime.0.live.borrow().is_empty());
        })
        .await;
}

mod owned_grandchild {
    use garcon_agents_common::test_support::{GrandchildTerm, OwnedGrandchild};

    use super::*;

    use garcon_test_doubles::TestEnvironment;

    #[tokio::test]
    async fn shutdown_sweeps_a_term_ignoring_grandchild_of_the_rpc_process() {
        LocalSet::new()
            .run_until(async {
                let grandchild = OwnedGrandchild::default();
                let rpc = grandchild.directory().join("pi.ts");
                garcon_cases::fixtures::write_executable(
                    &rpc,
                    include_bytes!("../../tests/fixtures/rpc-pi.ts"),
                    0o700,
                )
                .unwrap();
                let launcher = grandchild.directory().join("pi");
                let script = grandchild.script(GrandchildTerm::Ignore, r#"exec "$0.ts" "$@""#);
                garcon_cases::fixtures::write_executable(
                    &launcher,
                    format!("#!/bin/sh\n{script}").as_bytes(),
                    0o700,
                )
                .unwrap();
                let host = conformance_host("pi", grandchild.directory()).unwrap();
                let config = Rc::new(create_pi_config(Rc::new(TestEnvironment::new([(
                    "GARCON_PI_BINARY",
                    launcher.to_str().unwrap().to_owned(),
                )]))));
                let models = Rc::new(PiModelCatalogService::new(config.clone()));
                let runtime = PiRpcRuntime::new(config, host.logger, models);
                let started = runtime
                    .start_session(PiStartRequest {
                        execution: PiExecutionRequest {
                            chat_id: "chat-1".into(),
                            project_path: grandchild.directory().to_str().unwrap().into(),
                            model: "github-copilot/gpt-5.4".into(),
                            permission_mode: PermissionMode::Default,
                            thinking_mode: ThinkingMode::None,
                            operation: AgentRuntimeOperation {
                                run_id: "owned-grandchild".into(),
                                publish: Rc::new(|_| {}),
                            },
                            execution_admission: None,
                            command: "hello".into(),
                            images: vec![],
                            env_overrides: None,
                        },
                        on_session_activated: None,
                    })
                    .await;
                started.unwrap();
                grandchild.assert_running().await;
                timeout(std::time::Duration::from_secs(10), runtime.shutdown())
                    .await
                    .unwrap()
                    .unwrap();
                grandchild.assert_gone().await;
            })
            .await;
    }
}

#[tokio::test]
async fn shutdown_rejects_prepared_rpc_session() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(root.path());
    let admission = runtime.0.pending_launches.token();
    let mut command = Command::new("sh");
    command
        .current_dir(root.path())
        .args(["-c", "echo started > marker"]);
    let prepared = ProcessGroupChild::prepare(command).await.unwrap();
    let mut shutdown = std::pin::pin!(runtime.shutdown());
    assert!(futures::poll!(&mut shutdown).is_pending());
    let result = runtime.activate_session_process("sh", prepared).await;
    assert!(
        matches!(result, Err(error) if error.to_string().contains("Pi runtime is shutting down"))
    );
    assert!(runtime.0.live.borrow().is_empty());
    drop(admission);
    shutdown.await.unwrap();
    assert!(!root.path().join("marker").exists());
}
