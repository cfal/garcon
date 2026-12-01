use super::*;

use garcon_agents_common::execution::runtime_events::AgentRuntimeOperation;
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use std::{cell::Cell, time::Duration};
use tokio::task::JoinHandle;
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
        runtime.shutdown().await.unwrap();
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
            fixture.runtime.shutdown().await.unwrap();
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
        fixture.runtime.shutdown().await.unwrap();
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
        fixture.runtime.shutdown().await.unwrap();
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
        fixture.runtime.shutdown().await.unwrap();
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
        fixture.runtime.shutdown().await.unwrap();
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
        fixture.runtime.shutdown().await.unwrap();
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
        runtime.shutdown().await.unwrap();
    }).await;
}

async fn begin(
    fixture: &Fixture,
    operation: AgentRuntimeOperation,
) -> JoinHandle<ExecutorResult<String>> {
    let turn = start(&fixture.runtime, start_request(SESSION, operation));
    enqueue_input_started(&fixture.fake).await;
    turn
}

async fn request_interrupt(
    fixture: &Fixture,
) -> (JoinHandle<ExecutorResult<bool>>, serde_json::Value) {
    let interrupt = abort(&fixture.runtime, SESSION);
    let request = wait_for_interrupt(&fixture.fake).await;
    (interrupt, request)
}

fn acknowledge(fake: &FakeClaude, request: serde_json::Value) {
    reply_to_interrupt(fake, request, json!({"cancelled": [], "still_queued": []}));
}

fn abort_result(fake: &FakeClaude, reason: &str) {
    fake.push(json!({
        "type": "result", "subtype": "error_during_execution",
        "is_error": true, "terminal_reason": reason,
    }));
}

fn normal_result(fake: &FakeClaude) {
    fake.push(json!({"type": "result", "is_error": false, "result": "done"}));
    enqueue_provider_state(fake, "idle");
}

#[tokio::test(start_paused = true)]
async fn settles_s_as_a_clean_acknowledged_interrupt() {
    for reason in ["aborted_streaming", "aborted_tools"] {
        let fixture = fixture();
        let published = Events::default();
        run(fixture.spawner.clone(), async {
            let turn = begin(&fixture, published.operation("run-abort")).await;
            let (interrupt, request) = request_interrupt(&fixture).await;
            assert!(!interrupt.is_finished());
            acknowledge(&fixture.fake, request);
            assert!(interrupt.await.unwrap().unwrap());

            abort_result(&fixture.fake, reason);
            enqueue_provider_state(&fixture.fake, "idle");
            turn.await.unwrap().unwrap();
            tokio::time::advance(Duration::from_secs(16)).await;
            assert!(published.failures().is_empty());
            assert_eq!(published.terminal().len(), 1);
            assert!(!fixture.fake.killed());
            fixture.runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn keeps_an_interrupt_acknowledged_when_its_turn_settles_before_the_receipt_continuation() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, quiet()).await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        acknowledge(&fixture.fake, request);
        abort_result(&fixture.fake, "aborted_streaming");
        enqueue_provider_state(&fixture.fake, "idle");
        assert!(interrupt.await.unwrap().unwrap());
        turn.await.unwrap().unwrap();
        assert!(!fixture.fake.killed());
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn settles_an_active_interrupt_as_unacknowledged_when_the_turn_finishes_before_its_receipt() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, quiet()).await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        normal_result(&fixture.fake);
        turn.await.unwrap().unwrap();
        assert!(!interrupt.await.unwrap().unwrap());

        acknowledge(&fixture.fake, request);
        tokio::time::advance(Duration::from_secs(16)).await;
        assert!(!fixture.fake.killed());
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn settles_an_active_interrupt_as_unacknowledged_when_a_provider_failure_wins_the_receipt_race()
 {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, published.operation("run-provider-failure")).await;
        let (interrupt, _) = request_interrupt(&fixture).await;
        fixture.fake.push(json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true,
            "result": "synthetic provider failure before interrupt acknowledgement",
        }));
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();
        assert!(!interrupt.await.unwrap().unwrap());
        assert_eq!(
            published.failures(),
            ["synthetic provider failure before interrupt acknowledgement"]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn cancels_a_queued_submitted_input_when_an_internal_turn_is_interrupted() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-cancelled")));
        let input = fixture.fake.wait_for_written_user_message().await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        assert_eq!(request["request"], json!({"subtype": "interrupt", "cancel_queued": true}));
        fixture.fake.push(json!({"type": "result", "subtype": "success", "is_error": false, "result": ""}));
        fixture.fake.push(json!({"type": "command_lifecycle", "command_uuid": input["uuid"], "state": "cancelled"}));
        assert!(interrupt.await.unwrap().unwrap());
        turn.await.unwrap().unwrap();
        tokio::time::advance(Duration::from_secs(16)).await;
        assert!(!fixture.fake.killed());
        assert_eq!(published.terminal().len(), 1);
        assert!(published.failures().is_empty());
        fixture.runtime.shutdown().await.unwrap();
    }).await;
}

#[tokio::test(start_paused = true)]
async fn does_not_acknowledge_a_pre_start_interrupt_without_matching_cancellation_evidence() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        fixture.fake.wait_for_written_user_message().await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        acknowledge(&fixture.fake, request);
        assert!(!interrupt.await.unwrap().unwrap());
        assert!(!turn.is_finished());
        tokio::time::advance(Duration::from_secs(5)).await;
        until(|| turn.is_finished()).await;
        turn.await.unwrap().unwrap();
        assert!(fixture.fake.killed());
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

async fn assert_missing_receipt_kills(input_started: bool) {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-receipt-timeout")),
        );
        if input_started {
            enqueue_input_started(&fixture.fake).await;
        } else {
            fixture.fake.wait_for_written_user_message().await;
        }
        let (interrupt, _) = request_interrupt(&fixture).await;
        tokio::time::advance(Duration::from_secs(5)).await;
        until(|| interrupt.is_finished()).await;
        assert_eq!(
            interrupt.await.unwrap().unwrap_err().to_string(),
            "Claude CLI interrupt control request timed out"
        );
        turn.await.unwrap().unwrap();
        assert!(fixture.fake.killed());
        assert_eq!(
            published.failures(),
            ["Claude CLI did not confirm the interrupt."]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn still_force_kills_when_the_interrupt_is_never_acknowledged() {
    assert_missing_receipt_kills(false).await;
}

#[tokio::test(start_paused = true)]
async fn rejects_when_an_active_abort_never_receives_a_correlated_control_response() {
    assert_missing_receipt_kills(true).await;
}

async fn assert_completion_deadline(result_before_idle: bool) {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, published.operation("run-result-timeout")).await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        acknowledge(&fixture.fake, request);
        assert!(interrupt.await.unwrap().unwrap());
        if result_before_idle {
            abort_result(&fixture.fake, "aborted_streaming");
            until(|| {
                fixture
                    .logger
                    .fields(
                        "info",
                        "Claude CLI input result received; awaiting provider idle",
                    )
                    .is_some()
            })
            .await;
        }
        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(!fixture.fake.killed());
        assert!(published.terminal().is_empty());
        tokio::time::advance(Duration::from_secs(10)).await;
        until(|| turn.is_finished()).await;
        turn.await.unwrap().unwrap();
        assert!(fixture.fake.killed());
        assert_eq!(
            published.failures(),
            ["Claude CLI did not confirm the interrupt."]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn extends_the_result_deadline_after_an_active_interrupt_receipt() {
    assert_completion_deadline(false).await;
}

#[tokio::test(start_paused = true)]
async fn retains_the_force_kill_fallback_until_provider_idle_follows_an_abort_result() {
    assert_completion_deadline(true).await;
}

#[tokio::test(start_paused = true)]
async fn does_not_apply_a_late_interrupt_receipt_to_a_replacement_turn() {
    let fixture = fixture();
    let resumed_events = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, quiet()).await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        normal_result(&fixture.fake);
        turn.await.unwrap().unwrap();
        assert!(!interrupt.await.unwrap().unwrap());

        let resumed = resume(
            &fixture.runtime,
            resume_request(SESSION, resumed_events.operation("run-resume")),
        );
        until(|| fixture.fake.user_messages().len() == 2).await;
        acknowledge(&fixture.fake, request);
        tokio::time::advance(Duration::from_secs(16)).await;
        assert!(running(&fixture.runtime, SESSION));
        assert!(resumed_events.terminal().is_empty());
        enqueue_result(&fixture.fake).await;
        resumed.await.unwrap().unwrap();
        assert!(!fixture.fake.killed());
        assert_eq!(fixture.spawner.count(), 1);
        assert_eq!(
            resumed_events.terminal(),
            [("run-resume".into(), Outcome::Finished(Some("done".into())))]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_a_resume_while_the_initial_turn_is_still_active() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, quiet()).await;
        let error = fixture
            .runtime
            .run_claude_turn(resume_request(SESSION, quiet()))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("already has an active turn"),
            "{error}"
        );
        assert_eq!(fixture.fake.user_messages().len(), 1);
        assert_eq!(fixture.spawner.count(), 1);
        normal_result(&fixture.fake);
        turn.await.unwrap().unwrap();
        assert_eq!(fixture.fake.user_messages().len(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_an_interrupted_turn_to_settle_before_resuming_the_session() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, quiet()).await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        acknowledge(&fixture.fake, request);
        assert!(interrupt.await.unwrap().unwrap());
        let resumed = resume(&fixture.runtime, resume_request(SESSION, quiet()));
        tokio::task::yield_now().await;
        assert_eq!(fixture.fake.user_messages().len(), 1);
        assert!(!resumed.is_finished());

        normal_result(&fixture.fake);
        turn.await.unwrap().unwrap();
        enqueue_result(&fixture.fake).await;
        resumed.await.unwrap().unwrap();
        assert_eq!(fixture.spawner.count(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_concurrent_resumes_instead_of_queueing_inside_the_provider() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, quiet()).await;
        normal_result(&fixture.fake);
        turn.await.unwrap().unwrap();

        let first = resume(&fixture.runtime, resume_request(SESSION, quiet()));
        until(|| fixture.fake.user_messages().len() == 2).await;
        let refused = fixture
            .runtime
            .run_claude_turn(resume_request(SESSION, quiet()))
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("already has an active turn"),
            "{refused}"
        );
        assert!(!first.is_finished());
        enqueue_result(&fixture.fake).await;
        first.await.unwrap().unwrap();
        assert_eq!(fixture.fake.user_messages().len(), 2);
        assert_eq!(fixture.spawner.count(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_retire_the_winning_turn_when_concurrent_model_updates_interleave() {
    let spawner = Spawner::shared();
    let fake = FakeClaude::new().with_controls(|request, _| {
        (request["subtype"] == "initialize").then(|| json!({"subtype": "success", "response": {}}))
    });
    spawner.then(fake.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&fake).await;
        turn.await.unwrap().unwrap();
        let resume_with_model = || {
            let mut request = resume_request(SESSION, quiet());
            request.execution.model = "opus".into();
            request
        };
        let first = resume(&runtime, resume_with_model());
        let mut control = None;
        until(|| {
            control = fake
                .writes()
                .into_iter()
                .find(|frame| frame["request"]["subtype"] == "set_model");
            control.is_some()
        })
        .await;
        let error = runtime
            .run_claude_turn(resume_with_model())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("already has an active turn"),
            "{error}"
        );
        assert!(!first.is_finished());
        assert_eq!(fake.end_count(), 0);
        assert_eq!(fake.user_messages().len(), 1);
        let request = control.unwrap();
        fake.push(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request["request_id"], "response": {}},
        }));
        enqueue_result(&fake).await;
        first.await.unwrap().unwrap();
        assert_eq!(fake.user_messages().len(), 2);
        assert_eq!(spawner.count(), 1);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_kill_a_process_reused_by_a_new_turn_sent_right_after_an_abort() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, quiet()).await;
        let (interrupt, request) = request_interrupt(&fixture).await;
        acknowledge(&fixture.fake, request);
        assert!(interrupt.await.unwrap().unwrap());
        abort_result(&fixture.fake, "aborted_streaming");
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();

        let next = resume(&fixture.runtime, resume_request(SESSION, quiet()));
        enqueue_input_started(&fixture.fake).await;
        tokio::time::advance(Duration::from_secs(16)).await;
        assert!(running(&fixture.runtime, SESSION));
        assert!(!fixture.fake.killed());
        normal_result(&fixture.fake);
        next.await.unwrap().unwrap();
        assert_eq!(fixture.spawner.count(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn settles_cleanly_when_an_interrupt_ends_a_fenced_background_wait() {
    let spawner = Spawner::shared();
    let first = FakeClaude::new();
    let next = FakeClaude::new();
    spawner.then(first.clone()).then(next.clone());
    let logger = Rc::new(Recorder::default());
    let fixture = Fixture {
        spawner,
        fake: first,
        runtime: runtime(logger.clone()),
        logger,
    };
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = begin(&fixture, published.operation("run-background-abort")).await;
        enqueue_provider_state(&fixture.fake, "running");
        fixture.fake.push(json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{"task_id": "synthetic-task", "task_type": "local_bash"}],
        }));
        normal_result(&fixture.fake);
        until(|| {
            fixture
                .logger
                .fields(
                    "info",
                    "Claude CLI became idle while a background continuation remains pending",
                )
                .is_some()
        })
        .await;
        assert!(running(&fixture.runtime, SESSION));

        let (interrupt, request) = request_interrupt(&fixture).await;
        acknowledge(&fixture.fake, request);
        assert!(interrupt.await.unwrap().unwrap());
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();
        until(|| fixture.fake.end_count() == 1).await;
        assert_eq!(published.terminal().len(), 1);
        assert!(published.failures().is_empty());
        assert!(!fixture.fake.killed());

        let resumed = resume(&fixture.runtime, resume_request(SESSION, quiet()));
        enqueue_result(&next).await;
        resumed.await.unwrap().unwrap();
        assert_eq!(fixture.spawner.count(), 2);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}
