use std::{path::Path, process::Stdio, time::Duration};

use futures::FutureExt;
use garcon_agents_common::{
    cli_turn::request::OnSessionActivated, direct::conformance_host::conformance_host,
    execution::runtime_events::AgentRuntimeOperation,
    lifecycle::process_exit_fence::DEFAULT_TIMINGS,
};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::host::AgentEnvironmentReader;
use garcon_js::ManualClock;
use tokio::{process::Command, task::LocalSet, time::timeout};

use super::*;

struct Binary(String);

impl AgentEnvironmentReader for Binary {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        Ok((name == "AMP_BINARY").then(|| self.0.clone()))
    }
}

fn make_runtime(path: &Path) -> AmpCliRuntime {
    let host = conformance_host("amp", path).unwrap();
    let binary = path.join("amp.ts");
    garcon_cases::fixtures::write_executable(
        &binary,
        include_bytes!("../../tests/fixtures/amp.ts"),
        0o700,
    )
    .unwrap();
    AmpCliRuntime::new(
        AmpProtocol::new(Rc::new(crate::config::create_amp_config(Rc::new(Binary(
            binary.to_str().unwrap().to_owned(),
        ))))),
        host.logger,
        Rc::new(ManualClock::new(0)),
        DEFAULT_TIMINGS,
    )
}

fn request(
    root: &Path,
    command: &str,
    chat_id: &str,
    publish: Rc<dyn Fn(AgentRuntimeEvent)>,
) -> CliStartRequest {
    CliStartRequest {
        execution: CliExecutionRequest {
            chat_id: chat_id.to_owned(),
            project_path: root.display().to_string(),
            model: String::new(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            operation: AgentRuntimeOperation {
                run_id: chat_id.to_owned(),
                publish,
            },
            admission: None,
        },
        command: command.to_owned(),
        attachments: Vec::new(),
        on_session_activated: None,
    }
}

fn active_turn(
    runtime: &AmpCliRuntime,
    id: &str,
    publish: Rc<dyn Fn(AgentRuntimeEvent)>,
) -> (Session, Turn) {
    let session = runtime.new_session(id, "synthetic-chat");
    let turn = runtime.new_turn(
        AgentRuntimeOperation {
            run_id: "steer".into(),
            publish,
        },
        AmpTurn::default(),
        None,
    );
    session.activate(turn.clone());
    runtime.insert_session(id.to_owned(), session.clone());
    let child = ProcessGroupChild::spawn(
        Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true),
    )
    .unwrap();
    runtime.spawn_turn(&session, &turn, child).unwrap();
    (session, turn)
}

#[tokio::test]
async fn keeps_a_ready_steering_preparation_from_continuing_in_the_callers_stack() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = make_runtime(root.path());
            let ended = Rc::new(Cell::new(false));
            let (session, turn) = active_turn(
                &runtime,
                "amp-steer",
                Rc::new({
                    let ended = ended.clone();
                    move |event| {
                        if matches!(event, AgentRuntimeEvent::RunEnded { .. }) {
                            ended.set(true);
                        }
                    }
                }),
            );

            let steer = runtime.steer(RuntimeSteerRequest {
                question_reply: None,
                chat_id: "synthetic-chat".to_owned(),
                project_path: root.path().to_str().unwrap().to_owned(),
                agent_session_id: "amp-steer".to_owned(),
                native_session: None,
                target: runtime.capture_steer_target("amp-steer"),
                input: "continue".to_owned(),
                client_message_id: "held-steer".to_owned(),
                prepare_delivery: Rc::new({
                    let runtime = runtime.clone();
                    let turn = turn.clone();
                    move || {
                        let runtime = runtime.clone();
                        let session = session.clone();
                        let turn = turn.clone();
                        async move {
                            request_end(&runtime, &session, &turn);
                            Ok(())
                        }
                        .boxed_local()
                    }
                }),
            });
            tokio::pin!(steer);
            assert!(futures::poll!(&mut steer).is_pending());
            assert!(!ended.get(), "the turn ended in the caller's stack");
            assert_eq!(turn.state().delivery_reservations.get(), 1);
            assert!(
                turn.state().pending_echoes.borrow().is_empty(),
                "the write started in the caller's stack"
            );

            let (seen, observed) = oneshot::channel();
            tokio::task::spawn_local({
                let ended = ended.clone();
                async move {
                    let _ = seen.send(ended.get());
                }
            });
            assert!(
                !observed.await.unwrap(),
                "the turn ended in the step that failed the write"
            );

            assert_eq!(
                steer.await.unwrap(),
                unknown_steer("Amp process stdin is unavailable".to_owned())
            );
            assert!(ended.get());
            assert_eq!(turn.state().delivery_reservations.get(), 0);
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn ends_stdin_before_close_returns_when_the_writer_is_idle() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = make_runtime(root.path());
            let turn = runtime.new_turn(
                AgentRuntimeOperation {
                    run_id: "amp-stdin".into(),
                    publish: Rc::new(|_| {}),
                },
                AmpTurn::default(),
                None,
            );
            let mut child = Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            *turn.state().stdin.lock().await = Some(child.stdin.take().unwrap());

            close_stdin(&runtime, turn.state());

            assert!(
                turn.state().stdin.try_lock().unwrap().is_none(),
                "stdin end was deferred"
            );
            timeout(Duration::from_secs(5), child.wait())
                .await
                .unwrap()
                .unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn releasing_a_session_settles_pending_steering_and_rejects_its_captured_target() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            const THREAD_ID: &str = "T-00000000-0000-4000-8000-000000000001";
            let root = tempfile::tempdir().unwrap();
            let runtime = make_runtime(root.path());
            let published = Rc::new(Cell::new(0));
            let mut start = request(
                root.path(),
                "hold",
                "synthetic-chat",
                Rc::new({
                    let published = published.clone();
                    move |_| published.set(published.get() + 1)
                }),
            );
            let activated = Rc::new(Cell::new(0));
            let activate: OnSessionActivated = Rc::new({
                let activated = activated.clone();
                move |session| {
                    assert_eq!(session.agent_session_id, THREAD_ID);
                    activated.set(activated.get() + 1);
                    Ok(())
                }
            });
            let weak_activation = Rc::downgrade(&activate);
            start.on_session_activated = Some(activate);
            let id = runtime.start_session(start).await.unwrap().agent_session_id;
            assert_eq!(activated.get(), 1);
            assert!(
                weak_activation.upgrade().is_none(),
                "Amp activation callback survived start"
            );
            let session = runtime.session(&id).unwrap();
            let turn = session.active_turn().unwrap();
            let target = runtime.capture_steer_target(&id).unwrap();
            let (acknowledge, confirmed) = oneshot::channel();
            let echo = Rc::new(());
            let weak_echo = Rc::downgrade(&echo);
            turn.state()
                .pending_echoes
                .borrow_mut()
                .push_back(PendingEcho {
                    text: "synthetic steer".to_owned(),
                    acknowledge: Some(acknowledge),
                    identity: Some(echo),
                });

            let before = published.get();
            runtime.release_session(session.chat_id(), Some(&id));
            assert!(matches!(
                confirmed.await.unwrap(),
                AgentSteerResult::Failed {
                    outcome: AgentSteerFailureOutcome::Unknown,
                    ..
                }
            ));
            assert!(turn.state().pending_echoes.borrow().is_empty());
            assert!(weak_echo.upgrade().is_none());
            assert!(matches!(
                runtime
                    .steer(RuntimeSteerRequest {
                        question_reply: None,
                        chat_id: session.chat_id().to_owned(),
                        project_path: root.path().display().to_string(),
                        agent_session_id: id,
                        native_session: None,
                        target: Some(target),
                        input: "stale steer".to_owned(),
                        client_message_id: "stale".to_owned(),
                        prepare_delivery: Rc::new(|| panic!("prepared a retired steer")),
                    })
                    .await
                    .unwrap(),
                AgentSteerResult::Rejected { .. }
            ));
            let row = json!({"type":"user","message":{"content":[{"type":"text","text":"synthetic row"}]}});
            route_message(&runtime, &session, &turn, &row);
            assert_eq!(published.get(), before);
            turn.completed().await;
            runtime.shutdown().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn thread_creation_sweeps_a_grandchild_that_holds_its_output() {
    use garcon_agents_common::test_support::{GrandchildTerm, OwnedGrandchild};

    const THREAD: &str = "T-00000000-0000-4000-8000-000000000001";
    let grandchild = OwnedGrandchild::default();
    let binary = grandchild.directory().join("amp");
    let script = grandchild.script(GrandchildTerm::Ignore, &format!("echo {THREAD}"));
    garcon_cases::fixtures::write_executable(
        &binary,
        format!("#!/bin/sh\n{script}").as_bytes(),
        0o700,
    )
    .unwrap();
    let config =
        crate::config::create_amp_config(Rc::new(Binary(binary.to_str().unwrap().to_owned())));
    let created = timeout(
        Duration::from_secs(10),
        create_thread(grandchild.directory().to_str().unwrap(), &config),
    )
    .await
    .expect("a grandchild held the Amp output open")
    .unwrap();
    assert_eq!(created, THREAD);
    grandchild.assert_gone().await;
}
