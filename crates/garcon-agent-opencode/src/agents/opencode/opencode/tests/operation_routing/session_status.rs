//! Tests session status events: release, cleanup, and retry notices.

use super::*;
use crate::agents::opencode::sse_events::{
    OpenCodeSessionRetryStatus, SseEvent, open_code_retry_notice_text,
    open_code_session_retry_status,
};

fn status(id: &str, session: &str, status: Value) -> Value {
    event(
        "session.status",
        id,
        json!({"sessionID": session, "status": status}),
    )
}

fn notices(operation: &Operation) -> Vec<Value> {
    operation
        .events
        .borrow()
        .iter()
        .filter(|event| matches!(event, AgentRuntimeEvent::Notice { .. }))
        .map(event_json)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn releases_an_idle_or_active_session_without_stopping_the_shared_server() {
    LocalSet::new()
        .run_until(async {
            for active in [false, true] {
                let mut fixture = fixture(&["session-1", "session-2"]).await;
                let first = Operation::default();
                let second = Operation::default();
                fixture
                    .start(&first, "run-1", "hello", "chat-1", PermissionMode::Default)
                    .await
                    .unwrap();
                fixture
                    .start(&second, "run-2", "hello", "chat-2", PermissionMode::Default)
                    .await
                    .unwrap();
                if !active {
                    let part = fixture.part_id(0).to_owned();
                    fixture
                        .push_prompt("event-input", "user-1", &part, "session-1", "hello")
                        .await;
                    fixture
                        .push_terminal("event-result", "assistant-1", "user-1", "session-1")
                        .await;
                    fixture.settle().await;
                    wait_for(|| first.ended()).await;
                }
                fixture
                    .runtime
                    .release_session("wrong-chat", Some("session-1"))
                    .await
                    .unwrap();
                fixture
                    .runtime
                    .release_session("chat-1", None)
                    .await
                    .unwrap();
                assert_eq!(
                    called(&[fixture.client()], OpenCodeRequest::SessionAbort),
                    0
                );
                fixture
                    .runtime
                    .release_session("chat-1", Some("session-1"))
                    .await
                    .unwrap();
                fixture
                    .runtime
                    .release_session("chat-1", Some("session-1"))
                    .await
                    .unwrap();
                assert_eq!(
                    called(&[fixture.client()], OpenCodeRequest::SessionAbort),
                    usize::from(active)
                );
                if active {
                    let params = parameters(fixture.client(), OpenCodeRequest::SessionAbort, 0);
                    assert_eq!(params["sessionID"], "session-1");
                    assert_eq!(params["directory"], "/repo");
                }
                assert!(!fixture.runtime.is_running("session-1"));
                assert!(fixture.runtime.is_running("session-2"));
                assert_eq!(fixture.instance.closed.get(), 0);
                fixture.runtime.shutdown().await;
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_failed_native_cleanup_retryable_without_restarting_the_shared_server() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let published = Operation::default();
            fixture
                .start(
                    &published,
                    "run-1",
                    "hello",
                    "chat-1",
                    PermissionMode::Default,
                )
                .await
                .unwrap();
            fixture.client().answer(
                OpenCodeRequest::SessionAbort,
                Answer::Reject("abort unavailable".into()),
            );
            let failure = fixture
                .runtime
                .release_session("chat-1", Some("session-1"))
                .await
                .unwrap_err();
            assert_eq!(failure.to_string(), "abort unavailable");
            fixture
                .runtime
                .release_session("chat-1", Some("session-1"))
                .await
                .unwrap();
            assert_eq!(
                called(&[fixture.client()], OpenCodeRequest::SessionAbort),
                2
            );
            assert!(!fixture.runtime.is_running("session-1"));
            assert_eq!(fixture.instance.closed.get(), 0);
            fixture.runtime.shutdown().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn publishes_one_titled_retry_notice_per_scheduled_attempt() {
    LocalSet::new().run_until(async {
        let mut fixture = fixture(&["session-1"]).await;
        let events = Operation::default();
        fixture.start(&events, "run-a", "first", "chat-1", PermissionMode::Default).await.unwrap();
        let mut retry = json!({"type": "retry", "attempt": 2, "message": "Provider is overloaded", "next": 1_787_343_780_000_i64});
        fixture.push(status("status-1", "session-1", retry.clone())).await;
        fixture.push(status("status-2", "session-1", retry.clone())).await;
        assert_eq!(notices(&events), [json!({
            "type": "notice", "runId": "run-a", "title": "Provider retry",
            "content": "Model provider retrying (attempt 2): Provider is overloaded. Next attempt at 2026-08-21T20:23:00.000Z.",
        })]);

        retry["attempt"] = json!(3);
        fixture.push(status("status-3", "session-1", retry)).await;
        let notices = notices(&events);
        assert_eq!(notices.len(), 2);
        assert!(notices[1]["content"].as_str().unwrap().contains("(attempt 3)"));
        fixture.runtime.shutdown().await;
    }).await;
}

#[tokio::test(start_paused = true)]
async fn ignores_busy_and_idle_statuses_foreign_sessions_and_completed_turns() {
    LocalSet::new()
        .run_until(async {
            let mut fixture = fixture(&["session-1"]).await;
            let events = Operation::default();
            fixture
                .start(&events, "run-a", "first", "chat-1", PermissionMode::Default)
                .await
                .unwrap();
            fixture
                .push(status("busy", "session-1", json!({"type": "busy"})))
                .await;
            fixture
                .push(status("idle", "session-1", json!({"type": "idle"})))
                .await;
            fixture
                .push(status(
                    "foreign",
                    "session-foreign",
                    json!({
                        "type": "retry", "attempt": 1, "message": "not ours", "next": 1,
                    }),
                ))
                .await;
            let part = fixture.part_id(0).to_owned();
            fixture
                .push_prompt("event-01", "user-a", &part, "session-1", "first")
                .await;
            finish(&mut fixture, &events).await;
            fixture
                .push(status(
                    "completed",
                    "session-1",
                    json!({
                        "type": "retry", "attempt": 1, "message": "after terminal", "next": 1,
                    }),
                ))
                .await;
            assert!(notices(&events).is_empty());
            fixture.runtime.shutdown().await;
        })
        .await;
}

fn typed_status(kind: &str, status: Value) -> SseEvent {
    SseEvent {
        id: None,
        kind: kind.into(),
        properties: Some(Map::from_iter([
            ("sessionID".into(), json!("s")),
            ("status".into(), status),
        ])),
    }
}

#[test]
fn reads_the_typed_retry_arm_and_rejects_everything_else() {
    let retry = open_code_session_retry_status(&typed_status(
        "session.status",
        json!({
            "type": "retry", "attempt": 1, "message": " overloaded ", "next": 1000,
        }),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(retry.attempt, 1.0);
    assert_eq!(retry.message, "overloaded");
    assert_eq!(
        retry.next_attempt_at.as_deref(),
        Some("1970-01-01T00:00:01.000Z")
    );
    for event in [
        typed_status("session.status", json!({"type": "busy"})),
        typed_status(
            "session.status",
            json!({"type": "retry", "attempt": 1, "message": "  ", "next": 1}),
        ),
        typed_status("message.updated", json!({"type": "retry"})),
    ] {
        assert!(open_code_session_retry_status(&event).unwrap().is_none());
    }
}

#[test]
fn tolerates_a_missing_attempt_and_an_unusable_next_timestamp() {
    let event = typed_status(
        "session.status",
        json!({
            "type": "retry", "message": "quota exhausted", "next": f64::NAN,
        }),
    );
    let retry = open_code_session_retry_status(&event).unwrap().unwrap();
    assert_eq!(retry.attempt, 0.0);
    assert_eq!(retry.message, "quota exhausted");
    assert_eq!(retry.next_attempt_at, None);
}

#[test]
fn composes_attempt_and_next_attempt_clauses_without_duplicated_periods() {
    assert_eq!(
        open_code_retry_notice_text(&OpenCodeSessionRetryStatus {
            attempt: 3.0,
            message: "Quota exhausted. Resets soon.".into(),
            next_attempt_at: Some("2026-08-21T20:23:00.000Z".into()),
        }),
        "Model provider retrying (attempt 3): Quota exhausted. Resets soon. Next attempt at 2026-08-21T20:23:00.000Z."
    );
    assert_eq!(
        open_code_retry_notice_text(&OpenCodeSessionRetryStatus {
            attempt: 0.0,
            message: "Provider is overloaded".into(),
            next_attempt_at: None,
        }),
        "Model provider retrying: Provider is overloaded."
    );
}
