use std::{future::Future, pin::pin};

use super::*;

const TIMINGS: TerminationTimings = TerminationTimings {
    term_ms: 5_000,
    kill_ms: 1_000,
};

struct Runtime {
    root: tempfile::TempDir,
    amp: AmpCliRuntime,
    events: Rc<RefCell<Vec<AgentRuntimeEvent>>>,
}

impl Runtime {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let host = conformance_host("amp", root.path()).unwrap();
        let amp = AmpCliRuntime::new(
            config(root.path()),
            host.logger,
            Rc::new(ManualClock::new(0)),
            TIMINGS,
        );
        Self {
            root,
            amp,
            events: Rc::default(),
        }
    }

    fn request(&self, prompt: &str) -> AmpResumeRequest {
        AmpResumeRequest {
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

    fn begin(&self, request: AmpResumeRequest) -> tokio::task::JoinHandle<ExecutorResult<()>> {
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
            has_node_error_code(ErrorInput::Error(failure.as_ref()), "EPIPE"),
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
        let expected = "Amp process exited while receiving its prompt (code 3)";
        assert_eq!(error.to_string(), expected);
        assert!(has_node_error_code(
            ErrorInput::Error(error.source().unwrap()),
            "EPIPE"
        ));
        assert!(runtime.events.borrow().iter().any(|event| matches!(event,
            AgentRuntimeEvent::RunEnded {
                outcome: ProviderRunOutcome::Failed { error: Some(error) }, ..
            } if error.message.as_deref().is_some_and(|message| message.contains(expected)))));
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
