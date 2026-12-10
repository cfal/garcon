use std::{os::unix::process::ExitStatusExt, path::Path, process::Stdio, time::Duration};

use futures::FutureExt;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::host::AgentEnvironmentReader;
use garcon_js::ManualClock;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::watch,
    task::LocalSet,
    time::timeout,
};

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
        Rc::new(crate::config::create_amp_config(Rc::new(Binary(
            binary.to_str().unwrap().to_owned(),
        )))),
        host.logger,
        Rc::new(ManualClock::new(0)),
        TerminationTimings {
            term_ms: 1_000,
            kill_ms: 100,
        },
    )
}

#[tokio::test]
async fn escalates_retains_unconfirmed_admission_and_recovers_on_late_exit() {
    LocalSet::new().run_until(timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let runtime = make_runtime(root.path());
        let mut child = Command::new("bun")
            .args(["-e", "process.on('SIGTERM', () => console.log('term')); console.log('ready'); setInterval(() => {}, 1000)"])
            .stdout(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("ready"));
        let (observe, exited) = watch::channel(None);
        let process = Rc::new(CommandChild::with_exit_observer(child.id(), exited));
        let session = runtime.session("T-00000000-0000-4000-8000-000000000001", "synthetic-chat");
        let operation = AgentRuntimeOperation {
            run_id: "prior".into(),
            publish: Rc::new(|_| {}),
        };
        let turn = runtime.turn(&session.id, operation.clone());
        turn.process.replace(Some(process));
        session.active.replace(Some(turn.clone()));
        session.sources.borrow_mut().push(turn.clone());
        runtime.0.sessions.borrow_mut().insert(session.id.clone(), session.clone());

        let resume = || AmpResumeRequest {
            agent_session_id: session.id.clone(),
            start: AmpStartRequest {
                command: "fence-next".into(),
                on_session_activated: None,
                execution: AmpExecutionRequest {
                    chat_id: session.chat_id.clone(),
                    project_path: root.path().to_str().unwrap().into(),
                    model: String::new(),
                    permission_mode: PermissionMode::Default,
                    attachments: Vec::new(),
                    admission: None,
                    operation: operation.clone(),
                },
            },
        };
        assert!(!runtime.abort(&session.id).await.unwrap());
        let status = child.wait().await.unwrap();
        assert_eq!(status.signal(), Some(9));
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("term"));
        assert_eq!(output.next_line().await.unwrap(), None);
        assert_eq!(runtime.running_sessions().len(), 1);
        let error = runtime.run_turn(resume()).await.unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        assert!(!runtime.abort(&session.id).await.unwrap());

        observe.send_replace(Some(exit_code(status)));
        turn.completed.cancelled().await;
        assert!(runtime.running_sessions().is_empty());
        runtime.run_turn(resume()).await.unwrap();
        assert!(root.path().join("next-ready").exists());
    })).await.unwrap();
}

#[tokio::test]
async fn a_retired_turn_releases_its_waiter_while_its_unconfirmed_exit_still_fences_the_session() {
    LocalSet::new().run_until(timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let runtime = make_runtime(root.path());
        // The child ignores SIGTERM, and its exit stays unobserved until the test reports it.
        let mut child = Command::new("bun")
            .args(["-e", "process.on('SIGTERM', () => console.log('term')); console.log('ready'); setInterval(() => {}, 1000)"])
            .stdout(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("ready"));
        let (observe, exited) = watch::channel(None);
        let process = Rc::new(CommandChild::with_exit_observer(child.id(), exited));
        let session = runtime.session("T-00000000-0000-4000-8000-000000000001", "synthetic-chat");
        let recorder = |events: &Rc<RefCell<Vec<&'static str>>>| -> Rc<dyn Fn(AgentRuntimeEvent)> {
            let events = events.clone();
            Rc::new(move |event| events.borrow_mut().push(runtime_event_type(&event)))
        };
        let retired_events = Rc::default();
        let turn = runtime.turn(&session.id, AgentRuntimeOperation {
            run_id: "retired".into(),
            publish: recorder(&retired_events),
        });
        turn.process.replace(Some(process));
        session.active.replace(Some(turn.clone()));
        session.sources.borrow_mut().push(turn.clone());
        runtime.0.sessions.borrow_mut().insert(session.id.clone(), session.clone());

        let next_events = Rc::default();
        let resume = || AmpResumeRequest {
            agent_session_id: session.id.clone(),
            start: AmpStartRequest {
                command: "fence-next".into(),
                on_session_activated: None,
                execution: AmpExecutionRequest {
                    chat_id: session.chat_id.clone(),
                    project_path: root.path().to_str().unwrap().into(),
                    model: String::new(),
                    permission_mode: PermissionMode::Default,
                    attachments: Vec::new(),
                    admission: None,
                    operation: AgentRuntimeOperation {
                        run_id: "next".into(),
                        publish: recorder(&next_events),
                    },
                },
            },
        };
        let waiter = tokio::task::spawn_local({
            let turn = turn.clone();
            async move { turn.completed.cancelled().await }
        });
        runtime.release_session("synthetic-chat", Some(&session.id));
        let fenced = tokio::task::spawn_local({
            let runtime = runtime.clone();
            let request = resume();
            async move { runtime.run_turn(request).await }
        });
        let termination = turn.termination.borrow().clone().unwrap();
        assert_eq!(termination.await, Ok(false));
        assert_eq!(child.wait().await.unwrap().signal(), Some(9));
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("term"));
        waiter.await.unwrap();

        let error = fenced.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        let error = runtime.run_turn(resume()).await.unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        assert!(!root.path().join("next-ready").exists());

        observe.send_replace(Some(137));
        while runtime.0.exits.assert_clear(&session.id).is_err() {
            tokio::task::yield_now().await;
        }
        runtime.run_turn(resume()).await.unwrap();
        assert!(root.path().join("next-ready").exists());
        assert!(retired_events.borrow().is_empty());
        assert_eq!(*next_events.borrow(), ["steerable", "run-ended"]);
    })).await.unwrap();
}

fn active_turn(runtime: &AmpCliRuntime, id: &str, publish: Rc<dyn Fn(AgentRuntimeEvent)>) -> Turn {
    let session = runtime.session(id, "synthetic-chat");
    let turn = runtime.turn(
        id,
        AgentRuntimeOperation {
            run_id: "steer".into(),
            publish,
        },
    );
    let (_, exited) = watch::channel(None);
    turn.process
        .replace(Some(Rc::new(CommandChild::with_exit_observer(
            None, exited,
        ))));
    session.active.replace(Some(turn.clone()));
    runtime
        .0
        .sessions
        .borrow_mut()
        .insert(id.to_owned(), session.clone());
    turn
}

#[tokio::test]
async fn oversized_stdout_fails_the_turn_and_reaps_the_child() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = make_runtime(root.path());
            let events = Rc::new(RefCell::new(Vec::new()));
            let session = runtime.session("synthetic", "synthetic-chat");
            let turn = runtime.turn(
                &session.id,
                AgentRuntimeOperation {
                    run_id: "frame-limit".into(),
                    publish: Rc::new({
                        let events = events.clone();
                        move |event| events.borrow_mut().push(event)
                    }),
                },
            );
            session.active.replace(Some(turn.clone()));
            let mut child = ProcessGroupChild::spawn(
                Command::new("cat")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .kill_on_drop(true),
            )
            .unwrap();
            let _keep_child_alive = child.take_stdin().unwrap();
            let child = Rc::new(CommandChild::supervise(child, None));
            let frame = br#"{"type":"assistant","message":{"content":[{"type":"text","text":"at cap"}]}}"#;
            let (mut stdout, read) = tokio::io::duplex(256);
            stdout.write_all(frame).await.unwrap();
            stdout.write_all(b"\n").await.unwrap();
            stdout.write_all(&vec![b'x'; frame.len() + 1]).await.unwrap();
            timeout(
                Duration::from_secs(5),
                runtime.read_stdout(session, turn.clone(), child.clone(), read, frame.len()),
            )
            .await
            .unwrap_or_else(|_| panic!(
                "Amp CLI did not refuse the oversized frame after {} bytes without LF",
                frame.len() + 1
            ));
            assert!(matches!(
                events.borrow().as_slice(),
                [
                    AgentRuntimeEvent::Rows { .. },
                    AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Failed { error: Some(detail) }, .. }
                ] if detail.code == "PROVIDER_FAILURE"
                    && detail.message.as_deref() == Some("Amp CLI emitted an oversized JSON frame")
            ));
            assert!(turn.completed.is_cancelled());
            assert!(turn.source_retired.get());
            timeout(Duration::from_secs(5), child.wait())
                .await
                .expect("Amp CLI child was not reaped after stdout overflow")
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn shutdown_reports_lost_current_and_retired_exit_observations() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let runtime = make_runtime(root.path());
            let _retired = active_turn(&runtime, "retired", Rc::new(|_| {}));
            runtime.release_session("synthetic-chat", Some("retired"));
            let _current = active_turn(&runtime, "current", Rc::new(|_| {}));

            let error = timeout(Duration::from_secs(2), runtime.shutdown())
                .await
                .expect("a lost Amp observation blocked shutdown")
                .unwrap_err();
            assert_eq!(error.keys(), ["current", "retired"]);
        })
        .await;
}

#[tokio::test]
async fn keeps_a_ready_steering_preparation_from_continuing_in_the_callers_stack() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let runtime = make_runtime(root.path());
            let ended = Rc::new(Cell::new(false));
            let turn = active_turn(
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

            // The preparation has resolved, and the turn asks to end while its delivery is reserved.
            let session = runtime.0.sessions.borrow()["amp-steer"].clone();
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
                            runtime.request_end(&session, &turn);
                            Ok(())
                        }
                        .boxed_local()
                    }
                }),
            });
            tokio::pin!(steer);
            assert!(futures::poll!(&mut steer).is_pending());
            assert!(!ended.get(), "the turn ended in the caller's stack");
            assert_eq!(turn.delivery_reservations.get(), 1);
            assert!(
                turn.pending_echoes.borrow().is_empty(),
                "the write started in the caller's stack"
            );

            // This task runs after the step that fails the write and before the reservation is released.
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
            assert_eq!(turn.delivery_reservations.get(), 0);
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
            let turn = active_turn(&runtime, "amp-stdin", Rc::new(|_| {}));
            let mut child = Command::new("cat")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            *turn.stdin.lock().await = Some(child.stdin.take().unwrap());

            runtime.close_stdin(&turn);

            assert!(
                turn.stdin.try_lock().unwrap().is_none(),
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
async fn tlv5_l07_10_amp_releases_activation_and_retires_sources_without_disturbing_a_peer() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            const RETIRED_ID: &str = "T-00000000-0000-4000-8000-000000000001";
            const PEER_ID: &str = "T-00000000-0000-4000-8000-000000000002";
            let root = tempfile::tempdir().unwrap();
            let runtime = make_runtime(root.path());
            let project_path = root.path().display().to_string();
            let request = |chat_id: String, publish: Rc<dyn Fn(AgentRuntimeEvent)>| AmpStartRequest {
                command: "hold".into(),
                on_session_activated: None,
                execution: AmpExecutionRequest {
                    operation: AgentRuntimeOperation { run_id: chat_id.clone(), publish },
                    chat_id,
                    project_path: project_path.clone(),
                    model: String::new(),
                    permission_mode: PermissionMode::Default,
                    attachments: Vec::new(),
                    admission: None,
                },
            };
            let peer_rows = Rc::new(Cell::new(0));
            let peer_ready = Rc::new(tokio::sync::Notify::new());
            let peer_start = request("peer-chat".into(), Rc::new({
                let peer_rows = peer_rows.clone();
                let peer_ready = peer_ready.clone();
                move |event| match event {
                    AgentRuntimeEvent::Rows { .. } => peer_rows.set(peer_rows.get() + 1),
                    AgentRuntimeEvent::Steerable => peer_ready.notify_one(),
                    _ => {}
                }
            }));
            let peer_run = tokio::task::spawn_local({
                let runtime = runtime.clone();
                async move {
                    runtime.run_turn(AmpResumeRequest {
                        agent_session_id: PEER_ID.into(), start: peer_start,
                    }).await.unwrap();
                }
            });
            peer_ready.notified().await;
            let peer_session = runtime.0.sessions.borrow()[PEER_ID].clone();
            let peer = peer_session.active.borrow().clone().unwrap();
            let peer_process = peer.process.borrow().clone().unwrap();
            let row = json!({"type":"user","message":{"content":[{"type":"text","text":"synthetic row"}]}});

            for round in 1..=8 {
                let callback = Rc::new(Cell::new(0));
                let weak_callback = Rc::downgrade(&callback);
                let mut start = request(format!("retired-{round}"), Rc::new({
                    let callback = callback.clone();
                    move |_| callback.set(callback.get() + 1)
                }));
                let activated = Rc::new(Cell::new(0));
                let activate: crate::runtime_types::OnSessionActivated = Rc::new({
                    let activated = activated.clone();
                    move |session| {
                        assert_eq!(session.agent_session_id, RETIRED_ID);
                        activated.set(activated.get() + 1);
                        Ok(())
                    }
                });
                let weak_activation = Rc::downgrade(&activate);
                start.on_session_activated = Some(activate);
                let id = runtime.start_session(start).await.unwrap().agent_session_id;
                assert_eq!(activated.get(), 1);
                assert!(weak_activation.upgrade().is_none(), "Amp activation callback survived start");
                let old = runtime.0.sessions.borrow()[&id].clone();
                let turn = old.active.borrow().clone().unwrap();
                let process = turn.process.borrow().clone().unwrap();
                let weak_turn = Rc::downgrade(&turn);
                let weak_process = Rc::downgrade(&process);
                let target = runtime.capture_steer_target(&id).unwrap();
                let (acknowledge, confirmed) = oneshot::channel();
                let echo = Rc::new(());
                let weak_echo = Rc::downgrade(&echo);
                turn.pending_echoes.borrow_mut().push_back(PendingEcho {
                    text: "synthetic steer".to_owned(), acknowledge: Some(acknowledge), identity: Some(echo),
                });

                let published = callback.get();
                runtime.release_session(&old.chat_id, Some(&id));
                assert!(runtime.0.exits.assert_clear(&id).is_err());
                assert!(matches!(confirmed.await.unwrap(), AgentSteerResult::Failed { outcome: AgentSteerFailureOutcome::Unknown, .. }));
                assert!(turn.pending_echoes.borrow().is_empty());
                assert!(weak_echo.upgrade().is_none());
                let termination = turn.termination.borrow().clone().unwrap();
                assert_eq!(termination.await, Ok(true));
                assert!(process.exit_observed());
                runtime.0.exits.assert_clear(&id).unwrap();

                assert!(matches!(runtime.steer(RuntimeSteerRequest {
                    question_reply: None, chat_id: old.chat_id.clone(),
                    project_path: root.path().display().to_string(), agent_session_id: id,
                    native_session: None, target: Some(target), input: "stale steer".to_owned(),
                    client_message_id: "stale".to_owned(), prepare_delivery: Rc::new(|| panic!("prepared a retired steer")),
                }).await.unwrap(), AgentSteerResult::Rejected { .. }));
                runtime.route_message(&old, &turn, &row);
                assert_eq!(activated.get(), 1);
                assert_eq!(callback.get(), published);
                assert!(old.sources.borrow().is_empty());
                assert!(turn.process.borrow().is_none());
                drop((old, turn, process, callback));
                // The stdout reader retains the turn until it drains.
                while weak_turn.strong_count() != 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                assert!(weak_callback.upgrade().is_none());
                assert!(weak_process.upgrade().is_none());

                assert_eq!(runtime.0.sessions.borrow().len(), 1);
                assert_eq!(peer_session.sources.borrow().len(), 1);
                assert!(!peer_process.exit_observed());
                runtime.route_message(&peer_session, &peer, &row);
                assert_eq!(peer_rows.get(), round);
            }
            runtime.release_session(&peer_session.chat_id, Some(PEER_ID));
            let termination = peer.termination.borrow().clone().unwrap();
            assert_eq!(termination.await, Ok(true));
            assert!(peer_process.exit_observed());
            peer_run.await.unwrap();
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
