use garcon_agent_pi::lazy_runtime::PiRuntime;
use garcon_interface::native_history::NativeSessionAvailability::{Present, Unknown};
use serde_json::json;
use tokio::{fs, task::LocalSet};

use super::harness::{
    ExecutionOptions, Harness, SESSION_ID, assert_contains, assert_matches, assistant, joined,
    matches, run_ended, settle_io, settled, spawn_turn, wait_until,
};

#[tokio::test]
async fn binds_a_fast_prompt_in_wire_order_without_consuming_an_earlier_settlement() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("fast-prompt"),
                    spawn: Some(json!({ "prompt": "hold" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            let fake = harness.fake(0).await;
            let command = fake.wait_for_command("prompt").await;
            fake.push_event(settled()).await;
            settle_io().await;
            assert_eq!(json!(published.events()), json!([]));
            fake.push_raw(vec![
                json!({
                    "type": "response",
                    "command": "prompt",
                    "id": command["id"],
                    "success": true,
                    "data": { "disposition": "started" },
                }),
                json!({ "type": "agent_start" }),
                json!({
                    "type": "message_end",
                    "message": {
                        "role": "assistant",
                        "content": [{ "type": "text", "text": "final" }],
                        "stopReason": "stop",
                    },
                }),
                json!({ "type": "message_end", "message": { "role": "system", "content": [] } }),
                settled(),
            ])
            .await;
            joined(turn).await.unwrap();
            assert_matches(
                &published.last(),
                &json!({
                    "type": "run-ended",
                    "outcome": "finished",
                    "finalResponse": { "type": "text", "text": "final" },
                }),
            );
            assert!(!fake.killed());
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn settles_a_handled_prompt_with_independent_work() {
    for independent in ["none", "running", "settled"] {
        LocalSet::new()
            .run_until(handled_prompt_with_independent_work(independent))
            .await;
    }
}

async fn handled_prompt_with_independent_work(independent: &'static str) {
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    harness.write_session_file(SESSION_ID, "").await;
    let (request, published) = harness.resume(
        ExecutionOptions {
            run_id: Some("handled-prompt"),
            spawn: Some(json!({ "prompt": "hold" })),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    let turn = spawn_turn(runtime.clone(), request);
    let fake = harness.fake(0).await;
    let command = fake.wait_for_command("prompt").await;
    if independent != "none" {
        fake.push_event(json!({ "type": "agent_start" })).await;
    }
    if independent == "settled" {
        fake.push_event(settled()).await;
    }
    settle_io().await;
    assert_eq!(json!(published.events()), json!([]), "{independent}");
    fake.push_event(json!({
        "type": "response",
        "command": "prompt",
        "id": command["id"],
        "success": true,
        "data": { "disposition": "handled" },
    }))
    .await;
    if independent == "running" {
        published.wait_for_steerable(1).await;
        assert_eq!(json!(published.events()), json!([]), "{independent}");
        assert!(runtime.is_running(SESSION_ID), "{independent}");
        fake.push_event(settled()).await;
    }
    joined(turn).await.unwrap();
    assert_eq!(
        json!(published.events()),
        json!([{ "type": "run-ended", "runId": "handled-prompt", "outcome": "finished" }]),
        "{independent}"
    );
    assert!(!fake.killed(), "{independent}");
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn defers_file_probes_during_an_initial_turn_before_pi_writes_history() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, published) = harness.start(ExecutionOptions::default());
            let started = runtime.start_session(request).await.unwrap();
            let id = &started.agent_session_id;
            harness.wait_for_active(id).await;
            assert!(!fs::try_exists(started.native_path.unwrap()).await.unwrap());
            assert_eq!(runtime.session_availability("chat-1", id), Some(Unknown));
            let fake = harness.fake(0).await;
            fake.push_event(assistant("reply")).await;
            published.wait_for_events(1).await;
            assert_eq!(runtime.session_availability("chat-1", id), Some(Unknown));
            fake.push_event(settled()).await;
            wait_until("finish the initial turn", || !runtime.is_running(id)).await;
            assert_eq!(runtime.session_availability("chat-1", id), None);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reuses_a_handled_only_initial_session_before_pi_writes_its_first_conversation() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions {
                spawn: Some(json!({ "promptDisposition": "handled" })),
                ..Default::default()
            });
            let started = runtime.start_session(request).await.unwrap();
            let id = &started.agent_session_id;
            let fake = harness.fake(0).await;
            wait_until("finish the handled initial turn", || {
                !runtime.is_running(id)
            })
            .await;
            assert_eq!(runtime.session_availability("chat-1", id), Some(Present));
            assert_eq!(runtime.session_availability("chat-2", id), None);

            fake.set_behavior(json!({ "promptDisposition": "started" }))
                .await;
            let (request, _next) = harness.resume(
                ExecutionOptions {
                    chat_id: Some("chat-2"),
                    ..Default::default()
                },
                id,
                started.native_path,
            );
            let next = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(id).await;
            assert_eq!(runtime.session_availability("chat-2", id), Some(Unknown));
            assert_eq!(harness.spawn_count(), 1);
            fake.push_event(assistant("reply")).await;
            fake.push_event(settled()).await;
            joined(next).await.unwrap();
            assert_eq!(runtime.session_availability("chat-2", id), None);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn retires_unowned_extension_work_that_starts_after_a_handled_prompt_completes() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, _unused) = harness.resume(
                ExecutionOptions {
                    spawn: Some(json!({ "promptDisposition": "handled" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            runtime.run_turn(request).await.unwrap();
            let fake = harness.fake(0).await;
            fake.push_event(json!({ "type": "agent_start" })).await;
            fake.wait_killed().await;

            let (request, _next) = harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let next = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            assert_eq!(harness.spawn_count(), 2);
            let replacement = harness.fake(1).await;
            replacement.push_event(settled()).await;
            joined(next).await.unwrap();
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn retires_input_queued_after_a_handled_prompt_completes() {
    for queue in ["steering", "followUp"] {
        LocalSet::new().run_until(retires_queued_input(queue)).await;
    }
}

async fn retires_queued_input(queue: &'static str) {
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    harness.write_session_file(SESSION_ID, "").await;
    let (request, _unused) = harness.resume(
        ExecutionOptions {
            spawn: Some(json!({ "promptDisposition": "handled" })),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    runtime.run_turn(request).await.unwrap();
    let fake = harness.fake(0).await;
    let mut update = json!({ "type": "queue_update", "steering": [], "followUp": [] });
    update[queue] = json!(["unowned input"]);
    fake.push_event(update).await;
    fake.wait_killed().await;
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn fails_and_retires_an_invalid_prompt_acceptance() {
    for disposition in ["queued", "invalid", "undefined", "concurrent-started"] {
        LocalSet::new()
            .run_until(invalid_prompt_acceptance(disposition))
            .await;
    }
}

async fn invalid_prompt_acceptance(disposition: &'static str) {
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    harness.write_session_file(SESSION_ID, "").await;
    let (request, published) = harness.resume(
        ExecutionOptions {
            run_id: Some("invalid-prompt"),
            spawn: Some(json!({ "prompt": "hold" })),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    let turn = spawn_turn(runtime.clone(), request);
    let fake = harness.fake(0).await;
    let command = fake.wait_for_command("prompt").await;
    if disposition == "concurrent-started" {
        fake.push_event(json!({ "type": "agent_start" })).await;
    }
    let accepted = if disposition == "concurrent-started" {
        "started"
    } else {
        disposition
    };
    let mut data = json!({ "disposition": accepted });
    if disposition == "undefined" {
        data = json!({});
    }
    fake.push_raw(vec![
        json!({
            "type": "response",
            "command": "prompt",
            "id": command["id"],
            "success": true,
            "data": data,
        }),
        settled(),
    ])
    .await;
    assert!(joined(turn).await.is_err(), "{disposition}");
    published.wait_for_events(1).await;
    let events = published.events();
    assert_eq!(events.len(), 1, "{disposition}: {events:?}");
    assert!(
        matches(
            &events[0],
            &json!({ "type": "run-ended", "outcome": "failed" })
        ),
        "{disposition}: {}",
        events[0]
    );
    fake.wait_killed().await;
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn fails_the_turn_and_retires_the_session_when_pi_rejects_the_prompt() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-rejected"),
                    spawn: Some(json!({ "prompt": "reject" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let error = runtime.run_turn(request).await.unwrap_err();
            assert!(
                error.to_string().contains("scripted prompt rejection"),
                "{error}"
            );
            published.wait_for_events(1).await;
            let fake = harness.fake(0).await;
            fake.wait_killed().await;
            let events = published.events();
            assert_eq!(events.len(), 1);
            assert_matches(
                &events[0],
                &json!({
                    "type": "run-ended",
                    "runId": "run-rejected",
                    "outcome": "failed",
                    "error": { "code": "PROVIDER_FAILURE" },
                }),
            );
            assert_contains(&events[0]["error"]["message"], "scripted prompt rejection");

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
async fn fails_the_turn_when_the_process_exits_unexpectedly_mid_run() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-exit"),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            fake.close(7).await;
            joined(turn).await.unwrap();
            assert_eq!(
                json!(published.events()),
                json!([{
                    "type": "run-ended",
                    "runId": "run-exit",
                    "outcome": "failed",
                    "error": {
                        "code": "PROVIDER_FAILURE",
                        "message": "Pi process exited before completion (code 7)",
                    },
                }])
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn routes_tool_and_assistant_events_and_settles_only_on_agent_settled() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-turn"),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            fake.push_event(json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [
                        { "type": "toolCall", "id": "call-1", "name": "bash", "arguments": { "command": "echo hi" } },
                    ],
                    "stopReason": "toolUse",
                    "timestamp": 0,
                },
            }))
            .await;
            fake.push_event(json!({
                "type": "tool_execution_start",
                "toolCallId": "call-1",
                "toolName": "bash",
                "args": { "command": "echo hi" },
            }))
            .await;
            fake.push_event(json!({
                "type": "tool_execution_end",
                "toolCallId": "call-1",
                "result": { "content": [{ "type": "text", "text": "hi" }] },
                "isError": false,
                "durationMs": 42,
            }))
            .await;
            fake.push_event(json!({
                "type": "message_end",
                "message": {
                    "role": "toolResult",
                    "toolCallId": "call-1",
                    "durationMs": 42,
                    "content": [{ "type": "text", "text": "hi" }],
                    "timestamp": 0,
                },
            }))
            .await;
            wait_until("publish the tool rows", || published.rows().len() == 2).await;
            assert!(run_ended(&published).is_empty());

            fake.push_event(assistant("done")).await;
            wait_until("publish the final row", || published.rows().len() == 3).await;
            assert!(run_ended(&published).is_empty());

            fake.push_event(json!({ "type": "agent_end", "messages": [] })).await;
            settle_io().await;
            assert!(run_ended(&published).is_empty());

            fake.push_event(json!({ "type": "agent_settled", "aborted": false }))
                .await;
            joined(turn).await.unwrap();
            assert_eq!(
                json!(run_ended(&published)),
                json!([{
                    "type": "run-ended",
                    "runId": "run-turn",
                    "outcome": "finished",
                    "finalResponse": { "type": "text", "text": "done" },
                }])
            );
            assert_eq!(published.rows().len(), 3);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn captures_multipart_finals_only_from_a_successful_last_assistant() {
    for stop_reason in ["stop", "toolUse", "error", "aborted"] {
        LocalSet::new()
            .run_until(multipart_final(stop_reason))
            .await;
    }
}

async fn multipart_final(stop_reason: &'static str) {
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    harness.write_session_file(SESSION_ID, "").await;
    let (request, published) = harness.resume(
        ExecutionOptions {
            run_id: Some("run-final"),
            ..Default::default()
        },
        SESSION_ID,
        None,
    );
    let turn = spawn_turn(runtime.clone(), request);
    harness.wait_for_active(SESSION_ID).await;
    let fake = harness.fake(0).await;
    fake.push_event(json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "stopReason": "stop",
            "content": [{ "type": "text", "text": "Earlier progress." }],
        },
    }))
    .await;
    fake.push_event(json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "stopReason": stop_reason,
            "content": [
                { "type": "text", "text": "Final A." },
                { "type": "thinking", "thinking": "Private reasoning." },
                { "type": "text", "text": "Final B.\r" },
            ],
        },
    }))
    .await;
    fake.push_event(json!({
        "type": "agent_settled",
        "aborted": stop_reason == "aborted",
    }))
    .await;
    joined(turn).await.unwrap();

    let terminal = published.last();
    let outcome = if matches!(stop_reason, "error" | "aborted") {
        "failed"
    } else {
        "finished"
    };
    assert!(
        matches(
            &terminal,
            &json!({ "type": "run-ended", "outcome": outcome })
        ),
        "{stop_reason}: {terminal}"
    );
    if stop_reason == "stop" {
        assert_eq!(
            terminal["finalResponse"],
            json!({ "type": "text", "text": "Final A.\n\nFinal B.\r" })
        );
    } else {
        assert!(
            terminal.get("finalResponse").is_none(),
            "{stop_reason}: {terminal}"
        );
    }
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn publishes_successful_live_compactions_through_the_active_turn() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-compaction"),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            fake.push_event(json!({
                "type": "compaction_end",
                "reason": "threshold",
                "aborted": false,
                "result": {
                    "summary": "Threshold summary",
                    "tokensBefore": 96_000,
                    "estimatedTokensAfter": 18_000,
                },
            }))
            .await;
            fake.push_event(json!({
                "type": "compaction_end",
                "reason": "overflow",
                "aborted": false,
                "result": { "summary": "Overflow summary", "tokensBefore": 101_000 },
            }))
            .await;
            fake.push_event(json!({
                "type": "compaction_end",
                "reason": "manual",
                "aborted": false,
                "result": { "summary": "Manual summary", "tokensBefore": 42_000 },
            }))
            .await;
            fake.push_event(json!({
                "type": "compaction_end",
                "reason": "threshold",
                "aborted": true,
                "result": { "summary": "Aborted", "tokensBefore": 50_000 },
            }))
            .await;
            fake.push_event(json!({
                "type": "compaction_end",
                "reason": "overflow",
                "aborted": false,
            }))
            .await;
            fake.push_event(json!({
                "type": "compaction_end",
                "reason": "threshold",
                "aborted": false,
                "result": { "summary": "Malformed", "tokensBefore": "many" },
            }))
            .await;
            wait_until("publish the live compactions", || {
                published.rows().len() == 3
            })
            .await;
            let compactions = || {
                published
                    .rows()
                    .into_iter()
                    .map(|row| row["message"].clone())
                    .filter(|message| message["type"] == "compaction")
                    .collect::<Vec<_>>()
            };
            assert_matches(
                &json!(compactions()),
                &json!([
                    {
                        "trigger": "auto",
                        "summary": "Threshold summary",
                        "preTokens": 96_000,
                        "postTokens": 18_000,
                    },
                    { "trigger": "auto", "summary": "Overflow summary", "preTokens": 101_000 },
                    { "trigger": "manual", "summary": "Manual summary", "preTokens": 42_000 },
                ]),
            );

            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            fake.push_event(json!({
                "type": "compaction_end",
                "reason": "threshold",
                "aborted": false,
                "result": { "summary": "Unowned", "tokensBefore": 60_000 },
            }))
            .await;
            settle_io().await;
            assert_eq!(published.rows().len(), 3);
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn settles_a_tool_only_turn_without_waiting_for_native_persistence() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let path = harness.write_session_file(SESSION_ID, "").await;
            let (request, _turn_events) =
                harness.resume(ExecutionOptions::default(), SESSION_ID, Some(path.clone()));
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            fake.push_event(json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{ "type": "toolCall", "id": "call-1", "name": "bash", "arguments": { "command": "true" } }],
                    "stopReason": "toolUse",
                    "timestamp": 0,
                },
            }))
            .await;
            fake.push_event(json!({
                "type": "message_end",
                "message": {
                    "role": "toolResult",
                    "content": [{ "type": "text", "text": "" }],
                    "toolCallId": "call-1",
                    "timestamp": 0,
                },
            }))
            .await;
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();

            assert_eq!(fs::read_to_string(&path).await.unwrap(), "");
            runtime.shutdown().await.unwrap();
        })
        .await;
}
