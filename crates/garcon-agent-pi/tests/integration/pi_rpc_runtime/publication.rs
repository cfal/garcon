//! Publication routes and diagnostics: which operation receives each event,
//! what the runtime logs, and how Stop and shutdown end a turn.

use std::rc::Rc;

use garcon_agent_pi::lazy_runtime::PiRuntime;
use garcon_agents_common::execution::runtime_events::AgentRuntimeOperation;
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::harness::{
    ExecutionOptions, Harness, Level, SESSION_ID, assert_matches, assistant, joined, settle_io,
    settled, spawn_turn, wait_until,
};

#[tokio::test]
async fn tlv5_l07_03_pi_unit_01_publishes_sequential_turns_through_the_concrete_operation_that_started_each_turn()
 {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, first) = harness.start(ExecutionOptions {
                run_id: Some("run-a"),
                ..Default::default()
            });
            let started = runtime.start_session(request).await.unwrap();
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            harness.write_session_file(SESSION_ID, "").await;

            fake.push_event(assistant("from operation A")).await;
            fake.push_event(settled()).await;
            first.wait_for_events(2).await;

            let (request, second) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-b"),
                    chat_id: Some("chat-1"),
                    ..Default::default()
                },
                &started.agent_session_id,
                started.native_path.clone(),
            );
            let second_turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            fake.push_event(assistant("from operation B")).await;
            fake.push_event(settled()).await;
            joined(second_turn).await.unwrap();

            let shape = |events: &[Value]| {
                events
                    .iter()
                    .map(|event| {
                        json!([
                            event["type"],
                            event.get("runId").cloned().unwrap_or(Value::Null)
                        ])
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                json!(shape(&first.events())),
                json!([["rows", null], ["run-ended", "run-a"]])
            );
            assert_eq!(
                json!(shape(&second.events())),
                json!([["rows", null], ["run-ended", "run-b"]])
            );
            let first_events = serde_json::to_string(&first.events()).unwrap();
            assert!(
                first_events.contains("from operation A")
                    && !first_events.contains("from operation B"),
                "{first_events}"
            );
            let second_events = serde_json::to_string(&second.events()).unwrap();
            assert!(
                second_events.contains("from operation B")
                    && !second_events.contains("from operation A"),
                "{second_events}"
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_04_pi_unit_01_keeps_an_active_turn_route_when_another_chat_collides_on_the_same_native_session()
 {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, first) = harness.start(ExecutionOptions {
                run_id: Some("run-a"),
                chat_id: Some("chat-a"),
                ..Default::default()
            });
            let started = runtime.start_session(request).await.unwrap();
            let (colliding, colliding_events) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-b"),
                    chat_id: Some("chat-b"),
                    ..Default::default()
                },
                &started.agent_session_id,
                started.native_path.clone(),
            );
            harness.wait_for_active(SESSION_ID).await;

            let error = runtime.run_turn(colliding).await.unwrap_err();
            assert!(error.to_string().contains("already running"), "{error}");

            let fake = harness.fake(0).await;
            fake.push_event(assistant("still belongs to A")).await;
            fake.push_event(settled()).await;
            first.wait_for_events(2).await;
            let events = serde_json::to_string(&first.events()).unwrap();
            assert!(events.contains("still belongs to A"), "{events}");
            assert_matches(
                &first.last(),
                &json!({ "type": "run-ended", "runId": "run-a" }),
            );
            assert_eq!(json!(colliding_events.events()), json!([]));
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_05_pi_unit_01_logs_and_drops_a_message_emitted_without_an_active_turn() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, operation) = harness.start(ExecutionOptions {
                run_id: Some("run-a"),
                ..Default::default()
            });
            runtime.start_session(request).await.unwrap();
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            fake.push_event(settled()).await;
            operation.wait_for_events(1).await;
            fake.push_event(assistant("unnamed late output")).await;
            settle_io().await;

            assert_eq!(
                json!(operation.events()),
                json!([{ "type": "run-ended", "runId": "run-a", "outcome": "finished" }])
            );
            assert!(
                harness
                    .logger()
                    .warnings()
                    .iter()
                    .any(|(message, _)| message == "Ignoring Pi message without an active turn"),
                "{:?}",
                harness.logger().warnings()
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn keeps_malformed_output_and_stderr_content_out_of_diagnostics() {
    LocalSet::new()
        .run_until(async {
            let private_content = "private-pi-transcript-content";
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, _unused) = harness.start(ExecutionOptions::default());
            runtime.start_session(request).await.unwrap();
            let fake = harness.fake(0).await;
            fake.push_raw_line(&format!("{{{private_content}")).await;
            fake.push_stderr(&format!("{private_content}\n")).await;
            fake.push_event(settled()).await;
            wait_until("log the malformed line and the stderr line", || {
                harness
                    .logger()
                    .warnings()
                    .iter()
                    .any(|(message, _)| message == "Pi emitted malformed RPC JSON")
                    && harness.logger().calls().iter().any(|(level, message, _)| {
                        *level == Level::Info && message == "Pi stderr output"
                    })
            })
            .await;
            runtime.shutdown().await.unwrap();

            let diagnostics = harness.logger().diagnostics();
            assert!(!diagnostics.contains(private_content), "{diagnostics}");
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_08_pi_unit_01_contains_a_closed_publisher_and_keeps_the_native_session_reusable()
{
    LocalSet::new().run_until(closed_publisher()).await;
}

async fn closed_publisher() {
    let harness = Harness::new(None).await;
    let runtime = harness.runtime();
    let (mut request, _unused) = harness.start(ExecutionOptions {
        run_id: Some("run-stale"),
        ..Default::default()
    });
    request.execution.operation = AgentRuntimeOperation {
        run_id: "run-stale".to_owned(),
        publish: Rc::new(|_| panic!("Transcript producer sink is closed")),
    };
    let started = runtime.start_session(request).await.unwrap();
    harness.wait_for_active(SESSION_ID).await;
    let fake = harness.fake(0).await;

    fake.push_event(assistant("rejected stale output")).await;
    fake.push_event(settled()).await;
    wait_until("end the turn whose publisher is closed", || {
        !runtime.is_running(SESSION_ID)
    })
    .await;
    let warnings = || {
        harness
            .logger()
            .warnings()
            .into_iter()
            .map(|(message, fields)| json!([message, fields["eventType"], fields["error"]]))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        json!(warnings()),
        json!([
            [
                "Pi publisher rejected an event",
                "steerable",
                "Transcript producer sink is closed"
            ],
            [
                "Pi publisher rejected an event",
                "rows",
                "Transcript producer sink is closed"
            ],
            [
                "Pi publisher rejected an event",
                "run-ended",
                "Transcript producer sink is closed"
            ],
        ])
    );

    harness.write_session_file(SESSION_ID, "").await;
    let (request, current) = harness.resume(
        ExecutionOptions {
            run_id: Some("run-current"),
            chat_id: Some("chat-1"),
            ..Default::default()
        },
        &started.agent_session_id,
        started.native_path.clone(),
    );
    let current_turn = spawn_turn(runtime.clone(), request);
    harness.wait_for_active(SESSION_ID).await;
    fake.push_event(assistant("accepted current output")).await;
    fake.push_event(settled()).await;
    joined(current_turn).await.unwrap();

    let events = current.events();
    let kinds = || {
        events
            .iter()
            .map(|event| event["type"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(json!(kinds()), json!(["rows", "run-ended"]));
    assert_matches(
        &events[0],
        &json!({
            "type": "rows",
            "rows": [{ "message": { "type": "assistant-message", "content": "accepted current output" } }],
        }),
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_kills_the_process_emits_one_stop_terminal_and_resolves_the_turn() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-stop"),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;

            assert!(runtime.is_running(SESSION_ID));
            assert!(runtime.abort(SESSION_ID).await.unwrap());
            joined(turn).await.unwrap();
            assert_eq!(
                json!(published.events()),
                json!([{ "type": "run-ended", "runId": "run-stop", "outcome": "finished" }])
            );
            let fake = harness.fake(0).await;
            fake.wait_killed().await;
            assert!(!runtime.is_running(SESSION_ID));

            // The next turn respawns on the same session file.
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
async fn stops_a_resumed_turn_while_prompt_preflight_is_still_pending() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, _turn_events) = harness.resume(
                ExecutionOptions {
                    spawn: Some(json!({ "prompt": "hold" })),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            let fake = harness.fake(0).await;
            fake.wait_for_command("prompt").await;

            assert!(runtime.is_running(SESSION_ID));
            assert!(runtime.capture_steer_target(SESSION_ID).is_none());
            assert!(runtime.abort(SESSION_ID).await.unwrap());
            joined(turn).await.unwrap();
            fake.wait_killed().await;
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn logs_unsupported_extension_ui_requests_without_wedging_event_routing() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, _turn_events) =
                harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;

            fake.push_event(json!({ "type": "extension_ui_request", "method": "confirm" }))
                .await;
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            assert!(
                harness.logger().warnings().iter().any(|(message, fields)| {
                    message == "Pi extension requested unsupported RPC UI"
                        && fields["method"] == "confirm"
                }),
                "{:?}",
                harness.logger().warnings()
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn drains_fragmented_stderr_lines_through_the_logger() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, _turn_events) =
                harness.resume(ExecutionOptions::default(), SESSION_ID, None);
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;

            fake.push_stderr("first line\npartial").await;
            fake.push_stderr(" line\n").await;
            fake.push_event(settled()).await;
            joined(turn).await.unwrap();
            let stderr_fields = || {
                harness
                    .logger()
                    .calls()
                    .into_iter()
                    .filter(|(level, _, _)| *level == Level::Info)
                    .map(|(_, _, fields)| fields)
                    .collect::<Vec<_>>()
            };
            wait_until("drain both stderr lines", || stderr_fields().len() == 2).await;

            assert_eq!(
                json!(stderr_fields()),
                json!([
                    { "sessionId": "pi-session-1", "lineLength": 10.0 },
                    { "sessionId": "pi-session-1", "lineLength": 12.0 },
                ])
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn shuts_down_by_settling_active_turns_and_killing_every_process() {
    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            harness.write_session_file(SESSION_ID, "").await;
            let (request, published) = harness.resume(
                ExecutionOptions {
                    run_id: Some("run-shutdown"),
                    ..Default::default()
                },
                SESSION_ID,
                None,
            );
            let turn = spawn_turn(runtime.clone(), request);
            harness.wait_for_active(SESSION_ID).await;
            runtime.shutdown().await.unwrap();
            joined(turn).await.unwrap();
            let fake = harness.fake(0).await;
            fake.wait_killed().await;
            assert_eq!(json!(published.events()), json!([]));
            assert!(runtime.running_sessions().is_empty());
            assert!(runtime.capture_steer_target(SESSION_ID).is_none());
        })
        .await;
}

#[tokio::test]
async fn contains_a_panicking_event_handler_and_keeps_reading_the_turn() {
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            let harness = Harness::new(None).await;
            let runtime = harness.runtime();
            let (request, events) = harness.start(ExecutionOptions {
                run_id: Some("run-a"),
                ..Default::default()
            });
            runtime.start_session(request).await.unwrap();
            harness.wait_for_active(SESSION_ID).await;
            let fake = harness.fake(0).await;
            harness.write_session_file(SESSION_ID, "").await;

            let failed = || {
                harness
                    .logger()
                    .warnings()
                    .into_iter()
                    .filter(|(message, _)| message == "Pi RPC event handling failed")
                    .collect::<Vec<_>>()
            };
            let fault = test_fault::arm_once("pi_rpc_runtime.route_event");
            fake.push_event(assistant("dropped by the panic")).await;
            wait_until("contain the panicking handler", || !failed().is_empty()).await;
            drop(fault);
            fake.push_event(assistant("kept")).await;
            fake.push_event(settled()).await;
            events.wait_for_events(2).await;

            let failed = failed();
            assert_eq!(failed.len(), 1);
            assert_eq!(failed[0].1["eventType"], assistant("")["type"]);
            assert_eq!(
                failed[0].1["error"],
                "test fault at pi_rpc_runtime.route_event"
            );
            assert!(
                failed[0].1["backtrace"]
                    .as_str()
                    .is_some_and(|trace| !trace.is_empty())
            );
            let published = serde_json::to_string(&events.events()).unwrap();
            assert!(
                published.contains("kept") && !published.contains("dropped by the panic"),
                "{published}"
            );
            wait_until("end the turn", || !runtime.is_running(SESSION_ID)).await;
            runtime.shutdown().await.unwrap();
        })
        .await;
}
