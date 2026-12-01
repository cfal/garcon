// The steering titles of `cli-runtime.test.js`.

use garcon_agents_common::execution::runtime_events::{RuntimeSteerRequest, RuntimeSteerTarget};
use garcon_interface::{resources::ExecutorResult, services::AgentSteerResult};
use tokio::task::JoinHandle;

use super::*;
use crate::steering::CLAUDE_STEER_IDLE_FENCE_TIMEOUT;

fn steer(
    runtime: &Rc<ClaudeCli>,
    request: RuntimeSteerRequest,
) -> JoinHandle<ExecutorResult<AgentSteerResult>> {
    let runtime = runtime.clone();
    tokio::task::spawn_local(async move { runtime.steering.steer(request).await })
}

fn lifecycle(uuid: &str, state: &str) -> serde_json::Value {
    json!({"type":"command_lifecycle","command_uuid":uuid,"state":state})
}

async fn capture_target(runtime: &ClaudeCli) -> RuntimeSteerTarget {
    let mut target = None;
    until(|| {
        target = runtime.steering.capture_target(SESSION);
        target.is_some()
    })
    .await;
    target.unwrap()
}

async fn settle_turns() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn captures_only_a_started_input_and_prepares_before_one_next_priority_write() {
    let fixture = fixture();
    let preparation = Preparation::new();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        fixture.fake.wait_for_written_user_message().await;
        assert!(fixture.runtime.steering.capture_target(SESSION).is_none());

        let original = enqueue_input_started(&fixture.fake).await;
        assert!(original["uuid"].as_str().is_some_and(|uuid| uuid.len() == 36));
        let target = capture_target(&fixture.runtime).await;
        let mut request = steer_request(Some(target.clone()), preparation.prepare());
        request.input = "/review\nCheck cafe".into();
        request.client_message_id = "00000000-0000-4000-8000-000000000002".into();
        let steering = steer(&fixture.runtime, request);
        until(|| preparation.calls() == 1).await;
        assert_eq!(fixture.fake.user_messages().len(), 1);

        preparation.release();
        assert_eq!(steer_outcome(steering.await.unwrap()), json!({"kind":"accepted"}));
        let frame = fixture.fake.user_messages().pop().unwrap();
        assert!(matches(&frame, &json!({
            "priority":"next","session_id":SESSION,
            "message":{"content":[{"type":"text","text":"The user sent steering guidance for the active task:\n\n/review\nCheck cafe"}]},
        })));
        let uuid = frame["uuid"].as_str().unwrap();
        assert_eq!(uuid.len(), 36);
        assert_ne!(uuid, "00000000-0000-4000-8000-000000000002");
        assert_ne!(Some(uuid), original["uuid"].as_str());
        assert!(!fixture.logger.text().contains("Check cafe"));

        let request = steer_request(Some(target), prepared());
        assert!(matches(
            &steer_outcome(steer(&fixture.runtime, request).await.unwrap()),
            &json!({"kind":"rejected","reason":"no-active-turn"})
        ));

        enqueue_assistant_and_result(&fixture.fake, original["uuid"].as_str().unwrap(), "initial reply");
        fixture.fake.push(lifecycle(uuid, "queued"));
        fixture.fake.push(lifecycle(uuid, "started"));
        enqueue_assistant_and_result(&fixture.fake, uuid, "steered reply");
        fixture.fake.push(lifecycle(uuid, "completed"));
        enqueue_provider_state(&fixture.fake, "idle");
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn settles_deferred_provider_idle_after_steering_completes_without_a_new_state_frame() {
    let fixture = fixture();
    let published = Events::default();
    let preparation = Preparation::new();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-deferred-idle")),
        );
        let original = enqueue_input_started(&fixture.fake).await;
        let target = capture_target(&fixture.runtime).await;
        let steering = steer(
            &fixture.runtime,
            steer_request(Some(target), preparation.prepare()),
        );
        until(|| preparation.calls() == 1).await;

        enqueue_assistant_and_result(
            &fixture.fake,
            original["uuid"].as_str().unwrap(),
            "initial reply",
        );
        enqueue_provider_state(&fixture.fake, "idle");
        until(|| published.messages().len() == 1).await;
        settle_turns().await;
        assert!(published.terminal().is_empty());

        preparation.release();
        assert_eq!(
            steer_outcome(steering.await.unwrap()),
            json!({"kind":"accepted"})
        );
        let native_id = fixture.fake.user_messages().pop().unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_owned();
        fixture.fake.push(lifecycle(&native_id, "queued"));
        fixture.fake.push(lifecycle(&native_id, "started"));
        enqueue_assistant_and_result(&fixture.fake, &native_id, "steered reply");
        fixture.fake.push(lifecycle(&native_id, "completed"));

        turn.await.unwrap().unwrap();
        assert_eq!(
            published.terminal(),
            [(
                "run-deferred-idle".to_owned(),
                Outcome::Finished(Some("steered reply".into()))
            )]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_two_native_steering_uuids_fenced_through_their_terminal_lifecycle() {
    let fixture = fixture();
    let published = Events::default();
    let shared_message_id = "00000000-0000-4000-8000-000000000001";
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-steering-lifecycles")),
        );
        let original = enqueue_input_started(&fixture.fake).await;
        let target = capture_target(&fixture.runtime).await;
        let mut request = steer_request(Some(target), prepared());
        request.input = "first".into();
        request.client_message_id = shared_message_id.into();
        let first = steer(&fixture.runtime, request);
        let mut request =
            steer_request(fixture.runtime.steering.capture_target(SESSION), prepared());
        request.input = "second".into();
        request.client_message_id = shared_message_id.into();
        let second = steer(&fixture.runtime, request);
        assert_eq!(
            steer_outcome(first.await.unwrap()),
            json!({"kind":"accepted"})
        );
        assert_eq!(
            steer_outcome(second.await.unwrap()),
            json!({"kind":"accepted"})
        );
        let messages = fixture.fake.user_messages();
        let (first_frame, second_frame) = (&messages[1], &messages[2]);
        let first_uuid = first_frame["uuid"].as_str().unwrap();
        let second_uuid = second_frame["uuid"].as_str().unwrap();
        assert_ne!(first_uuid, second_uuid);
        assert_ne!(first_uuid, shared_message_id);
        assert_ne!(second_uuid, shared_message_id);

        enqueue_assistant_and_result(
            &fixture.fake,
            original["uuid"].as_str().unwrap(),
            "initial reply",
        );
        for frame in [first_frame, second_frame] {
            fixture
                .fake
                .push(lifecycle(frame["uuid"].as_str().unwrap(), "queued"));
        }
        for frame in [first_frame, second_frame] {
            fixture
                .fake
                .push(lifecycle(frame["uuid"].as_str().unwrap(), "started"));
        }
        enqueue_assistant_and_result(&fixture.fake, second_uuid, "batched reply");
        enqueue_provider_state(&fixture.fake, "idle");
        settle_turns().await;
        assert!(published.terminal().is_empty());

        fixture.fake.push(lifecycle(first_uuid, "completed"));
        settle_turns().await;
        assert!(published.terminal().is_empty());
        fixture.fake.push(lifecycle(second_uuid, "completed"));

        turn.await.unwrap().unwrap();
        assert_eq!(
            published.terminal(),
            [(
                "run-steering-lifecycles".to_owned(),
                Outcome::Finished(Some("batched reply".into()))
            )]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_and_retires_when_accepted_steering_remains_idle_without_starting() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-steering-timeout")),
        );
        let original = enqueue_input_started(&fixture.fake).await;
        let target = capture_target(&fixture.runtime).await;
        assert_eq!(
            steer_outcome(
                steer(&fixture.runtime, steer_request(Some(target), prepared()))
                    .await
                    .unwrap()
            ),
            json!({"kind":"accepted"})
        );

        enqueue_assistant_and_result(
            &fixture.fake,
            original["uuid"].as_str().unwrap(),
            "initial reply",
        );
        enqueue_provider_state(&fixture.fake, "idle");
        until(|| {
            fixture
                .logger
                .fields(
                    "debug",
                    "Claude CLI provider idle deferred for steering work",
                )
                .is_some()
        })
        .await;
        tokio::time::advance(CLAUDE_STEER_IDLE_FENCE_TIMEOUT).await;
        turn.await.unwrap().unwrap();

        assert_eq!(
            published.failures(),
            ["Claude CLI did not make progress on accepted steering input."]
        );
        until(|| fixture.fake.end_count() == 1).await;
        assert_eq!(fixture.fake.end_count(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn releases_an_idle_reservation_when_delivery_preparation_fails() {
    let fixture = fixture();
    let published = Events::default();
    let preparation = Preparation::new();
    run(fixture.spawner.clone(), async {
        let turn = start(
            &fixture.runtime,
            start_request(SESSION, published.operation("run-preparation-failure")),
        );
        let original = enqueue_input_started(&fixture.fake).await;
        let target = capture_target(&fixture.runtime).await;
        let steering = steer(
            &fixture.runtime,
            steer_request(Some(target), preparation.prepare()),
        );
        until(|| preparation.calls() == 1).await;

        enqueue_assistant_and_result(
            &fixture.fake,
            original["uuid"].as_str().unwrap(),
            "initial reply",
        );
        enqueue_provider_state(&fixture.fake, "idle");
        until(|| published.messages().len() == 1).await;
        settle_turns().await;
        assert!(published.terminal().is_empty());

        preparation.fail("delivery preparation failed");
        assert_eq!(
            steering.await.unwrap().unwrap_err().to_string(),
            "delivery preparation failed"
        );
        turn.await.unwrap().unwrap();
        assert_eq!(
            published.terminal(),
            [(
                "run-preparation-failure".to_owned(),
                Outcome::Finished(Some("initial reply".into()))
            )]
        );
        assert_eq!(fixture.fake.user_messages().len(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn classifies_attempted_write_failure_as_unknown_and_kills_the_process() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_input_started(&fixture.fake).await;
        fixture.fake.fails_next_write("steering write failed");

        let target = capture_target(&fixture.runtime).await;
        assert_eq!(steer_outcome(steer(&fixture.runtime, steer_request(Some(target), prepared())).await.unwrap()), json!({
            "kind":"failed","outcome":"unknown","message":"Claude steering delivery could not be confirmed",
        }));
        turn.await.unwrap().unwrap();
        assert_eq!(fixture.fake.kill_signals(), [ClaudeProcessSignal::Sigterm]);
        assert!(fixture.runtime.steering.capture_target(SESSION).is_none());
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn fails_a_replay_that_was_never_accepted_into_claude_command_lifecycle() {
    let fixture = fixture();
    let published = Events::default();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, published.operation("run-replayed-steer")));
        let original = enqueue_input_started(&fixture.fake).await;
        let target = capture_target(&fixture.runtime).await;
        assert_eq!(steer_outcome(steer(&fixture.runtime, steer_request(Some(target), prepared())).await.unwrap()), json!({"kind":"accepted"}));
        let steering_frame = fixture.fake.user_messages().pop().unwrap();

        enqueue_assistant_and_result(&fixture.fake, original["uuid"].as_str().unwrap(), "initial reply");
        enqueue_provider_state(&fixture.fake, "idle");
        fixture.fake.push(json!({"type":"user","uuid":steering_frame["uuid"],"isReplay":true,"message":steering_frame["message"]}));
        turn.await.unwrap().unwrap();

        assert_eq!(
            published.failures(),
            ["Claude CLI replayed steering input without accepting it into the command queue."]
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn removes_queued_steering_input_from_the_interrupt_receipt_before_stopping() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        let original = enqueue_input_started(&fixture.fake).await;
        let target = capture_target(&fixture.runtime).await;
        assert_eq!(
            steer_outcome(
                steer(&fixture.runtime, steer_request(Some(target), prepared()))
                    .await
                    .unwrap()
            ),
            json!({"kind":"accepted"})
        );
        let steering_frame = fixture.fake.user_messages().pop().unwrap();

        let stopped = abort(&fixture.runtime, SESSION);
        until(|| {
            fixture
                .fake
                .writes()
                .iter()
                .any(|message| message["request"]["subtype"] == "interrupt")
        })
        .await;
        let interrupt = fixture.fake.latest_interrupt();
        fixture
            .fake
            .push(json!({"type":"control_response","response":{
                "subtype":"success","request_id":interrupt["request_id"],
                "response":{"cancelled":[steering_frame["uuid"]],"still_queued":[]},
            }}));
        assert!(stopped.await.unwrap().unwrap());

        fixture.fake.push(
            json!({"type":"result","subtype":"error_during_execution","is_error":true,
            "terminal_reason":"aborted_streaming","user_message_uuid":original["uuid"]}),
        );
        enqueue_provider_state(&fixture.fake, "idle");
        turn.await.unwrap().unwrap();
        assert!(!fixture.fake.killed());
        assert!(fixture.runtime.steering.capture_target(SESSION).is_none());
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}
