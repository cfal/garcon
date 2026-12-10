use std::{future::Future, pin::pin};

use garcon_agent_factory::factory_cli::FactoryRuntimeOptions;
use garcon_agents_common::{
    lifecycle::process_exit_fence::TerminationTimings,
    shared::idle_session_purger::{
        DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS,
    },
};
use tokio::fs;

use super::*;

struct Runtime {
    root: tempfile::TempDir,
    factory: FactoryCliRuntime,
    clock: Rc<ManualClock>,
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
}

impl Runtime {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let host = conformance_host("factory", root.path()).unwrap();
        let config = Rc::new(create_factory_config(Rc::new(install_fixture(root.path()))));
        let clock = Rc::new(ManualClock::new(0));
        let models = Rc::new(FactoryModelCatalogService::new(
            config.clone(),
            clock.clone(),
        ));
        let factory = factory_cli_runtime(
            config,
            host.logger,
            models,
            clock.clone(),
            FactoryRuntimeOptions {
                termination_timings: TerminationTimings {
                    term_ms: 5_000,
                    kill_ms: 1_000,
                },
                ..Default::default()
            },
        );
        Self {
            root,
            factory,
            clock,
            events: Rc::default(),
        }
    }

    fn request(&self, prompt: &str) -> CliResumeRequest {
        CliResumeRequest {
            start: request(
                self.root.path(),
                prompt,
                "synthetic-chat",
                self.events.clone(),
            ),
            agent_session_id: "synthetic".to_owned(),
        }
    }

    async fn mark(&self, name: &str) {
        fs::write(self.root.path().join(name), "").await.unwrap();
    }

    async fn seen(&self, name: &str) {
        wait_for_marker(self.root.path(), name).await;
    }

    fn assert_not_seen(&self, name: &str) {
        assert!(!self.root.path().join(name).exists(), "{name}");
    }

    fn end_events(&self) -> usize {
        self.events
            .borrow()
            .iter()
            .filter(|event| matches!(event, AgentRuntimeEvent::RunEnded { .. }))
            .count()
    }

    fn begin(&self, request: CliResumeRequest) -> tokio::task::JoinHandle<ExecutorResult<()>> {
        let factory = self.factory.clone();
        tokio::task::spawn_local(async move { factory.run_turn(request).await })
    }
}

async fn scenario(test: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(12), test))
        .await
        .unwrap();
}

#[tokio::test]
async fn public_lifecycle_purges_idle_sources_and_shuts_down_the_live_peer() {
    LocalSet::new()
        .run_until(async {
            let fixture = Runtime::new();
            let Runtime {
                root,
                factory: runtime,
                clock,
                ..
            } = &fixture;
            let ended = Rc::new(Notify::new());
            let activation = Rc::new(RefCell::new(Vec::new()));
            let mut start = request(root.path(), "release-idle", "owner-chat", Rc::default());
            start.on_session_activated = Some(Rc::new({
                let activation = activation.clone();
                move |session| {
                    activation
                        .borrow_mut()
                        .push(session.agent_session_id.clone());
                    Ok(())
                }
            }));
            start.execution.operation.publish = Rc::new({
                let ended = ended.clone();
                move |event| {
                    if matches!(event, AgentRuntimeEvent::RunEnded { .. }) {
                        ended.notify_one();
                    }
                }
            });
            let published = Rc::new(Notify::new());
            let mut peer = request(root.path(), "release-peer", "peer-chat", Rc::default());
            peer.execution.operation.publish = Rc::new({
                let published = published.clone();
                move |event| {
                    if let AgentRuntimeEvent::Rows { rows } = event
                        && rows.iter().any(|row| {
                            matches!(&row.message, ChatMessage::Assistant(message)
                            if message.content == "live peer output")
                        })
                    {
                        published.notify_one();
                    }
                }
            });
            let (id, peer) = timeout(Duration::from_secs(10), async {
                let started = runtime.start_session(start).await.unwrap();
                ended.notified().await;
                assert_eq!(
                    activation.borrow().as_slice(),
                    std::slice::from_ref(&started.agent_session_id)
                );
                let runtime = runtime.clone();
                let peer = tokio::task::spawn_local(async move {
                    runtime
                        .run_turn(CliResumeRequest {
                            agent_session_id: "peer".into(),
                            start: peer,
                        })
                        .await
                        .unwrap();
                });
                wait_for_marker(root.path(), "ready-peer").await;
                (started.agent_session_id, peer)
            })
            .await
            .unwrap();
            let reuse = |chat| CliResumeRequest {
                agent_session_id: id.clone(),
                start: request(root.path(), "fence-next", chat, Rc::default()),
            };
            tokio::time::pause();
            let tick = Duration::from_millis(DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS + 1);
            runtime.start_purge_timer();
            clock.set(DEFAULT_IDLE_SESSION_MAX_AGE_MS - 1);
            tokio::time::advance(tick).await;
            tokio::task::yield_now().await;
            assert_eq!(
                runtime
                    .run_turn(reuse("replacement-chat"))
                    .await
                    .unwrap_err()
                    .to_string(),
                "Chat ID mismatch"
            );
            clock.advance(1);
            tokio::time::advance(tick).await;
            tokio::task::yield_now().await;
            tokio::time::resume();

            timeout(Duration::from_secs(10), async {
                wait_for_marker(root.path(), &format!("retired-{id}")).await;
                runtime.run_turn(reuse("replacement-chat")).await.unwrap();
                assert!(root.path().join("next-ready").exists());
                runtime.release_session("owner-chat", Some(&id));
                assert_eq!(
                    runtime
                        .run_turn(reuse("owner-chat"))
                        .await
                        .unwrap_err()
                        .to_string(),
                    "Chat ID mismatch"
                );
                assert_eq!(runtime.running_sessions()[0].agent_session_id, "peer");
                assert!(!root.path().join("retired-peer").exists());
                fixture.mark("peer-output-peer").await;
                published.notified().await;
                runtime.shutdown().await.unwrap();
                wait_for_marker(root.path(), "retired-peer").await;
                peer.await.unwrap();
                assert!(runtime.running_sessions().is_empty());
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn fences_another_turn_until_exit_independent_of_stdout_eof() {
    for release in [false, true] {
        scenario(async move {
            let runtime = Runtime::new();
            let running = runtime.begin(runtime.request("hold-exit"));
            runtime.seen("first-ready").await;
            let mut abort = pin!(runtime.factory.abort("synthetic"));
            if release {
                runtime
                    .factory
                    .release_session("synthetic-chat", Some("synthetic"));
            } else {
                assert!(futures::poll!(abort.as_mut()).is_pending());
            }
            runtime.seen("term-seen").await;
            let mut next = pin!(runtime.factory.run_turn(runtime.request("fence-next")));
            assert!(futures::poll!(next.as_mut()).is_pending());
            runtime.assert_not_seen("next-ready");
            assert!(
                !running.is_finished(),
                "stdout EOF must not settle a running child"
            );
            assert_eq!(runtime.end_events(), 0);
            runtime.mark("allow-exit").await;
            if !release {
                assert!(abort.await.unwrap());
            }
            running.await.unwrap().unwrap();
            next.await.unwrap();
            runtime.seen("next-ready").await;
            assert_eq!(runtime.end_events(), 1);
        })
        .await;
    }
}

#[tokio::test]
async fn shutdown_joins_current_and_previously_retired_native_writers() {
    for released in [false, true] {
        scenario(async move {
            let runtime = Runtime::new();
            let running = runtime.begin(runtime.request("hold-exit"));
            runtime.seen("first-ready").await;
            if released {
                runtime
                    .factory
                    .release_session("synthetic-chat", Some("synthetic"));
                assert!(runtime.factory.running_sessions().is_empty());
            }
            let mut stop = pin!(runtime.factory.shutdown());
            let waited = futures::poll!(&mut stop).is_pending();
            runtime.seen("term-seen").await;
            runtime.assert_not_seen("exit-journal");
            runtime.mark("allow-exit").await;
            if waited {
                stop.await.unwrap();
                assert!(runtime.root.path().join("exit-journal").exists());
            }
            running.await.unwrap().unwrap();
            assert!(
                waited,
                "shutdown returned while the child could still write"
            );
        })
        .await;
    }
}

#[tokio::test]
async fn shutdown_retires_the_provisional_source_before_it_can_activate() {
    scenario(async {
        let runtime = Runtime::new();
        let activated = Rc::new(Cell::new(false));
        let mut request = runtime.request("hold-before-init").start;
        request.on_session_activated = Some(Rc::new({
            let activated = activated.clone();
            move |_| {
                activated.set(true);
                Ok(())
            }
        }));
        let start = tokio::task::spawn_local({
            let factory = runtime.factory.clone();
            async move { factory.start_session(request).await }
        });
        runtime.seen("provisional-ready").await;
        assert!(runtime.factory.running_sessions().is_empty());
        let mut stop = pin!(runtime.factory.shutdown());
        let waited = futures::poll!(&mut stop).is_pending();
        let terminated = timeout(Duration::from_secs(2), runtime.seen("provisional-term"))
            .await
            .is_ok();
        runtime.assert_not_seen("provisional-journal");
        runtime.mark("allow-exit").await;
        if waited {
            stop.await.unwrap();
            assert!(runtime.root.path().join("provisional-journal").exists());
        }
        let result = start.await.unwrap();
        assert!(
            terminated,
            "shutdown did not signal the provisional Factory source"
        );
        assert!(
            waited,
            "shutdown returned while the provisional child could still write"
        );
        let Err(error) = result else {
            panic!("Factory accepted the retired provisional start");
        };
        assert_eq!(error.to_string(), "Factory session source retired");
        assert!(!activated.get());
        assert!(runtime.events.borrow().is_empty());
        assert!(runtime.factory.running_sessions().is_empty());
    })
    .await;
}

#[tokio::test]
async fn cancels_a_resume_waiting_for_termination_without_spawning() {
    scenario(async {
        let runtime = Runtime::new();
        let running = runtime.begin(runtime.request("hold-exit"));
        runtime.seen("first-ready").await;
        let mut abort = pin!(runtime.factory.abort("synthetic"));
        assert!(futures::poll!(abort.as_mut()).is_pending());
        runtime.seen("term-seen").await;

        let admission = Rc::new(Admission {
            reason: Some("cancelled admission"),
            ..Default::default()
        });
        let mut next = runtime.request("fence-next");
        next.start.execution.admission = Some(admission.clone());
        let mut next = pin!(runtime.factory.run_turn(next));
        assert!(futures::poll!(next.as_mut()).is_pending());
        admission.signal.cancel();
        assert_eq!(next.await.unwrap_err().to_string(), "cancelled admission");
        assert!(!admission.marked.get());
        runtime.assert_not_seen("next-ready");
        assert!(!running.is_finished());
        runtime.mark("allow-exit").await;
        assert!(abort.await.unwrap());
        running.await.unwrap().unwrap();
    })
    .await;
}

#[tokio::test]
async fn claims_one_session_when_two_resumes_finish_preparation_together() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("hold-catalog").await;
        let first_admission = Rc::new(Admission::default());
        let second_admission = Rc::new(Admission::default());
        let mut first = runtime.request("hold-exit");
        let mut second = runtime.request("hold-exit");
        first.start.execution.model = HOSTED_MODEL.to_owned();
        second.start.execution.model = HOSTED_MODEL.to_owned();
        first.start.execution.admission = Some(first_admission.clone());
        second.start.execution.admission = Some(second_admission.clone());
        let mut first = pin!(runtime.factory.run_turn(first));
        let mut second = pin!(runtime.factory.run_turn(second));
        assert!(futures::poll!(first.as_mut()).is_pending());
        assert!(futures::poll!(second.as_mut()).is_pending());
        runtime.seen("catalog-entered").await;
        assert!(!first_admission.marked.get());
        assert!(!second_admission.marked.get());
        runtime.mark("catalog-release").await;
        let (first_rejected, result) = tokio::select! {
            result = &mut first => (true, result),
            result = &mut second => (false, result),
        };
        let error = result.unwrap_err();
        assert!(error.to_string().contains("already running"), "{error}");
        assert_eq!(first_admission.marked.get(), !first_rejected);
        assert_eq!(second_admission.marked.get(), first_rejected);
        let stop = async {
            runtime.seen("first-ready").await;
            let mut abort = pin!(runtime.factory.abort("synthetic"));
            assert!(futures::poll!(abort.as_mut()).is_pending());
            runtime.seen("term-seen").await;
            runtime.mark("allow-exit").await;
            assert!(abort.await.unwrap());
        };
        let (running, ()) = if first_rejected {
            tokio::join!(second, stop)
        } else {
            tokio::join!(first, stop)
        };
        running.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_rejected_stdin_write_fails_launch_and_fences_the_child_until_exit() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("fence-rejected-write").await;
        let error = runtime
            .factory
            .run_turn(runtime.request(&"x".repeat(4 * 1024 * 1024)))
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
        runtime.seen("term-seen").await;
        fs::remove_file(runtime.root.path().join("fence-rejected-write"))
            .await
            .unwrap();
        let mut next = pin!(runtime.factory.run_turn(runtime.request("fence-next")));
        assert!(futures::poll!(next.as_mut()).is_pending());
        runtime.assert_not_seen("next-ready");
        runtime.mark("allow-exit").await;
        next.await.unwrap();
        runtime.seen("next-ready").await;
    })
    .await;
}

#[tokio::test]
async fn an_exited_child_retains_its_exit_diagnostic_when_the_launch_write_rejects() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("exit-before-reading").await;
        let error = runtime
            .factory
            .run_turn(runtime.request(&"x".repeat(4 * 1024 * 1024)))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Factory spawn failed: Factory process exited while receiving its prompt (code 3)"
        );
        assert!(has_node_error_code(
            ErrorInput::Error(error.source().unwrap().source().unwrap()),
            "EPIPE"
        ));
        assert!(
            !runtime
                .events
                .borrow()
                .iter()
                .any(|event| matches!(event, AgentRuntimeEvent::RunEnded { .. }))
        );
    })
    .await;
}

#[tokio::test]
async fn admission_cancellation_terminates_a_child_with_a_pending_launch_write() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("block-input").await;
        let admission = Rc::new(Admission {
            reason: Some("cancelled pending write"),
            ..Default::default()
        });
        let mut start = runtime.request(&"x".repeat(4 * 1024 * 1024));
        start.start.execution.admission = Some(admission.clone());
        let launch = runtime.begin(start);
        runtime.seen("input-blocked").await;
        assert!(!launch.is_finished());
        admission.signal.cancel();
        runtime.seen("term-seen").await;
        assert!(
            !launch.is_finished(),
            "the pending write still owns the launch"
        );
        runtime.mark("allow-read").await;
        assert_eq!(
            launch.await.unwrap().unwrap_err().to_string(),
            "cancelled pending write"
        );
        while !runtime.factory.running_sessions().is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(runtime.events.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_session_retired_during_the_prompt_write_fails_the_launch() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("block-input").await;
        let launch = runtime.begin(runtime.request(&"x".repeat(4 * 1024 * 1024)));
        runtime.seen("input-blocked").await;
        runtime
            .factory
            .release_session("synthetic-chat", Some("synthetic"));
        runtime.seen("term-seen").await;
        runtime.mark("allow-read").await;
        assert_eq!(
            launch.await.unwrap().unwrap_err().to_string(),
            "Factory spawn failed: Factory session was retired before launch"
        );
    })
    .await;
}

#[tokio::test]
async fn admission_cancellation_during_a_start_write_publishes_no_failure() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("block-input").await;
        let admission = Rc::new(Admission {
            reason: Some("cancelled pending write"),
            ..Default::default()
        });
        let mut start = runtime.request(&"x".repeat(4 * 1024 * 1024)).start;
        start.execution.admission = Some(admission.clone());
        let factory = runtime.factory.clone();
        let starting = tokio::task::spawn_local(async move { factory.start_session(start).await });
        runtime.seen("input-blocked").await;
        admission.signal.cancel();
        runtime.seen("term-seen").await;
        runtime.mark("allow-read").await;
        let Err(error) = starting.await.unwrap() else {
            panic!("a cancelled start succeeded");
        };
        assert_eq!(error.to_string(), "cancelled pending write");
        while !runtime.factory.running_sessions().is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(runtime.events.borrow().is_empty());
    })
    .await;
}
