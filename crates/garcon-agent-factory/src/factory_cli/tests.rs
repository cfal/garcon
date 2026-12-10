use std::{
    future::{Future, pending},
    os::unix::process::ExitStatusExt,
    path::Path,
    process::Stdio,
};

use futures::FutureExt;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_agents_common::lifecycle::{
    command_runner::exit_code, process_group::ProcessGroupChild,
};
use garcon_interface::host::AgentEnvironmentReader;
use garcon_js::ManualClock;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{Notify, watch},
    task::{LocalSet, spawn_local},
    time::sleep,
};

use super::*;

const ID: &str = "synthetic";
const CHAT: &str = "synthetic-chat";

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

struct Fixture {
    root: tempfile::TempDir,
    runtime: FactoryCliRuntime,
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
    ended: Rc<Notify>,
}

impl Fixture {
    fn new(options: FactoryRuntimeOptions) -> Self {
        let root = tempfile::tempdir().unwrap();
        let host = conformance_host("factory", root.path()).unwrap();
        let binary = root.path().join("droid.ts");
        garcon_cases::fixtures::write_executable(
            &binary,
            include_bytes!("../../tests/fixtures/droid.ts"),
            0o700,
        )
        .unwrap();
        let clock: Rc<dyn Clock> = Rc::new(ManualClock::new(946_684_800_000));
        let config = Rc::new(crate::config::create_factory_config(Rc::new(Environment {
            binary: binary.to_str().unwrap().to_owned(),
            home: root.path().to_str().unwrap().to_owned(),
        })));
        let models = Rc::new(FactoryModelCatalogService::new(
            config.clone(),
            clock.clone(),
        ));
        let runtime = FactoryCliRuntime::new(config, host.logger, models, clock, options);
        Self {
            root,
            runtime,
            events: Rc::default(),
            ended: Rc::default(),
        }
    }

    fn request(&self, prompt: &str) -> FactoryStartRequest {
        FactoryStartRequest {
            command: prompt.into(),
            images: Vec::new(),
            on_session_activated: None,
            execution: FactoryExecutionRequest {
                chat_id: CHAT.into(),
                project_path: self.root.path().to_str().unwrap().into(),
                model: String::new(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                execution_admission: None,
                operation: AgentRuntimeOperation {
                    run_id: "synthetic-run".to_owned(),
                    publish: Rc::new({
                        let events = self.events.clone();
                        let ended = self.ended.clone();
                        move |event| {
                            if matches!(event, AgentRuntimeEvent::RunEnded { .. }) {
                                ended.notify_one();
                            }
                            events.borrow_mut().push(event);
                        }
                    }),
                },
            },
        }
    }

    fn install_lookup(&self, lookup: TestPathLookup) {
        self.runtime.0.test_path_lookup.replace(Some(lookup));
    }
}

async fn marker(root: &Path, name: &str) {
    while !fs::try_exists(root.join(name)).await.unwrap() {
        sleep(Duration::from_millis(5)).await;
    }
}

async fn scenario(test: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(12), test))
        .await
        .unwrap();
}

#[tokio::test]
async fn oversized_stdout_drains_accepted_events_then_fails_and_reaps() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions::default());
        let runtime = &fixture.runtime;
        let session = runtime.session(CHAT, ID);
        let turn = runtime.turn(fixture.request("frame-limit").execution.operation, None, None);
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
        let frame = br#"{"type":"message","role":"assistant","text":"at cap"}"#;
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
            "Factory CLI did not refuse the oversized frame after {} bytes without LF",
            frame.len() + 1
        ));
        assert!(matches!(
            fixture.events.borrow().as_slice(),
            [
                AgentRuntimeEvent::Rows { .. },
                AgentRuntimeEvent::RunEnded { outcome: ProviderRunOutcome::Failed { error: Some(detail) }, .. }
            ] if detail.code == "PROVIDER_FAILURE"
                && detail.message.as_deref() == Some("Factory CLI emitted an oversized JSON frame")
        ));
        assert!(turn.completed.is_cancelled());
        assert!(turn.source_retired.get());
        child.wait().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn shutdown_reports_lost_registered_and_provisional_exit_observations() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions::default());
        let runtime = &fixture.runtime;
        for id in [ID, ""] {
            let session = runtime.session(CHAT, id);
            let turn = runtime.turn(fixture.request("lost").execution.operation, None, None);
            let (_, exited) = watch::channel(None);
            turn.process
                .replace(Some(Rc::new(CommandChild::with_exit_observer(
                    None, exited,
                ))));
            session.sources.borrow_mut().push(turn);
            if id.is_empty() {
                runtime.0.provisional.borrow_mut().push(session);
            } else {
                runtime.0.sessions.borrow_mut().insert(id.into(), session);
            }
        }

        let error = runtime.shutdown().await.unwrap_err();
        assert_eq!(
            error.keys(),
            [format!("provisional start for chat {CHAT}"), ID.into()],
        );
    })
    .await;
}

#[tokio::test]
async fn shutdown_releases_images_and_waiters_when_exit_observation_is_lost() {
    scenario(async {
        for release_before_shutdown in [false, true] {
            let fixture = Fixture::new(FactoryRuntimeOptions::default());
            let runtime = &fixture.runtime;
            let images = PrivateTempDir::create_in(
                "test-images-",
                fixture.root.path(),
                Some(&runtime.0.image_directories),
            )
            .await
            .unwrap();
            let path = images.path().to_owned();
            fs::write(path.join("image.png"), "synthetic")
                .await
                .unwrap();

            let session = runtime.session(CHAT, ID);
            let turn = runtime.turn(
                fixture.request("lost").execution.operation,
                Some(images),
                None,
            );
            let (observe, exited) = watch::channel(None);
            turn.process
                .replace(Some(Rc::new(CommandChild::with_exit_observer(
                    None, exited,
                ))));
            session.active.replace(Some(turn.clone()));
            session.sources.borrow_mut().push(turn.clone());
            runtime.0.sessions.borrow_mut().insert(ID.into(), session);

            let waiter = spawn_started(async move { turn.completed.cancelled().await });
            if release_before_shutdown {
                runtime.release_session(CHAT, Some(ID));
            }
            let shutdown = runtime.shutdown();
            assert!(!waiter.is_finished());
            drop(observe);

            let error = timeout(Duration::from_secs(2), shutdown)
                .await
                .expect("Factory shutdown waited for images still owned by a retired turn")
                .unwrap_err();
            assert_eq!(error.keys(), [ID]);
            timeout(Duration::from_secs(2), waiter)
                .await
                .unwrap()
                .unwrap();
            assert!(!fs::try_exists(path).await.unwrap());
            assert!(runtime.0.exits.assert_clear(ID).is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn escalates_retains_unconfirmed_admission_and_recovers_on_late_exit() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions {
            termination_timings: TerminationTimings { term_ms: 1_000, kill_ms: 100 },
            ..Default::default()
        });
        let runtime = &fixture.runtime;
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
        let session = runtime.session(CHAT, ID);
        let turn = runtime.turn(fixture.request("prior").execution.operation, None, None);
        turn.process.replace(Some(process));
        session.active.replace(Some(turn.clone()));
        session.sources.borrow_mut().push(turn.clone());
        runtime.0.sessions.borrow_mut().insert(ID.into(), session);

        let resume = || FactoryResumeRequest { start: fixture.request("fence-next"), agent_session_id: ID.into() };
        assert!(!runtime.abort(ID).await.unwrap());
        let status = child.wait().await.unwrap();
        assert_eq!(status.signal(), Some(9));
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("term"));
        assert_eq!(output.next_line().await.unwrap(), None);
        assert_eq!(runtime.running_sessions().len(), 1);
        let error = runtime.run_turn(resume()).await.unwrap_err();
        assert!(error.to_string().contains("has not exited"), "{error}");
        assert!(!runtime.abort(ID).await.unwrap());

        observe.send_replace(Some(exit_code(status)));
        turn.completed.cancelled().await;
        assert!(runtime.running_sessions().is_empty());
        runtime.run_turn(resume()).await.unwrap();
        assert!(fixture.root.path().join("next-ready").exists());
    }).await;
}

#[tokio::test]
async fn drains_stdout_while_native_path_discovery_is_held_and_routes_queued_events_in_order() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions {
            native_path_discovery_timeout: Duration::from_secs(10),
            ..Default::default()
        });
        let entered = Rc::new(Notify::new());
        let release = Rc::new(Notify::new());
        let path = fixture
            .root
            .path()
            .join(".factory/sessions/synthetic.jsonl")
            .to_str()
            .unwrap()
            .to_owned();
        fixture.install_lookup(Rc::new({
            let (entered, release, path) = (entered.clone(), release.clone(), path.clone());
            move |_| {
                Box::pin({
                    let (entered, release, path) = (entered.clone(), release.clone(), path.clone());
                    async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(Some(path))
                    }
                })
            }
        }));
        let start = spawn_local({
            let runtime = fixture.runtime.clone();
            let request = fixture.request("discovery-drain");
            async move { runtime.start_session(request).await }
        });
        entered.notified().await;
        marker(fixture.root.path(), "discovery-stdout-drained").await;
        assert!(!start.is_finished());
        assert!(fixture.events.borrow().is_empty());

        release.notify_one();
        let started = start.await.unwrap().unwrap();
        assert_eq!(started.agent_session_id, ID);
        assert_eq!(started.native_path.as_deref(), Some(path.as_str()));
        fixture.ended.notified().await;
        let events = fixture.events.borrow();
        let [
            AgentRuntimeEvent::Rows { rows },
            AgentRuntimeEvent::RunEnded { .. },
        ] = events.as_slice()
        else {
            panic!("expected rows before the terminal event");
        };
        assert_eq!(rows.len(), 1);
        let row = serde_json::to_value(&rows[0].message).unwrap();
        assert_eq!(
            row["content"],
            "queued while discovery is held ".repeat(8192).trim_end()
        );
    })
    .await;
}

#[tokio::test]
async fn a_native_path_discovery_finishing_after_shutdown_cannot_activate() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions::default());
        let (entered, lookup) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let (finished, returned) = oneshot::channel();
        let path = fixture
            .root
            .path()
            .join(".factory/sessions/synthetic.jsonl");
        let input = RefCell::new(Some((entered, held, finished, path)));
        fixture.install_lookup(Rc::new(move |_| {
            let (entered, held, finished, path) = input.take().unwrap();
            async move {
                entered.send(()).unwrap();
                held.await.unwrap();
                finished.send(()).unwrap();
                Ok(Some(path.to_string_lossy().into_owned()))
            }
            .boxed_local()
        }));
        let mut request = fixture.request("hold");
        let activated = Rc::new(Cell::new(false));
        request.on_session_activated = Some(Rc::new({
            let activated = activated.clone();
            move |_| {
                activated.set(true);
                Ok(())
            }
        }));
        let runtime = fixture.runtime.clone();
        let start = tokio::task::spawn_local(async move { runtime.start_session(request).await });
        lookup.await.unwrap();

        fixture.runtime.shutdown().await.unwrap();
        let Err(error) = start.await.unwrap() else {
            panic!("Factory accepted the retired provisional start");
        };
        assert_eq!(error.to_string(), "Factory session source retired");
        release.send(()).unwrap();
        returned.await.unwrap();
        assert!(
            !activated.get(),
            "a retired discovery must not activate the session"
        );
        assert!(fixture.events.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn bounds_native_path_discovery_and_aborts_the_recursive_lookup_on_timeout() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions {
            native_path_discovery_timeout: Duration::from_secs(1),
            ..Default::default()
        });
        let signal = Rc::new(RefCell::new(None));
        fixture.install_lookup(Rc::new({
            let signal = signal.clone();
            move |token| {
                signal.replace(Some(token));
                Box::pin(pending())
            }
        }));
        let error = fixture
            .runtime
            .start_session(fixture.request("discovery-timeout"))
            .await
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "Factory timed out locating the JSONL transcript for session synthetic"
        );
        assert!(signal.borrow().as_ref().unwrap().is_cancelled());
        marker(fixture.root.path(), "discovery-terminated").await;
        assert!(fixture.events.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn tlv5_l07_10_factory_retires_sources_and_activation_callbacks_without_disturbing_a_peer() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions::default());
        let runtime = &fixture.runtime;
        let mut peer_start = fixture.request("release-active");
        peer_start.execution.chat_id = "peer-chat".into();
        let peer_run = tokio::task::spawn_local({
            let runtime = runtime.clone();
            async move {
                runtime
                    .run_turn(FactoryResumeRequest {
                        agent_session_id: "peer".into(),
                        start: peer_start,
                    })
                    .await
                    .unwrap();
            }
        });
        marker(fixture.root.path(), "ready-peer").await;
        let peer = runtime.0.sessions.borrow()["peer"].clone();
        let peer_turn = peer.active.borrow().clone().unwrap();
        let peer_process = peer_turn.process.borrow().clone().unwrap();
        let row = json!({"type":"message","role":"assistant","text":"synthetic row"});

        for round in 1..=8 {
            let callback = Rc::new(Cell::new(0));
            let weak_callback = Rc::downgrade(&callback);
            let mut start = fixture.request("release-active");
            start.execution.operation = AgentRuntimeOperation {
                run_id: format!("retired-{round}"),
                publish: Rc::new({
                    let callback = callback.clone();
                    move |_| callback.set(callback.get() + 1)
                }),
            };
            let activated = Rc::new(Cell::new(0));
            let activate: OnSessionActivated = Rc::new({
                let activated = activated.clone();
                move |session| {
                    assert_eq!(session.agent_session_id, ID);
                    activated.set(activated.get() + 1);
                    Ok(())
                }
            });
            let weak_activation = Rc::downgrade(&activate);
            start.on_session_activated = Some(activate);
            let id = runtime.start_session(start).await.unwrap().agent_session_id;
            let old = runtime.0.sessions.borrow()[&id].clone();
            let turn = old.active.borrow().clone().unwrap();
            let process = turn.process.borrow().clone().unwrap();
            let weak_turn = Rc::downgrade(&turn);
            let weak_process = Rc::downgrade(&process);
            assert_eq!(activated.get(), 1);
            assert!(weak_activation.upgrade().is_some());
            assert!(turn.started.as_ref().unwrap().result.borrow().is_none());

            let published = callback.get();
            runtime.release_session(CHAT, Some(&id));
            assert!(runtime.0.exits.assert_clear(&id).is_err());
            let termination = turn.termination.borrow().clone().unwrap();
            assert_eq!(termination.await, Ok(true));
            assert!(process.exit_observed());
            runtime.0.exits.assert_clear(&id).unwrap();

            assert!(!runtime.abort(&id).await.unwrap());
            runtime.route_event(&old, &turn, &row).await.unwrap();
            assert_eq!(activated.get(), 1);
            assert_eq!(callback.get(), published);
            assert!(old.sources.borrow().is_empty());
            assert!(turn.process.borrow().is_none());
            assert!(weak_activation.upgrade().is_some());
            drop((old, turn, process, callback));
            // The stdout reader retains the turn until it drains.
            while weak_turn.strong_count() != 0 {
                sleep(Duration::from_millis(1)).await;
            }
            assert!(
                weak_activation.upgrade().is_none(),
                "Factory activation callback survived retirement"
            );
            assert!(weak_callback.upgrade().is_none());
            assert!(weak_process.upgrade().is_none());

            assert_eq!(runtime.0.sessions.borrow().len(), 1);
            assert_eq!(peer.sources.borrow().len(), 1);
            assert!(!peer_process.exit_observed());
            runtime.route_event(&peer, &peer_turn, &row).await.unwrap();
            assert_eq!(fixture.events.borrow().len(), round);
        }
        runtime.release_session(&peer.chat_id, Some("peer"));
        let termination = peer_turn.termination.borrow().clone().unwrap();
        assert_eq!(termination.await, Ok(true));
        assert!(peer_process.exit_observed());
        peer_run.await.unwrap();
    })
    .await;
}

#[test]
fn submits_attachment_removal_before_turn_completion_returns() {
    // One blocking thread runs the removal and the probe in submission order.
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(LocalSet::new().run_until(async {
            let fixture = Fixture::new(FactoryRuntimeOptions::default());
            let runtime = &fixture.runtime;
            let session = runtime.session(CHAT, ID);
            let images = PrivateTempDir::create_in(
                "test-images-",
                fixture.root.path(),
                Some(&runtime.0.image_directories),
            )
            .await
            .unwrap();
            std::fs::write(images.path().join("image.png"), "synthetic").unwrap();
            let path = images.path().to_path_buf();
            let turn = runtime.turn(
                fixture.request("prior").execution.operation,
                Some(images),
                None,
            );
            session.active.replace(Some(turn.clone()));
            runtime
                .0
                .sessions
                .borrow_mut()
                .insert(ID.into(), session.clone());

            runtime.complete_turn(&session, &turn);

            let exists = tokio::task::spawn_blocking(move || path.exists())
                .await
                .unwrap();
            assert!(
                !exists,
                "the removal was submitted after completion returned"
            );
        }));
}

#[tokio::test]
async fn exec_sweeps_a_grandchild_that_holds_its_output() {
    use garcon_agents_common::test_support::{GrandchildTerm, OwnedGrandchild};

    let grandchild = OwnedGrandchild::default();
    let binary = grandchild.directory().join("droid");
    let script = grandchild.script(GrandchildTerm::Ignore, "cat > /dev/null; printf done");
    garcon_cases::fixtures::write_executable(
        &binary,
        format!("#!/bin/sh\n{script}").as_bytes(),
        0o700,
    )
    .unwrap();
    let config = crate::config::create_factory_config(Rc::new(Environment {
        binary: binary.to_str().unwrap().to_owned(),
        home: grandchild.directory().to_str().unwrap().to_owned(),
    }));
    let output = timeout(
        Duration::from_secs(10),
        run_factory_exec(&["exec".to_owned()], "synthetic prompt", &config, false),
    )
    .await
    .expect("a grandchild held the Factory output open")
    .unwrap();
    assert_eq!(output, "done");
    grandchild.assert_gone().await;
}
