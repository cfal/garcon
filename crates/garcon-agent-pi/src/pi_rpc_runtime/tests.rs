use std::path::Path;

use garcon_agents_common::{
    direct::conformance_host::conformance_host,
    execution::runtime_events::{AgentRuntimeOperation, PrepareDelivery},
};
use tokio::{io::AsyncWriteExt, process::Command, task::LocalSet, time::timeout};

use super::*;
use crate::{
    config::create_pi_config,
    lazy_runtime::PiRuntime,
    pi_rpc_client::{PiRpcClient, PiRpcClientOptions},
};

fn runtime(root: &Path) -> PiRpcRuntime {
    let host = conformance_host("pi", root).unwrap();
    let config = Rc::new(create_pi_config(host.environment));
    let models = Rc::new(PiModelCatalogService::new(config.clone()));
    PiRpcRuntime::new(config, host.logger, models)
}

fn steerable_session(runtime: &PiRpcRuntime) -> Session {
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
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
        settle_observed: false,
        post_settle_run_observed: false,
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
async fn oversized_stdout_retires_the_session_and_fails_the_active_turn() {
    LocalSet::new()
        .run_until(timeout(std::time::Duration::from_secs(5), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime);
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

            let failure = pending.await.unwrap_err();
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
        .unwrap();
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
async fn starts_steering_preparation_before_the_caller_can_continue() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = runtime(root.path());
            let session = steerable_session(&runtime);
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
            let session = steerable_session(&runtime);
            // The preparation has resolved, and the turn has settled while its delivery is reserved.
            let turn = session.borrow().turn.clone().unwrap();
            let steer = runtime.steer(steer_request(
                &runtime,
                &session,
                Rc::new(move || {
                    let turn = turn.clone();
                    async move {
                        turn.borrow_mut().settle_observed = true;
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
            let process =
                PiProcess::supervise(Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap());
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
