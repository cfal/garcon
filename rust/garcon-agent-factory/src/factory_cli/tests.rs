use std::{
    future::{Future, pending},
    os::unix::process::ExitStatusExt,
    path::Path,
};

use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::host::AgentEnvironmentReader;
use garcon_js::ManualClock;
use tokio::{sync::Notify, task::LocalSet, time::sleep};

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
            .kill_on_drop(true)
            .spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(output.next_line().await.unwrap().as_deref(), Some("ready"));
        let (observe, exited) = watch::channel(None);
        let process = Rc::new(FactoryChild { pid: child.id(), exited });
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

fn running_source(
    runtime: &FactoryCliRuntime,
    id: &str,
    operation: AgentRuntimeOperation,
    started: Option<StartedTracker>,
) -> (Session, Turn, Rc<FactoryChild>, tokio::process::ChildStdin) {
    let session = runtime.session(CHAT, id);
    let turn = runtime.turn(operation, None, started);
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let process = Rc::new(FactoryChild::supervise(child));
    turn.process.replace(Some(process.clone()));
    session.active.replace(Some(turn.clone()));
    session.sources.borrow_mut().push(turn.clone());
    runtime
        .0
        .sessions
        .borrow_mut()
        .insert(id.to_owned(), session.clone());
    (session, turn, process, stdin)
}

#[tokio::test]
async fn tlv5_l07_10_factory_retires_sources_and_start_callbacks_without_disturbing_a_peer() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions::default());
        let runtime = &fixture.runtime;
        let (peer, peer_turn, peer_process, _peer_stdin) = running_source(
            runtime,
            "peer",
            fixture.request("peer").execution.operation,
            None,
        );
        let row = json!({"type":"message","role":"assistant","text":"synthetic row"});

        for round in 1..=8 {
            let id = format!("retired-{round}");
            let callback = Rc::new(Cell::new(0));
            let weak_callback = Rc::downgrade(&callback);
            let operation = AgentRuntimeOperation {
                run_id: id.clone(),
                publish: Rc::new({
                    let callback = callback.clone();
                    move |_| callback.set(callback.get() + 1)
                }),
            };
            let (send, started) = oneshot::channel();
            let tracker = StartedTracker {
                observed: Cell::new(false),
                result: RefCell::new(Some(send)),
                on_activated: None,
            };
            let (old, turn, process, stdin) =
                running_source(runtime, &id, operation, Some(tracker));
            let weak_process = Rc::downgrade(&process);

            runtime.release_session(CHAT, Some(&id));
            assert!(runtime.0.exits.assert_clear(&id).is_err());
            let Err(error) = started.await.unwrap() else {
                panic!("retired source activated")
            };
            assert_eq!(error.to_string(), "Factory session source retired");
            assert!(turn.started.as_ref().unwrap().result.borrow().is_none());
            let termination = turn.termination.borrow().clone().unwrap();
            assert!(termination.await);
            assert!(process.exited.borrow().is_some());
            runtime.0.exits.assert_clear(&id).unwrap();

            assert!(!runtime.abort(&id).await.unwrap());
            runtime.route_event(&old, &turn, &row).await.unwrap();
            assert_eq!(callback.get(), 0);
            assert!(old.sources.borrow().is_empty());
            assert!(turn.process.borrow().is_none());
            drop((old, turn, process, stdin, callback));
            assert!(weak_callback.upgrade().is_none());
            assert!(weak_process.upgrade().is_none());

            assert_eq!(runtime.0.sessions.borrow().len(), 1);
            assert_eq!(peer.sources.borrow().len(), 1);
            assert!(peer_process.exited.borrow().is_none());
            runtime.route_event(&peer, &peer_turn, &row).await.unwrap();
            assert_eq!(fixture.events.borrow().len(), round);
        }
        runtime.release_session(CHAT, Some("peer"));
        let termination = peer_turn.termination.borrow().clone().unwrap();
        assert!(termination.await);
        assert!(peer_process.exited.borrow().is_some());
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
            let images = tempfile::tempdir_in(fixture.root.path()).unwrap();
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
