use std::{
    cell::Cell,
    future::{Future, pending},
    path::Path,
};

use futures::FutureExt;
use garcon_agents_common::{
    cli_turn::request::OnSessionActivated,
    execution::runtime_events::{AgentRuntimeEvent, AgentRuntimeOperation},
};
use garcon_interface::host::AgentEnvironmentReader;
use garcon_js::ManualClock;
use garcon_test_doubles::conformance_host;
use tokio::{
    sync::{Notify, oneshot},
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
        let runtime = factory_cli_runtime(config, host.logger, models, clock, options);
        Self {
            root,
            runtime,
            events: Rc::default(),
            ended: Rc::default(),
        }
    }

    fn request(&self, prompt: &str) -> CliStartRequest {
        CliStartRequest {
            command: prompt.into(),
            attachments: Vec::new(),
            on_session_activated: None,
            execution: CliExecutionRequest {
                chat_id: CHAT.into(),
                project_path: self.root.path().to_str().unwrap().into(),
                model: String::new(),
                permission_mode: PermissionMode::Default,
                thinking_mode: ThinkingMode::None,
                admission: None,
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
        self.runtime
            .protocol()
            .test_path_lookup
            .replace(Some(lookup));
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
async fn shutdown_removes_the_images_of_a_retired_turn() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions::default());
        let runtime = &fixture.runtime;
        let images = PrivateTempDir::create_in(
            "test-images-",
            fixture.root.path(),
            Some(&runtime.protocol().image_directories),
        )
        .await
        .unwrap();
        let path = images.path().to_owned();
        fs::write(path.join("image.png"), "synthetic")
            .await
            .unwrap();
        let session = runtime.new_session(ID, CHAT);
        let turn = runtime.new_turn(
            fixture.request("lost").execution.operation,
            FactoryTurn {
                cleanup: RefCell::new(Some(images)),
            },
            None,
        );
        session.activate(turn.clone());
        runtime.insert_session(ID.into(), session);

        timeout(Duration::from_secs(2), runtime.shutdown())
            .await
            .expect("Factory shutdown waited for images owned by a retired turn")
            .unwrap();
        assert!(turn.is_completed());
        assert!(!fs::try_exists(path).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn releases_the_activation_callback_of_a_retired_start() {
    scenario(async {
        let fixture = Fixture::new(FactoryRuntimeOptions::default());
        let runtime = &fixture.runtime;
        let published = Rc::new(Cell::new(0));
        let mut start = fixture.request("release-active");
        start.execution.operation = AgentRuntimeOperation {
            run_id: "retired".into(),
            publish: Rc::new({
                let published = published.clone();
                move |_| published.set(published.get() + 1)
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
        let session = runtime.session(&id).unwrap();
        let turn = session.active_turn().unwrap();
        let weak_turn = Rc::downgrade(&turn);
        assert_eq!(activated.get(), 1);
        assert!(weak_activation.upgrade().is_some());
        assert!(!turn.pending_start().unwrap().is_pending());

        let before = published.get();
        runtime.release_session(CHAT, Some(&id));
        turn.completed().await;
        let row = json!({"type":"message","role":"assistant","text":"synthetic row"});
        route_event(runtime, &session, &turn, &row).await.unwrap();
        assert_eq!(activated.get(), 1);
        assert_eq!(published.get(), before);
        drop((session, turn));
        while weak_turn.strong_count() != 0 {
            sleep(Duration::from_millis(1)).await;
        }
        assert!(
            weak_activation.upgrade().is_none(),
            "Factory activation callback survived retirement"
        );
    })
    .await;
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

#[test]
fn submits_attachment_removal_before_turn_completion_returns() {
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(LocalSet::new().run_until(async {
            let fixture = Fixture::new(FactoryRuntimeOptions::default());
            let runtime = &fixture.runtime;
            let session = runtime.new_session(ID, CHAT);
            let images = PrivateTempDir::create_in(
                "test-images-",
                fixture.root.path(),
                Some(&runtime.protocol().image_directories),
            )
            .await
            .unwrap();
            std::fs::write(images.path().join("image.png"), "synthetic").unwrap();
            let path = images.path().to_path_buf();
            let turn = runtime.new_turn(
                fixture.request("prior").execution.operation,
                FactoryTurn {
                    cleanup: RefCell::new(Some(images)),
                },
                None,
            );
            session.activate(turn.clone());
            runtime.insert_session(ID.into(), session.clone());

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
        run_factory_exec(
            &["exec".to_owned()],
            "synthetic prompt",
            &config,
            false,
            &garcon_contract::provider_proxy::ProviderProxyPolicy::Inherit,
        ),
    )
    .await
    .expect("a grandchild held the Factory output open")
    .unwrap();
    assert_eq!(output, "done");
    grandchild.assert_gone().await;
}
