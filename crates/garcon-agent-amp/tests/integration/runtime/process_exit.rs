use std::{future::Future, pin::pin};

use garcon_agents_common::shared::idle_session_purger::{
    DEFAULT_IDLE_SESSION_MAX_AGE_MS, DEFAULT_IDLE_SESSION_PURGE_INTERVAL_MS,
};

use super::*;

const TIMINGS: TerminationTimings = TerminationTimings {
    term_ms: 5_000,
    kill_ms: 1_000,
};

struct Runtime {
    root: tempfile::TempDir,
    amp: AmpCliRuntime,
    clock: Rc<ManualClock>,
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
}

impl Runtime {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let host = conformance_host("amp", root.path()).unwrap();
        let clock = Rc::new(ManualClock::new(0));
        let amp = AmpCliRuntime::new(
            AmpProtocol::new(config(root.path())),
            host.logger,
            clock.clone(),
            TIMINGS,
        );
        Self {
            root,
            amp,
            clock,
            events: Rc::default(),
        }
    }

    fn request(&self, prompt: &str) -> CliResumeRequest {
        CliResumeRequest {
            start: request(self.root.path(), prompt, self.events.clone(), Rc::default()),
            agent_session_id: ID.to_owned(),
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
        let amp = self.amp.clone();
        tokio::task::spawn_local(async move { amp.run_turn(request).await })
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
                amp: runtime,
                clock,
                ..
            } = &fixture;
            let request = |chat: &str, command, terminal| {
                let mut start = request(root.path(), command, Rc::default(), terminal);
                start.execution.chat_id = chat.to_owned();
                start
            };
            let ended = Rc::new(Notify::new());
            let published = Rc::new(Notify::new());
            let mut peer = request("peer-chat", "release-peer", Rc::default());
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
            let activation = Rc::new(RefCell::new(Vec::new()));
            let mut start = request("owner-chat", "release-idle", ended.clone());
            start.on_session_activated = Some(Rc::new({
                let activation = activation.clone();
                move |session| {
                    activation
                        .borrow_mut()
                        .push(session.agent_session_id.clone());
                    Ok(())
                }
            }));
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
                            agent_session_id: SIBLING_ID.into(),
                            start: peer,
                        })
                        .await
                        .unwrap();
                });
                wait_for_marker(root.path(), &format!("ready-{SIBLING_ID}")).await;
                (started.agent_session_id, peer)
            })
            .await
            .unwrap();
            let reuse = |chat| CliResumeRequest {
                agent_session_id: id.clone(),
                start: request(chat, "fence-next", Rc::default()),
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
                assert_eq!(runtime.running_sessions()[0].agent_session_id, SIBLING_ID);
                assert!(!root.path().join(format!("retired-{SIBLING_ID}")).exists());
                fixture.mark(&format!("peer-output-{SIBLING_ID}")).await;
                published.notified().await;
                runtime.shutdown().await.unwrap();
                wait_for_marker(root.path(), &format!("retired-{SIBLING_ID}")).await;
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
            let mut abort = pin!(runtime.amp.abort(ID));
            if release {
                runtime.amp.release_session("synthetic-chat", Some(ID));
            } else {
                assert!(futures::poll!(abort.as_mut()).is_pending());
            }
            runtime.seen("term-seen").await;
            let mut next = pin!(runtime.amp.run_turn(runtime.request("fence-next")));
            assert!(futures::poll!(next.as_mut()).is_pending());
            runtime.assert_not_seen("next-ready");
            assert!(
                !running.is_finished(),
                "stdout EOF must not settle a running child"
            );
            assert_eq!(
                runtime.end_events(),
                0,
                "a retired child cannot end another turn"
            );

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
                runtime.amp.release_session("synthetic-chat", Some(ID));
                assert!(runtime.amp.running_sessions().is_empty());
            }
            let mut stop = pin!(runtime.amp.shutdown());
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
async fn shutdown_joins_thread_creation_without_activating_or_launching_a_turn() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("hold-thread-creation").await;
        let activated = Rc::new(Cell::new(false));
        let mut request = runtime.request("must not launch").start;
        request.on_session_activated = Some(Rc::new({
            let activated = activated.clone();
            move |_| {
                activated.set(true);
                Ok(())
            }
        }));
        let start = tokio::task::spawn_local({
            let amp = runtime.amp.clone();
            async move { amp.start_session(request).await }
        });
        runtime.seen("thread-creation-entered").await;
        assert!(runtime.amp.running_sessions().is_empty());

        let mut stop = pin!(runtime.amp.shutdown());
        assert!(futures::poll!(&mut stop).is_pending());
        timeout(
            Duration::from_secs(3),
            runtime.seen("thread-creation-term-seen"),
        )
        .await
        .expect("shutdown did not signal the thread-creation child");
        runtime.assert_not_seen("thread-journal");
        assert!(
            futures::poll!(&mut stop).is_pending(),
            "shutdown returned while thread creation could still write"
        );
        runtime.mark("allow-thread-creation").await;
        stop.await.unwrap();
        assert!(runtime.root.path().join("thread-journal").exists());
        let Err(error) = start.await.unwrap() else {
            panic!("a stopped Amp runtime accepted the old start");
        };
        assert_eq!(error.to_string(), "Amp runtime has shut down");
        assert!(!activated.get());
        runtime.assert_not_seen("turn-launched");
        assert!(runtime.events.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn cancels_a_resume_waiting_for_termination_without_spawning() {
    scenario(async {
        let runtime = Runtime::new();
        let running = runtime.begin(runtime.request("hold-exit"));
        runtime.seen("first-ready").await;
        let mut abort = pin!(runtime.amp.abort(ID));
        assert!(futures::poll!(abort.as_mut()).is_pending());
        runtime.seen("term-seen").await;

        let admission = Rc::new(Admission {
            reason: Some("cancelled admission"),
            ..Default::default()
        });
        let mut next = runtime.request("fence-next");
        next.start.execution.admission = Some(admission.clone());
        let mut next = pin!(runtime.amp.run_turn(next));
        assert!(futures::poll!(next.as_mut()).is_pending());
        admission.signal.cancel();
        assert_eq!(next.await.unwrap_err().to_string(), "cancelled admission");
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
        let admission = Rc::new(Admission {
            hold: Some(Default::default()),
            ..Default::default()
        });
        let mut first = runtime.request("hold-exit");
        first.start.execution.admission = Some(admission.clone());
        let running = runtime.begin(first);
        let (entered, release) = admission.hold.as_ref().unwrap();
        entered.notified().await;
        assert!(
            runtime
                .amp
                .run_turn(runtime.request("fence-next"))
                .await
                .unwrap_err()
                .to_string()
                .contains("already running")
        );
        release.notify_one();
        runtime.seen("first-ready").await;
        runtime.assert_not_seen("next-ready");
        let mut abort = pin!(runtime.amp.abort(ID));
        assert!(futures::poll!(abort.as_mut()).is_pending());
        runtime.seen("term-seen").await;
        runtime.mark("allow-exit").await;
        assert!(abort.await.unwrap());
        running.await.unwrap().unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_rejected_stdin_write_fails_launch_and_fences_the_child_until_exit() {
    scenario(async {
        let runtime = Runtime::new();
        runtime.mark("fence-rejected-write").await;
        let failure = runtime
            .amp
            .run_turn(runtime.request(&"x".repeat(4 * 1024 * 1024)))
            .await
            .unwrap_err();
        assert!(
            failure.to_string().starts_with("Amp spawn failed: "),
            "{failure}"
        );
        assert!(
            has_node_error_code(ErrorInput::Error(failure.source().unwrap()), "EPIPE"),
            "{failure}"
        );
        runtime.seen("term-seen").await;
        fs::remove_file(runtime.root.path().join("fence-rejected-write"))
            .await
            .unwrap();
        let mut next = pin!(runtime.amp.run_turn(runtime.request("fence-next")));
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
            .amp
            .run_turn(runtime.request(&"x".repeat(4 * 1024 * 1024)))
            .await
            .unwrap_err();
        let expected = "Amp spawn failed: Amp process exited while receiving its prompt (code 3)";
        assert_eq!(error.to_string(), expected);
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
        runtime.mark("drain-blocked-input").await;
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
        runtime.seen("input-terminated").await;
        assert!(
            !launch.is_finished(),
            "the pending write still owns the launch"
        );
        runtime.mark("exit-blocked-input").await;
        assert_eq!(
            launch.await.unwrap().unwrap_err().to_string(),
            "cancelled pending write"
        );
        while !runtime.amp.running_sessions().is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(runtime.events.borrow().is_empty());
    })
    .await;
}
