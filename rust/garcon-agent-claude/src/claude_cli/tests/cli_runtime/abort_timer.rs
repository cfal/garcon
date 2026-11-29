use super::*;

use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use std::{cell::Cell, time::Duration};
use tokio_util::sync::CancellationToken;

#[tokio::test(start_paused = true)]
async fn rolls_back_a_synchronous_resume_spawn_failure_so_the_session_can_retry() {
    let spawner = Spawner::shared();
    let fake = FakeClaude::new();
    spawner.fails_next("synthetic spawn failure");
    spawner.then(fake.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    let failed = Events::default();
    let recovered = Events::default();
    run(spawner.clone(), async {
        let error = runtime
            .run_claude_turn(resume_request(
                SESSION,
                failed.operation("run-failed-start"),
            ))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("synthetic spawn failure"),
            "{error}"
        );
        assert!(!running(&runtime, SESSION));
        assert!(failed.terminal().is_empty());
        assert!(failed.messages().is_empty());

        let retried = resume(
            &runtime,
            resume_request(SESSION, recovered.operation("run-retry")),
        );
        enqueue_result(&fake).await;
        retried.await.unwrap().unwrap();
        assert_eq!(spawner.count(), 2);
        assert_eq!(
            recovered.terminal(),
            [("run-retry".into(), Outcome::Finished(Some("done".into())))]
        );
        runtime.shutdown().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_an_active_interrupt_on_name() {
    for expected in [
        "interrupt stdin failed",
        "stdout reader failed",
        "stdout ended during an active turn",
    ] {
        let fixture = fixture();
        run(fixture.spawner.clone(), async {
            let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
            enqueue_input_started(&fixture.fake).await;
            if expected == "interrupt stdin failed" {
                fixture.fake.rejects_writes_of("interrupt");
            }
            let stopped = abort(&fixture.runtime, SESSION);
            if expected != "interrupt stdin failed" {
                wait_for_interrupt(&fixture.fake).await;
                if expected == "stdout reader failed" {
                    fixture.fake.fail_stdout(expected);
                } else {
                    fixture.fake.close_stdout();
                }
            }
            let error = stopped.await.unwrap().unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            turn.await.unwrap().unwrap();
            assert!(!running(&fixture.runtime, SESSION));
            fixture.runtime.shutdown().await;
        })
        .await;
    }
}

async fn wait_for_interrupt(fake: &FakeClaude) -> serde_json::Value {
    until(|| {
        fake.writes()
            .iter()
            .any(|frame| frame["request"]["subtype"] == "interrupt")
    })
    .await;
    fake.latest_interrupt()
}

fn reply_to_interrupt(fake: &FakeClaude, request: serde_json::Value, receipt: serde_json::Value) {
    fake.push(json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request["request_id"], "response": receipt},
    }));
}

struct PromptWriteFailure {
    signal: CancellationToken,
    fake: Rc<FakeClaude>,
    starts: Cell<u8>,
}

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for PromptWriteFailure {
    fn signal(&self) -> &CancellationToken {
        &self.signal
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        self.starts.set(self.starts.get() + 1);
        self.fake.fails_next_write("synthetic prompt write failure");
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn records_provider_ownership_before_killing_a_process_whose_prompt_write_fails() {
    let fixture = fixture();
    let admission = Rc::new(PromptWriteFailure {
        signal: CancellationToken::new(),
        fake: fixture.fake.clone(),
        starts: Cell::new(0),
    });
    run(fixture.spawner.clone(), async {
        let mut request = resume_request(SESSION, quiet());
        request.execution.execution_admission = Some(admission.clone());
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            fixture.runtime.run_claude_turn(request),
        )
        .await
        .expect("prompt write did not fail after admission");
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("synthetic prompt write failure"),
            "{error}"
        );
        assert_eq!(admission.starts.get(), 1);
        assert_eq!(fixture.fake.end_count(), 1);
        assert!(!running(&fixture.runtime, SESSION));
        fixture.runtime.shutdown().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn settles_a_pre_start_abort_from_the_interrupt_cancellation_receipt() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-pre-start")),
        );
        let input = fixture.fake.wait_for_written_user_message().await;
        let stopped = abort(&fixture.runtime, SESSION);
        let interrupt = wait_for_interrupt(&fixture.fake).await;
        reply_to_interrupt(
            &fixture.fake,
            interrupt,
            json!({"cancelled": [input["uuid"]], "still_queued": []}),
        );
        assert!(stopped.await.unwrap().unwrap());
        turn.await.unwrap().unwrap();
        assert!(published.failures().is_empty());
        assert_eq!(published.terminal().len(), 1);
        assert!(!fixture.fake.killed());
        fixture.runtime.shutdown().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn reports_a_submitted_input_that_remains_queued_as_an_unacknowledged_interrupt() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-queued")),
        );
        let input = fixture.fake.wait_for_written_user_message().await;
        let stopped = abort(&fixture.runtime, SESSION);
        let interrupt = wait_for_interrupt(&fixture.fake).await;
        reply_to_interrupt(
            &fixture.fake,
            interrupt,
            json!({"cancelled": [], "still_queued": [input["uuid"]]}),
        );
        assert!(!stopped.await.unwrap().unwrap());
        tokio::time::advance(Duration::from_secs(5)).await;
        enqueue_result(&fixture.fake).await;
        turn.await.unwrap().unwrap();
        assert_eq!(
            published.terminal(),
            [("run-queued".into(), Outcome::Finished(Some("done".into())))]
        );
        assert!(!fixture.fake.killed());
        fixture.runtime.shutdown().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn retires_the_process_immediately_when_the_interrupt_control_fails() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-control-failure")));
        enqueue_input_started(&fixture.fake).await;
        let stopped = abort(&fixture.runtime, SESSION);
        let interrupt = wait_for_interrupt(&fixture.fake).await;
        fixture.fake.push(json!({"type":"control_response","response":{
            "subtype":"error", "request_id":interrupt["request_id"], "error":"interrupt unavailable",
        }}));
        let error = stopped.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("interrupt unavailable"), "{error}");
        turn.await.unwrap().unwrap();
        assert!(fixture.fake.killed());
        assert_eq!(published.failures(), ["Claude CLI interrupt request failed."]);
        fixture.runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn rejects_the_interrupt_and_reports_a_genuine_crash_during_the_abort_window() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-crash")),
        );
        fixture.fake.wait_for_written_user_message().await;
        let stopped = abort(&fixture.runtime, SESSION);
        wait_for_interrupt(&fixture.fake).await;
        fixture.fake.crash(137);

        let error = stopped.await.unwrap().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Claude CLI process exited with code 137"),
            "{error}"
        );
        turn.await.unwrap().unwrap();
        assert_eq!(
            published.failures(),
            ["Claude CLI process exited with code 137"]
        );
        assert!(!fixture.fake.killed());
        fixture.runtime.shutdown().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn retires_a_replaced_session_before_the_replacement_version_probe_resolves() {
    let spawner = Spawner::shared();
    let first = FakeClaude::new();
    let replacement = FakeClaude::new();
    spawner.then(first.clone()).then(replacement.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    let published = Events::default();
    run(spawner.clone(), async {
        let initial = start(&runtime, start_request(SESSION, quiet()));
        enqueue_input_started(&first).await;
        let stopped = abort(&runtime, SESSION);
        let interrupt = wait_for_interrupt(&first).await;
        first.push(json!({"type":"control_response","response":{
            "subtype":"success","request_id":interrupt["request_id"],"response":{"cancelled":[],"still_queued":[]},
        }}));
        assert!(stopped.await.unwrap().unwrap());

        runtime.version_probe.invalidate();
        let probe = spawner.holds_version_probe();
        let next = start(&runtime, start_request(SESSION, published.operation("run-replacement")));
        until(|| initial.is_finished()).await;
        initial.await.unwrap().unwrap();
        assert_eq!(first.end_count(), 1);
        assert_eq!(spawner.count(), 1);
        assert!(published.messages().is_empty());
        assert!(published.terminal().is_empty());

        probe.push_raw("2.1.238 (Claude Code)\n");
        probe.exit(0);
        let input = enqueue_input_started(&replacement).await;
        first.push(json!({"type":"result", "is_error":false, "result":"stale output"}));
        enqueue_assistant_and_result(&replacement, input["uuid"].as_str().unwrap(), "replacement output");
        enqueue_provider_state(&replacement, "idle");
        next.await.unwrap().unwrap();
        assert_eq!(spawner.count(), 2);
        assert_eq!(published.contents(), [Some("replacement output".into())]);
        assert_eq!(published.terminal(), [("run-replacement".into(), Outcome::Finished(Some("replacement output".into())))]);
        runtime.shutdown().await;
    }).await;
}
