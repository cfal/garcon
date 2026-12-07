use std::{cell::Cell, rc::Rc};

use crate::{
    acp_runtime_harness::*,
    fake_antigravity_agent::{AGY_STEER_REFUSAL, CancelReply, Deferred},
    support,
};
use futures::future::LocalBoxFuture;
use garcon_interface::{resources::ExecutorResult, services::AgentSteerResult};
use serde_json::{Value, json};
use tokio::task::yield_now;

fn chunk(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

#[tokio::test]
async fn folds_an_accepted_steer_into_the_running_turn_which_ends_when_the_steer_settles() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, session_id| fake.update(session_id, chunk("Did ")));
        let started = h.runtime.start_session(h.start()).await.unwrap();

        let steered = h
            .runtime
            .steer(steer_request(&h.runtime, &started.agent_session_id))
            .await
            .unwrap();
        h.agent.update(
            &started.agent_session_id,
            json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Including the steer." } }),
        );
        h.agent.update(&started.agent_session_id, chunk("both."));
        h.agent.end_prompt("end_turn", None);
        wait_for(|| !run_ended(&h.events).is_empty()).await;

        assert_eq!(steer_json(&steered), json!({ "kind": "accepted" }));
        assert_eq!(
            published_pairs(&h.events),
            [
                json!(["thinking", "Including the steer."]),
                json!(["assistant-message", "Did both."]),
            ]
        );
        assert_eq!(
            h.agent.requests("session/prompt")[1]["params"],
            json!({
                "sessionId": started.agent_session_id,
                "prompt": [{ "type": "text", "text": "Also do this." }],
            })
        );
        assert_eq!(
            pick(&run_ended(&h.events)[0], &["outcome", "finalResponse"]),
            json!({ "outcome": "finished", "finalResponse": { "type": "text", "text": "Did both." } })
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn delivers_a_steer_whose_turn_finished_while_the_steer_was_being_prepared() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        let started = h.runtime.start_session(h.start()).await.unwrap();
        let prepared = Deferred::<()>::new();
        let preparing = Deferred::<()>::new();

        let mut request = steer_request(&h.runtime, &started.agent_session_id);
        request.prepare_delivery = gated_delivery(&preparing, &prepared);
        let steering = launch(h.owned().steer(request));
        preparing.clone().await.unwrap();
        h.agent.update(&started.agent_session_id, chunk("First answer."));
        h.agent.end_prompt("end_turn", None);
        yield_now().await;
        let ended_before_delivery = run_ended(&h.events).len();
        prepared.resolve(());
        let steered = joined(steering).await.unwrap();
        h.agent.update(&started.agent_session_id, chunk("Second answer."));
        h.agent.end_prompt("end_turn", None);
        wait_for(|| !run_ended(&h.events).is_empty()).await;

        assert_eq!(ended_before_delivery, 0);
        assert_eq!(steer_json(&steered), json!({ "kind": "accepted" }));
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        assert_eq!(
            published_pairs(&h.events),
            [
                json!(["assistant-message", "First answer."]),
                json!(["assistant-message", "Second answer."]),
            ]
        );
        assert_eq!(
            pick(&run_ended(&h.events)[0], &["outcome", "finalResponse"]),
            json!({ "outcome": "finished", "finalResponse": { "type": "text", "text": "Second answer." } })
        );
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn begins_preparing_a_steer_in_its_callers_step_and_runs_nothing_past_its_first_await() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        let started = h.runtime.start_session(h.start()).await.unwrap();
        let entered = Rc::new(Cell::new(false));

        let mut request = steer_request(&h.runtime, &started.agent_session_id);
        request.prepare_delivery = {
            let entered = Rc::clone(&entered);
            // A preparation that is already settled when it is called.
            Rc::new(move || {
                entered.set(true);
                Box::pin(async { Ok(()) })
            })
        };
        // One poll of the steer is its caller's first step, and no other task
        // has run since the turn became steerable.
        let mut steering = Box::pin(h.runtime.steer(request));
        assert!(futures::poll!(steering.as_mut()).is_pending());
        assert!(
            entered.get(),
            "the steer had not begun preparing its input when its caller continued"
        );
        assert_eq!(
            h.agent.requests("session/prompt").len(),
            1,
            "the steer ran past its first await in its caller's step"
        );

        let steered = steering.await.unwrap();
        assert_eq!(steer_json(&steered), json!({ "kind": "accepted" }));
        assert_eq!(h.agent.requests("session/prompt").len(), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn keeps_the_original_prompt_in_charge_of_the_turn_when_agy_refuses_a_steer() {
    support::bounded(async {
        let h = Harness::default();
        h.agent.on_prompt(|_, _| {});
        h.agent.refuses_overlapping_prompts.set(true);
        let started = h.runtime.start_session(h.start()).await.unwrap();

        let steered = h
            .runtime
            .steer(steer_request(&h.runtime, &started.agent_session_id))
            .await
            .unwrap();
        let running_after_refusal = h.runtime.is_running(&started.agent_session_id);
        h.agent.end_prompt("end_turn", None);
        wait_for(|| !run_ended(&h.events).is_empty()).await;

        assert_eq!(
            steer_json(&steered),
            json!({ "kind": "rejected", "reason": "turn-not-steerable", "message": AGY_STEER_REFUSAL })
        );
        assert!(running_after_refusal);
        assert_eq!(run_ended(&h.events)[0]["outcome"], "finished");
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn reports_an_unknown_steer_and_fails_the_run_if_its_frame_cannot_be_flushed() {
    support::bounded(async {
        let h = Harness::new(HarnessOptions {
            request_timeout_ms: Some(50.0),
            steer_decision_timeout_ms: None,
        });
        let started = h.runtime.start_session(h.start()).await.unwrap();
        let held = Deferred::new();
        h.agent.prompt_flush.replace(Some(held.clone()));
        let steered = h
            .runtime
            .steer(steer_request(&h.runtime, &started.agent_session_id))
            .await
            .unwrap();
        assert_eq!(
            pick(&steer_json(&steered), &["kind", "outcome", "message"]),
            json!({ "kind": "failed", "outcome": "unknown", "message": "ACP frame write timed out" })
        );
        wait_for(|| !run_ended(&h.events).is_empty()).await;
        assert_eq!(run_ended(&h.events)[0]["outcome"], "failed");
        let mut shutdown = std::pin::pin!(h.runtime.shutdown());
        assert!(futures::poll!(&mut shutdown).is_pending());
        held.resolve(0);
        shutdown.await.unwrap();
    })
    .await;
}

async fn resumes_steering_after_a_timed_out_overlap(refused: bool) {
    let h = Harness::new(HarnessOptions {
        request_timeout_ms: None,
        steer_decision_timeout_ms: Some(30.0),
    });
    let started = h.runtime.start_session(h.start()).await.unwrap();
    let previously_captured = steer_request(&h.runtime, &started.agent_session_id);
    let gate = Deferred::<()>::new();
    h.agent.overlap_reply_gate.replace(Some(gate.clone()));
    h.agent.refuses_overlapping_prompts.set(refused);
    let steered = h
        .runtime
        .steer(steer_request(&h.runtime, &started.agent_session_id))
        .await
        .unwrap();
    assert_eq!(
        pick(&steer_json(&steered), &["kind", "outcome"]),
        json!({ "kind": "failed", "outcome": "unknown" })
    );
    assert!(
        h.runtime
            .capture_steer_target(&started.agent_session_id)
            .is_none()
    );
    let steered = h.runtime.steer(previously_captured).await.unwrap();
    assert_eq!(
        pick(&steer_json(&steered), &["kind", "reason"]),
        json!({ "kind": "rejected", "reason": "turn-not-steerable" })
    );
    assert_eq!(h.agent.requests("session/prompt").len(), 2);
    gate.resolve(());
    wait_for(|| count(&h.events, "steerable") == 2).await;
    h.agent.refuses_overlapping_prompts.set(false);
    let steered = h
        .runtime
        .steer(steer_request(&h.runtime, &started.agent_session_id))
        .await
        .unwrap();
    assert_eq!(steered, AgentSteerResult::Accepted);
    h.agent.end_prompt("end_turn", None);
    wait_ended(&h.events, 1).await;
    assert_eq!(outcomes(&h.events), ["finished"]);
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn resumes_steering_only_after_a_timed_out_overlap_is_accepted() {
    support::bounded(resumes_steering_after_a_timed_out_overlap(false)).await;
}

#[tokio::test]
async fn resumes_steering_only_after_a_timed_out_overlap_is_refused() {
    support::bounded(resumes_steering_after_a_timed_out_overlap(true)).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlap {
    Cancelled,
    Completed,
    ExecutorError,
    Stopped,
}

fn usage(outcome: Overlap) -> Option<Value> {
    (outcome == Overlap::Completed).then(|| json!({ "totalTokens": 12 }))
}

fn assert_failed_run(ended: &[Value], text: &str) {
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["outcome"], "failed");
    assert_eq!(ended[0]["error"]["code"], "PROVIDER_FAILURE");
    assert!(
        ended[0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains(text)),
        "{ended:?}"
    );
}

async fn independent_reply(outcome: Overlap) {
    let h = Harness::new(HarnessOptions {
        request_timeout_ms: None,
        steer_decision_timeout_ms: Some(30.0),
    });
    let started = h.runtime.start_session(h.start()).await.unwrap();
    let gate = Deferred::<()>::new();
    h.agent.overlap_reply_gate.replace(Some(gate.clone()));
    h.agent.refuses_overlapping_prompts.set(true);
    let steering = launch(
        h.owned()
            .steer(steer_request(&h.runtime, &started.agent_session_id)),
    );
    wait_for_requests(&h.agent, "session/prompt", 2).await;
    if outcome == Overlap::ExecutorError {
        h.agent.update(
            &started.agent_session_id,
            chunk("\n\u{26a0} agent executor error: model failed"),
        );
    }
    h.agent.end_prompt(
        if outcome == Overlap::Cancelled {
            "cancelled"
        } else {
            "end_turn"
        },
        usage(outcome),
    );
    let steered = joined(steering).await.unwrap();
    assert_eq!(
        pick(&steer_json(&steered), &["kind", "outcome"]),
        json!({ "kind": "failed", "outcome": "unknown" })
    );
    gate.resolve(());
    wait_for(|| !h.runtime.is_running(&started.agent_session_id)).await;
    if outcome == Overlap::ExecutorError {
        assert_failed_run(&run_ended(&h.events), "model failed");
    } else if outcome == Overlap::Completed {
        assert_eq!(outcomes(&h.events), ["finished"]);
    }
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn does_not_acknowledge_a_steer_from_an_independent_cancelled_reply() {
    support::bounded(independent_reply(Overlap::Cancelled)).await;
}

#[tokio::test]
async fn does_not_acknowledge_a_steer_from_an_independent_completed_reply() {
    support::bounded(independent_reply(Overlap::Completed)).await;
}

#[tokio::test]
async fn does_not_acknowledge_a_steer_from_an_independent_executor_error_reply() {
    support::bounded(independent_reply(Overlap::ExecutorError)).await;
}

async fn settles_a_steer_before_its_predecessor(outcome: Overlap) {
    let h = Harness::default();
    let started = h.runtime.start_session(h.start()).await.unwrap();
    let gate = Deferred::<()>::new();
    h.agent.overlap_reply_gate.replace(Some(gate.clone()));
    let steering = launch(
        h.owned()
            .steer(steer_request(&h.runtime, &started.agent_session_id)),
    );
    wait_for_requests(&h.agent, "session/prompt", 2).await;
    if outcome == Overlap::Stopped {
        assert!(h.runtime.abort(&started.agent_session_id));
    } else {
        if outcome == Overlap::ExecutorError {
            h.agent.update(
                &started.agent_session_id,
                chunk("\n\u{26a0} agent executor error: steer failed"),
            );
        }
        h.agent.end_prompt("end_turn", usage(outcome));
    }
    let steered = joined(steering).await.unwrap();
    let json = steer_json(&steered);
    if outcome == Overlap::Completed {
        assert_eq!(json, json!({ "kind": "accepted" }));
    } else {
        assert_eq!(
            pick(&json, &["kind", "outcome"]),
            json!({ "kind": "failed", "outcome": "unknown" })
        );
    }
    assert!(
        h.runtime
            .capture_steer_target(&started.agent_session_id)
            .is_none()
    );
    gate.resolve(());
    wait_for(|| !h.runtime.is_running(&started.agent_session_id)).await;
    if outcome == Overlap::Stopped {
        assert!(run_ended(&h.events).is_empty());
    } else {
        assert_eq!(
            outcomes(&h.events),
            [if outcome == Overlap::Completed {
                "finished"
            } else {
                "failed"
            }]
        );
    }
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn settles_a_completed_steer_before_its_predecessor_without_offering_the_old_target() {
    support::bounded(settles_a_steer_before_its_predecessor(Overlap::Completed)).await;
}

#[tokio::test]
async fn settles_an_executor_error_steer_before_its_predecessor_without_offering_the_old_target() {
    support::bounded(settles_a_steer_before_its_predecessor(
        Overlap::ExecutorError,
    ))
    .await;
}

#[tokio::test]
async fn settles_a_stopped_steer_before_its_predecessor_without_offering_the_old_target() {
    support::bounded(settles_a_steer_before_its_predecessor(Overlap::Stopped)).await;
}

async fn preserves_a_prompt_failure(rpc: bool) {
    let h = Harness::default();
    let started = h.runtime.start_session(h.start()).await.unwrap();
    let gate = Deferred::<()>::new();
    let entered = Deferred::<()>::new();

    let mut request = steer_request(&h.runtime, &started.agent_session_id);
    request.prepare_delivery = gated_delivery(&entered, &gate);
    let steering = launch(h.owned().steer(request));
    entered.clone().await.unwrap();
    if rpc {
        h.agent.fail_prompt("Original prompt failed");
    } else {
        h.agent.update(
            &started.agent_session_id,
            chunk("\n\u{26a0} agent executor error: Original prompt failed"),
        );
        h.agent.end_prompt("end_turn", None);
    }
    yield_now().await;
    gate.resolve(());
    let steered = joined(steering).await.unwrap();
    assert_eq!(
        pick(&steer_json(&steered), &["kind", "reason"]),
        json!({ "kind": "rejected", "reason": "turn-changed" })
    );
    wait_for(|| !run_ended(&h.events).is_empty()).await;
    assert_eq!(h.agent.requests("session/prompt").len(), 1);
    assert_failed_run(&run_ended(&h.events), "Original prompt failed");
    h.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn preserves_an_rpc_prompt_failure_while_a_steer_is_being_prepared() {
    support::bounded(preserves_a_prompt_failure(true)).await;
}

#[tokio::test]
async fn preserves_an_in_band_prompt_failure_while_a_steer_is_being_prepared() {
    support::bounded(preserves_a_prompt_failure(false)).await;
}

#[tokio::test]
async fn offers_no_steering_target_while_a_permission_answer_is_pending() {
    support::bounded(async {
        let h = Harness::default();
        h.agent
            .on_prompt(|fake, session_id| fake.request_permission(session_id, "tool-1"));
        let started = h.runtime.start_session(h.start()).await.unwrap();
        wait_for(|| count(&h.events, "permission") > 0).await;
        let (_, decision) = interactive_permission(&h.events);

        let while_pending = h.runtime.capture_steer_target(&started.agent_session_id);
        respond(decision, true).await;

        assert!(while_pending.is_none());
        assert!(
            h.runtime
                .capture_steer_target(&started.agent_session_id)
                .is_some()
        );
        assert_eq!(count(&h.events, "steerable"), 2);
        h.runtime.shutdown().await.unwrap();
    })
    .await;
}

/// `openWireTurn()`: a turn the test answers by hand.
struct WireTurn {
    h: Harness,
    id: String,
}

impl WireTurn {
    async fn open() -> Self {
        let h = Harness::default();
        h.agent.manual_replies.set(true);
        let id = h
            .runtime
            .start_session(h.start())
            .await
            .unwrap()
            .agent_session_id;
        Self { h, id }
    }

    /// A steer started now, as calling the async method does.
    fn steer(&self) -> LocalBoxFuture<'static, ExecutorResult<AgentSteerResult>> {
        let runtime = self.h.runtime.clone();
        let id = self.id.clone();
        Box::pin(async move { runtime.steer(steer_request(&runtime, &id)).await })
    }

    fn update(&self, text: &str) {
        self.update_as("agent_message_chunk", text);
    }

    fn update_as(&self, session_update: &str, text: &str) {
        self.h.agent.update(
            &self.id,
            json!({ "sessionUpdate": session_update, "content": { "type": "text", "text": text } }),
        );
    }

    fn rows(&self) -> Vec<Value> {
        published_pairs(&self.h.events)
    }

    async fn wait_for_prompts(&self, count: usize) {
        wait_for_requests(&self.h.agent, "session/prompt", count).await;
    }

    async fn wait_for_drain(&self) {
        wait_for(|| !self.h.runtime.is_running(&self.id)).await;
    }

    async fn shutdown(&self) {
        self.h.runtime.shutdown().await.unwrap();
    }
}

fn bare() -> Value {
    json!({ "result": { "stopReason": "end_turn" } })
}

fn natural() -> Value {
    json!({ "result": { "stopReason": "end_turn", "usage": { "totalTokens": 8 } } })
}

fn rpc_error(message: &str) -> Value {
    json!({ "error": { "code": -32603, "message": message } })
}

fn tool_call(tool_call_id: &str, name: &str) -> Value {
    json!({ "sessionUpdate": "tool_call", "toolCallId": tool_call_id, "name": name })
}

#[tokio::test]
async fn keeps_deferred_tools_in_order_and_preserves_the_trailing_markdown_across_a_steer_acknowledgement()
 {
    support::bounded(async {
        let turn = WireTurn::open().await;
        let steering = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        let agent = turn.h.agent.clone();
        let id = turn.id.clone();
        let update = |text: &str| turn.update(text);
        agent.batch_output(|| {
            agent.update(&id, tool_call("send", "send_message"));
            update("Checking.");
            agent.update(&id, tool_call("task", "manage_task"));
            update("    final");
            agent.reply_to_prompt(0, bare());
            update(" answer\n");
            agent.reply_to_prompt(1, natural());
        });
        assert_eq!(
            steer_json(&joined(steering).await.unwrap()),
            json!({ "kind": "accepted" })
        );
        turn.wait_for_drain().await;
        let messages = published_messages(&turn.h.events);
        let fields = [
            pick(&messages[0], &["toolId"]),
            pick(&messages[1], &["type", "content"]),
            pick(&messages[2], &["toolId"]),
            pick(&messages[3], &["type", "content"]),
        ];
        assert_eq!(
            fields,
            [
                json!({ "toolId": "send" }),
                json!({ "type": "assistant-message", "content": "Checking." }),
                json!({ "toolId": "task" }),
                json!({ "type": "assistant-message", "content": "    final answer\n" }),
            ]
        );
        assert_eq!(
            run_ended(&turn.h.events)[0]["finalResponse"],
            json!({ "type": "text", "text": "    final answer\n" })
        );
        turn.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn keeps_received_answer_frames_when_a_concurrent_steer_write_fails() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        let flush = Deferred::<usize>::new();
        turn.h.agent.prompt_flush.replace(Some(flush.clone()));
        let steering = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        let agent = turn.h.agent.clone();
        agent.batch_output(|| {
            turn.update("First.");
            agent.reply_to_prompt(0, natural());
        });
        wait_for(|| turn.rows().len() == 1).await;
        flush.reject("write failed");
        let steered = joined(steering).await.unwrap();
        assert_eq!(
            pick(&steer_json(&steered), &["kind", "outcome"]),
            json!({ "kind": "failed", "outcome": "unknown" })
        );
        turn.wait_for_drain().await;
        assert_eq!(
            turn.rows(),
            [
                json!(["assistant-message", "First."]),
                json!(["error", "write failed"])
            ]
        );
        turn.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn a_refused_steer_cannot_supersede_its_predecessor_in_the_same_pipe_read() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        let refused = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        let queued = launch(turn.steer());
        // The second steer waits for the first to release the turn's prompt slot.
        yield_now().await;
        let agent = turn.h.agent.clone();
        agent.batch_output(|| {
            agent.reply_to_prompt(1, rpc_error(AGY_STEER_REFUSAL));
            turn.update("First.");
            agent.reply_to_prompt(0, bare());
        });
        let result = joined(refused).await.unwrap();
        assert_eq!(
            pick(&steer_json(&result), &["kind", "reason"]),
            json!({ "kind": "rejected", "reason": "turn-not-steerable" })
        );
        assert_eq!(joined(queued).await.unwrap(), AgentSteerResult::Accepted);
        agent.batch_output(|| {
            turn.update("Second.");
            agent.reply_to_prompt(2, natural());
            turn.update_as("agent_thought_chunk", "Late thought.");
        });
        turn.wait_for_drain().await;
        assert_eq!(
            turn.rows(),
            [
                json!(["assistant-message", "First."]),
                json!(["assistant-message", "Second."]),
                json!(["thinking", "Late thought."]),
            ]
        );
        assert_eq!(
            run_ended(&turn.h.events)[0]["finalResponse"],
            json!({ "type": "text", "text": "Second." })
        );
        turn.shutdown().await;
    })
    .await;
}

async fn keeps_the_rpc_failure_in_transcript_order(original: bool) {
    let turn = WireTurn::open().await;
    let steering = launch(turn.steer());
    turn.wait_for_prompts(2).await;
    let agent = turn.h.agent.clone();
    agent.batch_output(|| {
        turn.update("First.");
        agent.reply_to_prompt(
            0,
            if original {
                rpc_error("Failed.")
            } else {
                natural()
            },
        );
        turn.update("Second.");
        agent.reply_to_prompt(
            1,
            if original {
                bare()
            } else {
                rpc_error("Failed.")
            },
        );
    });
    let steered = joined(steering).await.unwrap();
    assert_eq!(
        pick(&steer_json(&steered), &["kind", "outcome"]),
        json!({ "kind": "failed", "outcome": "unknown" })
    );
    turn.wait_for_drain().await;
    let (first, second, error) = (
        json!(["assistant-message", "First."]),
        json!(["assistant-message", "Second."]),
        json!(["error", "Failed."]),
    );
    assert_eq!(
        turn.rows(),
        if original {
            vec![first, error, second]
        } else {
            vec![first, second, error]
        }
    );
    assert_eq!(outcomes(&turn.h.events), ["failed"]);
    turn.shutdown().await;
}

#[tokio::test]
async fn keeps_the_original_rpc_failure_in_transcript_order_without_advertising_a_safe_retry() {
    support::bounded(keeps_the_rpc_failure_in_transcript_order(true)).await;
}

#[tokio::test]
async fn keeps_the_steer_rpc_failure_in_transcript_order_without_advertising_a_safe_retry() {
    support::bounded(keeps_the_rpc_failure_in_transcript_order(false)).await;
}

#[tokio::test]
async fn does_not_acknowledge_the_steer_from_a_bare_reply_after_an_overlapping_executor_failure() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        let steering = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        let agent = turn.h.agent.clone();
        agent.batch_output(|| {
            turn.update("\n\u{26a0} agent executor error: model failed");
            agent.reply_to_prompt(0, natural());
            agent.reply_to_prompt(1, bare());
        });
        let steered = joined(steering).await.unwrap();
        assert_eq!(
            pick(&steer_json(&steered), &["kind", "outcome"]),
            json!({ "kind": "failed", "outcome": "unknown" })
        );
        turn.wait_for_drain().await;
        let rows = turn.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], "error");
        assert!(
            rows[0][1]
                .as_str()
                .is_some_and(|text| text.contains("model failed"))
        );
        turn.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn does_not_reopen_steering_when_both_replies_have_drained_in_reverse_order() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        let steering = launch(turn.steer());
        turn.wait_for_prompts(2).await;
        let agent = turn.h.agent.clone();
        agent.batch_output(|| {
            agent.reply_to_prompt(1, natural());
            agent.reply_to_prompt(0, bare());
        });
        assert_eq!(joined(steering).await.unwrap(), AgentSteerResult::Accepted);
        turn.wait_for_drain().await;
        assert_eq!(count(&turn.h.events, "steerable"), 1);
        turn.shutdown().await;
    })
    .await;
}

#[tokio::test]
async fn drops_a_cancellation_error_delivered_after_the_stop_reply_in_the_same_read() {
    support::bounded(async {
        let turn = WireTurn::open().await;
        turn.h.agent.cancel_reply.set(CancelReply::Ignored);
        assert!(turn.h.runtime.abort(&turn.id));
        let agent = turn.h.agent.clone();
        agent.batch_output(|| {
            agent.reply_to_prompt(0, json!({ "result": { "stopReason": "cancelled" } }));
            turn.update("\n\u{26a0} agent executor error: context canceled");
        });
        turn.wait_for_drain().await;
        assert!(turn.rows().is_empty());
        assert!(run_ended(&turn.h.events).is_empty());
        turn.shutdown().await;
    })
    .await;
}
