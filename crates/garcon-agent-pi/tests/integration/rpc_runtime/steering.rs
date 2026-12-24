use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use futures::future::LocalBoxFuture;
use garcon_agent_pi::{lazy_runtime::PiRuntime, rpc_runtime::PiRpcRuntime};
use garcon_interface::resources::ExecutorResult;
use serde_json::{Value, json};
use tokio::{
    sync::oneshot,
    task::{JoinHandle, LocalSet},
};

use super::harness::{
    ExecutionOptions, Fake, Harness, SESSION_ID, assert_matches, assistant, joined, launch,
    matches, run_ended, settle_io, settled, spawn_turn, wait_until,
};

type Delivery = Rc<dyn Fn() -> LocalBoxFuture<'static, ExecutorResult<()>>>;

async fn active_turn(
    harness: &Harness,
    spawn: Value,
) -> (PiRpcRuntime, Rc<Fake>, JoinHandle<ExecutorResult<()>>) {
    harness.write_session_file(SESSION_ID, "").await;
    let runtime = harness.runtime();
    let (request, _events) = harness.resume(
        ExecutionOptions {
            spawn: Some(spawn),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    let turn = spawn_turn(runtime.clone(), request);
    harness.wait_for_active(SESSION_ID).await;
    (runtime, harness.fake(0).await, turn)
}

fn counting_prepare(calls: &Rc<Cell<usize>>) -> Delivery {
    let calls = calls.clone();
    Rc::new(move || -> LocalBoxFuture<'static, ExecutorResult<()>> {
        calls.set(calls.get() + 1);
        Box::pin(async { Ok(()) })
    })
}

fn queue_update(steering: Value, follow_up: Value) -> Value {
    json!({ "type": "queue_update", "steering": steering, "followUp": follow_up })
}

fn user_message(text: &str) -> Value {
    json!({
        "type": "message_end",
        "message": { "role": "user", "content": [{ "type": "text", "text": text }], "timestamp": 0 },
    })
}

#[tokio::test]
async fn captures_steer_targets_only_for_live_active_turns() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            assert!(runtime.capture_steer_target(SESSION_ID).is_none());

            harness.write_session_file(SESSION_ID, "").await;
            let (request, _events) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let turn = spawn_turn(runtime.clone(), request);
            let target = harness.wait_for_active(SESSION_ID).await;

            let again = runtime.capture_steer_target(SESSION_ID).unwrap();
            assert!(!Rc::ptr_eq(&target, &again));

            let fake = harness.fake(0).await;
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            assert!(runtime.capture_steer_target(SESSION_ID).is_none());
            assert!(!runtime.abort(SESSION_ID).await.unwrap());
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reports_the_run_steerable_once_pi_accepts_its_prompt() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, collected) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-steerable"),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);

            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(collected.steerable(), 1);

            let fake = harness.fake(0).await;
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            assert_eq!(collected.steerable(), 1);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rejects_steering_without_a_target_with_a_stale_target_and_for_input() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({})).await;

            let prepared = Rc::new(Cell::new(0));
            let prepare = counting_prepare(&prepared);
            let no_target = harness
                .steer(runtime.clone(), "do this instead", "m-1")
                .target(None)
                .prepare(prepare.clone())
                .send()
                .await;
            assert_eq!(
                no_target,
                json!({
                    "kind": "rejected",
                    "reason": "no-active-turn",
                    "message": "No active Pi turn",
                })
            );

            let slash = harness
                .steer(runtime.clone(), "/skill:brave-search do this", "m-2")
                .prepare(prepare.clone())
                .send()
                .await;
            assert_eq!(slash["kind"], "rejected");
            assert_eq!(slash["reason"], "invalid-input");
            assert_eq!(prepared.get(), 0);

            let stale_target = runtime.capture_steer_target(SESSION_ID);
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            let stale = harness
                .steer(runtime.clone(), "too late", "m-3")
                .target(stale_target)
                .prepare(prepare)
                .send()
                .await;
            assert_eq!(stale["kind"], "rejected");
            assert_eq!(stale["reason"], "turn-changed");
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn accepts_steering_on_a_live_turn_and_reuses_it_only_after_the_queue_drains() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({})).await;
            fake.set_steering(&[]).await;
            fake.push_event(queue_update(json!([]), json!([]))).await;
            fake.push_event(user_message("continue")).await;
            settle_io().await;

            let prepared = Rc::new(Cell::new(0));
            let result = harness
                .steer(runtime.clone(), "do this instead", "m-1")
                .prepare(counting_prepare(&prepared))
                .send()
                .await;
            assert_eq!(result, json!({ "kind": "accepted" }));
            assert_eq!(prepared.get(), 1);
            assert!(fake.commands().iter().any(|command| {
                command["type"] == "steer" && command["message"] == "do this instead"
            }));

            fake.set_steering(&[]).await;
            fake.push_event(queue_update(json!([]), json!([]))).await;
            fake.push_event(user_message("do this instead")).await;
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();

            let (request, _next) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let next_turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 1);
            fake.push_event(settled()).await;
            joined(next_turn).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn does_not_attribute_a_matching_user_message_to_a_late_queued_acknowledgement() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({ "steer": "hold" })).await;
            let steering = launch(
                harness
                    .steer(
                        runtime.clone(),
                        "delivered before response",
                        "m-early-delivery",
                    )
                    .send(),
            );
            let command = fake.wait_for_command("steer").await;
            fake.set_steering(&[]).await;
            fake.push_event(queue_update(json!([]), json!([]))).await;
            fake.push_event(user_message("delivered before response"))
                .await;
            fake.push_event(settled()).await;
            fake.push_event(json!({
                "type": "response",
                "command": "steer",
                "id": command["id"],
                "success": true,
                "data": { "disposition": "queued" },
            }))
            .await;

            assert_matches(
                &joined(steering).await,
                &json!({ "kind": "failed", "outcome": "unknown" }),
            );
            joined(turn).await.unwrap();
            fake.wait_killed().await;
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn keeps_duplicate_steering_text_in_fifo_order_without_using_text_as_identity() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({})).await;
            let steer = |client_message_id: &'static str| {
                harness
                    .steer(runtime.clone(), "same text", client_message_id)
                    .send()
            };
            assert_eq!(steer("m-same-1").await, json!({ "kind": "accepted" }));
            assert_eq!(steer("m-same-2").await, json!({ "kind": "accepted" }));

            fake.set_steering(&["same text"]).await;
            fake.push_event(queue_update(json!(["same text"]), json!([])))
                .await;
            fake.push_event(user_message("same text")).await;
            fake.set_steering(&[]).await;
            fake.push_event(queue_update(json!([]), json!([]))).await;
            fake.push_event(user_message("same text")).await;
            fake.push_event(settled()).await;

            joined(turn).await.unwrap();
            settle_io().await;
            assert!(!fake.killed());
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn fails_steering_as_unknown_and_retires_when_the_process_exits_after_the_write() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-steer-exit"),
                    spawn: Some(json!({ "steer": "exit" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;

            let result = harness
                .steer(runtime.clone(), "uncertain steer", "m-unknown")
                .send()
                .await;
            assert_matches(&result, &json!({ "kind": "failed", "outcome": "unknown" }));
            joined(turn).await.unwrap();
            assert_eq!(
                json!(published.events()),
                json!([{
                    "type": "run-ended",
                    "runId": "run-steer-exit",
                    "outcome": "failed",
                    "error": {
                        "code": "PROVIDER_FAILURE",
                        "message": "Pi process exited before completion (code 7)",
                    },
                }])
            );
            assert!(runtime.capture_steer_target(SESSION_ID).is_none());

            let (recovery, _next) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let recovery = spawn_turn(runtime.clone(), recovery);
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 2);
            let replacement = harness.fake(1).await;
            replacement.push_event(settled()).await;
            joined(recovery).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn does_not_require_a_persisted_text_match_when_an_acknowledged_queue_is_empty_at_settle() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({})).await;
            let result = harness
                .steer(runtime.clone(), "late steer", "m-1")
                .send()
                .await;
            assert_eq!(result, json!({ "kind": "accepted" }));

            fake.set_steering(&[]).await;
            fake.push_event(queue_update(json!([]), json!([]))).await;
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            settle_io().await;
            assert!(!fake.killed());

            let (request, _next) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let next_turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 1);
            fake.push_event(settled()).await;
            joined(next_turn).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn retires_the_process_when_pi_settles_with_steering_still_queued() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({})).await;
            let result = harness
                .steer(runtime.clone(), "late queued steer", "m-queued")
                .send()
                .await;
            assert_eq!(result, json!({ "kind": "accepted" }));

            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            fake.wait_killed().await;
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reports_an_acknowledged_steer_that_missed_the_run_as_unknown_never_retryable_rejection() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({ "steer": "hold" })).await;
            let steering = launch(harness.steer(runtime.clone(), "racing steer", "m-1").send());
            let command = fake.wait_for_command("steer").await;
            fake.push_event(settled()).await;
            fake.push_event(json!({
                "type": "response",
                "command": "steer",
                "id": command["id"],
                "success": true,
                "data": { "disposition": "queued" },
            }))
            .await;

            let result = joined(steering).await;
            assert_eq!(result["kind"], "failed");
            assert_eq!(result["outcome"], "unknown");
            joined(turn).await.unwrap();
            fake.wait_killed().await;
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn queued_acknowledgement_after_final_output_requires_continuation() {
    for continues in [false, true] {
        LocalSet::new()
            .run_until(async {
                let harness = Harness::new(None).await;
                let (runtime, fake, turn) = active_turn(&harness, json!({ "steer": "hold" })).await;
                let steering = launch(harness.steer(runtime.clone(), "racing steer", "m-1").send());
                let command = fake.wait_for_command("steer").await;
                fake.push_event(assistant("first reply")).await;
                fake.push_event(json!({"type": "agent_end", "willRetry": false}))
                    .await;
                fake.push_event(json!({
                    "type": "response",
                    "command": "steer",
                    "id": command["id"],
                    "success": true,
                    "data": { "disposition": "queued" },
                }))
                .await;
                if continues {
                    fake.push_event(json!({"type": "agent_start"})).await;
                    fake.push_event(json!({"type": "turn_start"})).await;
                    fake.push_event(queue_update(json!([]), json!([]))).await;
                    fake.push_event(user_message("racing steer")).await;
                    fake.push_event(assistant("continued reply")).await;
                }
                fake.push_event(settled()).await;
                let result = joined(steering).await;
                joined(turn).await.unwrap();
                if continues {
                    assert_eq!(result["kind"], "accepted");
                    assert!(!fake.killed());
                } else {
                    assert_matches(&result, &json!({"kind": "failed", "outcome": "unknown"}));
                    fake.wait_killed().await;
                }
                runtime.shutdown().await.unwrap();
            })
            .await;
    }
}

#[tokio::test]
async fn fences_an_independent_run_during_reserved_settlement_settled() {
    for independent_settled in [false, true] {
        LocalSet::new()
            .run_until(fences_independent_run(independent_settled))
            .await;
    }
}

async fn fences_independent_run(independent_settled: bool) {
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    harness.write_session_file(SESSION_ID, "").await;
    let (request, published) = harness.resume(
        ExecutionOptions {
            run_id: Some("reserved-settle"),
            spawn: Some(json!({ "steer": "hold", "steerDisposition": "handled" })),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    let turn = spawn_turn(runtime.clone(), request);
    harness.wait_for_active(SESSION_ID).await;
    let steering = launch(
        harness
            .steer(runtime.clone(), "handled input", "handled")
            .send(),
    );
    let fake = harness.fake(0).await;
    let command = fake.wait_for_command("steer").await;
    fake.push_event(assistant("original reply")).await;
    fake.push_event(settled()).await;
    fake.push_event(json!({ "type": "agent_start" })).await;
    fake.push_event(assistant("orphan reply")).await;
    fake.push_event(json!({
        "type": "compaction_end",
        "reason": "threshold",
        "aborted": false,
        "result": { "summary": "orphan compaction", "firstKeptEntryId": "entry-1", "tokensBefore": 50 },
    }))
    .await;
    if independent_settled {
        fake.push_event(settled()).await;
    }
    wait_until("publish the original reply", || {
        serde_json::to_string(&published.rows())
            .unwrap()
            .contains("original reply")
    })
    .await;
    settle_io().await;
    assert!(
        run_ended(&published).is_empty(),
        "settled={independent_settled}"
    );
    fake.push_event(json!({
        "type": "response",
        "command": "steer",
        "id": command["id"],
        "success": true,
        "data": { "disposition": "handled" },
    }))
    .await;
    assert_eq!(joined(steering).await, json!({ "kind": "accepted" }));
    joined(turn).await.unwrap();
    assert_eq!(
        json!(run_ended(&published)),
        json!([{
            "type": "run-ended",
            "runId": "reserved-settle",
            "outcome": "finished",
            "finalResponse": { "type": "text", "text": "original reply" },
        }])
    );
    let events = serde_json::to_string(&published.events()).unwrap();
    assert!(!events.contains("orphan"), "{events}");
    fake.wait_killed().await;

    let (request, _next) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
    let next = spawn_turn(runtime.clone(), request);
    harness.wait_for_active(SESSION_ID).await;
    assert_eq!(harness.spawn_count(), 2);
    let replacement = harness.fake(1).await;
    replacement.push_event(settled()).await;
    joined(next).await.unwrap();
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn settles_handled_steering_with_late_independent() {
    for settle_before_response in [false, true] {
        for queue in ["empty", "steering", "followUp"] {
            LocalSet::new()
                .run_until(handled_steering_with_late_input(
                    settle_before_response,
                    queue,
                ))
                .await;
        }
    }
}

async fn handled_steering_with_late_input(settle_before_response: bool, queue: &'static str) {
    let context = format!("late={settle_before_response} independent={queue}");
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    harness.write_session_file(SESSION_ID, "").await;
    let (request, published) = harness.resume(
        ExecutionOptions {
            run_id: Some("handled-steer"),
            spawn: Some(json!({ "steer": "hold", "steerDisposition": "handled" })),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    let turn = spawn_turn(runtime.clone(), request);
    harness.wait_for_active(SESSION_ID).await;
    let steering = launch(
        harness
            .steer(runtime.clone(), "handled input", "handled")
            .send(),
    );
    let fake = harness.fake(0).await;
    let command = fake.wait_for_command("steer").await;
    let independent = json!(["independent input"]);
    let empty = json!([]);
    fake.push_event(queue_update(
        if queue == "steering" {
            independent.clone()
        } else {
            empty.clone()
        },
        if queue == "followUp" {
            independent
        } else {
            empty
        },
    ))
    .await;
    if settle_before_response {
        fake.push_event(settled()).await;
    }
    fake.push_event(json!({
        "type": "response",
        "command": "steer",
        "id": command["id"],
        "success": true,
        "data": { "disposition": "handled" },
    }))
    .await;
    assert_eq!(
        joined(steering).await,
        json!({ "kind": "accepted" }),
        "{context}"
    );
    if !settle_before_response {
        assert!(runtime.is_running(SESSION_ID), "{context}");
        assert_eq!(json!(published.events()), json!([]), "{context}");
        fake.push_event(settled()).await;
    }
    joined(turn).await.unwrap();
    if queue == "empty" {
        settle_io().await;
        assert!(!fake.killed(), "{context}");
    } else {
        fake.wait_killed().await;
    }
    assert_eq!(
        json!(published.events()),
        json!([{ "type": "run-ended", "runId": "handled-steer", "outcome": "finished" }]),
        "{context}"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn does_not_infer_delivery_of_transformed_queued_steering_late() {
    for settle_before_response in [false, true] {
        LocalSet::new()
            .run_until(transformed_queued_steering(settle_before_response))
            .await;
    }
}

async fn transformed_queued_steering(settle_before_response: bool) {
    let context = format!("late={settle_before_response}");
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    harness.write_session_file(SESSION_ID, "").await;
    let (request, _events) = harness.resume(
        ExecutionOptions {
            spawn: Some(json!({ "steer": "hold", "steerText": "transformed" })),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    let turn = spawn_turn(runtime.clone(), request);
    harness.wait_for_active(SESSION_ID).await;
    let steering = launch(
        harness
            .steer(runtime.clone(), "original", "transformed")
            .send(),
    );
    let fake = harness.fake(0).await;
    let command = fake.wait_for_command("steer").await;
    fake.push_event(queue_update(json!([]), json!([]))).await;
    fake.push_event(json!({
        "type": "message_end",
        "message": { "role": "user", "content": "transformed" },
    }))
    .await;
    if settle_before_response {
        fake.push_event(settled()).await;
    }
    fake.push_event(json!({
        "type": "response",
        "command": "steer",
        "id": command["id"],
        "success": true,
        "data": { "disposition": "queued" },
    }))
    .await;
    let result = joined(steering).await;
    if settle_before_response {
        assert_matches(&result, &json!({ "kind": "failed", "outcome": "unknown" }));
    } else {
        assert_matches(&result, &json!({ "kind": "accepted" }));
    }
    if !settle_before_response {
        fake.push_event(settled()).await;
    }
    joined(turn).await.unwrap();
    if settle_before_response {
        fake.wait_killed().await;
    } else {
        settle_io().await;
        assert!(!fake.killed(), "{context}");
    }
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn retires_on_a_malformed_steer_disposition() {
    for disposition in ["started", "invalid", "undefined"] {
        LocalSet::new()
            .run_until(malformed_steer_disposition(disposition))
            .await;
    }
}

async fn malformed_steer_disposition(disposition: &'static str) {
    let harness = Harness::new(None).await;
    let (runtime, fake, turn) = active_turn(&harness, json!({ "steer": "hold" })).await;
    let steering = launch(harness.steer(runtime.clone(), "input", "malformed").send());
    let command = fake.wait_for_command("steer").await;
    let mut data = json!({ "disposition": disposition });
    if disposition == "undefined" {
        data = json!({});
    }
    fake.push_event(json!({
        "type": "response",
        "command": "steer",
        "id": command["id"],
        "success": true,
        "data": data,
    }))
    .await;
    let result = joined(steering).await;
    assert!(
        matches(&result, &json!({ "kind": "failed", "outcome": "unknown" })),
        "{disposition}: {result}"
    );
    joined(turn).await.unwrap();
    fake.wait_killed().await;
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn final_response_during_preparation_rejects_before_writing_a_steer() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({})).await;
            let (release, held) = oneshot::channel::<()>();
            let held = Rc::new(RefCell::new(Some(held)));
            let preparing = held.clone();
            let prepare: Delivery = Rc::new(move || {
                let held = held.borrow_mut().take().unwrap();
                Box::pin(async move {
                    held.await.unwrap();
                    Ok(())
                })
            });
            let steering = launch(
                harness
                    .steer(runtime.clone(), "synthetic reply", "m-final")
                    .prepare(prepare)
                    .send(),
            );
            wait_until("start preparing steering", || preparing.borrow().is_none()).await;
            fake.push_event(assistant("final response")).await;
            wait_until("close steering before settlement", || {
                runtime.capture_steer_target(SESSION_ID).is_none()
            })
            .await;
            release.send(()).unwrap();
            assert_matches(
                &joined(steering).await,
                &json!({ "kind": "rejected", "reason": "turn-changed" }),
            );
            assert!(fake.command("steer").is_none());
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            assert!(!fake.killed());
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn defers_settlement_while_a_steer_delivery_is_reserved() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-held-steer"),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;

            let (release, released) = oneshot::channel::<()>();
            let released = Rc::new(RefCell::new(Some(released)));
            let preparing = released.clone();
            let prepare = Rc::new(move || -> LocalBoxFuture<'static, ExecutorResult<()>> {
                let released = released
                    .borrow_mut()
                    .take()
                    .expect("delivery is prepared once");
                Box::pin(async move {
                    let _ = released.await;
                    Ok(())
                })
            });
            let steer_promise = launch(
                harness
                    .steer(runtime.clone(), "held steer", "m-1")
                    .prepare(prepare)
                    .send(),
            );
            let fake = harness.fake(0).await;
            wait_until("reserve steer delivery", || preparing.borrow().is_none()).await;
            assert!(runtime.capture_steer_target(SESSION_ID).is_some());

            fake.push_event(settled()).await;
            wait_until("observe settlement during steer delivery", || {
                runtime.capture_steer_target(SESSION_ID).is_none()
            })
            .await;
            assert_eq!(json!(published.events()), json!([]));

            release.send(()).unwrap();
            assert_matches(
                &joined(steer_promise).await,
                &json!({ "kind": "rejected", "reason": "turn-changed" }),
            );
            joined(turn).await.unwrap();
            assert_eq!(
                json!(published.events()),
                json!([{ "type": "run-ended", "runId": "run-held-steer", "outcome": "finished" }])
            );
            assert!(!fake.killed());
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn classifies_provider_steer_rejections_instead_of_reporting_unknown() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let (runtime, fake, turn) = active_turn(&harness, json!({ "steer": "reject" })).await;
            let result = harness
                .steer(runtime.clone(), "rejected steer", "m-1")
                .send()
                .await;
            assert_eq!(result["kind"], "rejected");
            assert_eq!(result["reason"], "invalid-input");

            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}
