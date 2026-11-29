use serde_json::Value;

use super::*;

const FIRST: &str = "11111111-1111-4111-8111-111111111111";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";

fn emit(tracker: &AttentionTracker, events: Value) {
    let events: Vec<Action> = serde_json::from_value(events).unwrap();
    for action in events {
        event(tracker, action);
    }
}

async fn fixture(settings: Settings, test: impl FnOnce(&AttentionTracker, &Script)) {
    LocalSet::new()
        .run_until(async {
            let script = Rc::new(Script {
                configured: true,
                sent: RefCell::default(),
            });
            let tracker = AttentionTracker::new(Rc::new(settings), script.clone());
            test(&tracker, &script);
            tracker.stop();
            tracker.drain().await;
        })
        .await;
}

#[tokio::test]
async fn suppresses_notifications_for_literal_execution() {
    for observation in [
        json!({"kind": "finished", "text": "output"}),
        json!({"kind": "failed", "text": "Command failed", "code": "PROVIDER_FAILURE"}),
        json!({"kind": "failure", "text": "Directory save failed"}),
        json!({"kind": "stop", "outcome": "interrupt-requested"}),
        json!({"kind": "permission", "id": FIRST}),
    ] {
        fixture(
            Settings {
                policy: Some(AgentExecutionPolicy::Literal),
                ..Default::default()
            },
            |tracker, script| {
                emit(
                    tracker,
                    json!([
                        {"kind": "input", "text": "printf output"},
                        observation,
                        {"kind": "idle"},
                    ]),
                );
                assert!(script.sent.borrow().is_empty());
            },
        )
        .await;
    }
}

#[tokio::test]
async fn deduplicates_permission_notifications_by_occurrence() {
    fixture(Settings::default(), |tracker, script| {
        emit(
            tracker,
            json!([
                {"kind": "permission", "id": FIRST},
                {"kind": "permission", "id": FIRST},
            ]),
        );
        let sent = script.sent.borrow();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].1.contains("Needs permission: Bash"));
    })
    .await;
}

#[tokio::test]
async fn tracks_distinct_permission_occurrence_uuids_separately() {
    fixture(Settings::default(), |tracker, script| {
        emit(
            tracker,
            json!([
                {"kind": "permission", "id": FIRST},
                {"kind": "permission", "id": SECOND},
                {"kind": "cancelled", "id": FIRST},
                {"kind": "idle"},
            ]),
        );
        assert_eq!(script.sent.borrow().len(), 2);
        emit(
            tracker,
            json!([
                {"kind": "failure", "text": "Queued dispatch failed"},
                {"kind": "idle"},
            ]),
        );
        assert_eq!(
            script.sent.borrow().len(),
            2,
            "the second request still holds attention"
        );
        emit(
            tracker,
            json!([
                {"kind": "cancelled", "id": SECOND},
                {"kind": "finished"},
                {"kind": "idle"},
            ]),
        );
        assert_eq!(script.sent.borrow().len(), 3);
    })
    .await;
}

#[tokio::test]
async fn clears_pending_permission_on_control_removal() {
    fixture(Settings::default(), |tracker, script| {
        emit(
            tracker,
            json!([
                {"kind": "permission", "id": FIRST},
                {"kind": "cancelled", "id": FIRST},
            ]),
        );
        assert!(
            !tracker
                .state
                .borrow()
                .pending_permissions
                .contains_key("c1")
        );
        emit(
            tracker,
            json!([
                {"kind": "finished"},
                {"kind": "idle"},
            ]),
        );
        assert_eq!(script.sent.borrow().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn clears_pending_permissions_on_a_control_clear() {
    fixture(Settings::default(), |tracker, script| {
        emit(
            tracker,
            json!([
                {"kind": "permission", "id": FIRST},
                {"kind": "finished"},
            ]),
        );
        assert!(
            !tracker
                .state
                .borrow()
                .pending_permissions
                .contains_key("c1")
        );
        emit(
            tracker,
            json!([
                {"kind": "finished"},
                {"kind": "idle"},
            ]),
        );
        assert_eq!(script.sent.borrow().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn bounds_dispatch_failure_details_without_a_ledger_terminal() {
    fixture(Settings::default(), |tracker, script| {
        emit(
            tracker,
            json!([
                {"kind": "failure", "text": {"repeat": "d", "count": 401}},
                {"kind": "idle"},
            ]),
        );
        let sent = script.sent.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].1,
            format!(
                "<b>c1</b>\nFailed: {}\u{2026}\n<code>claude - ~/repo</code>",
                "d".repeat(399)
            )
        );
    })
    .await;
}

#[tokio::test]
async fn clears_excerpts_and_outcomes_on_view_replacement_or_chat_removal_without_affecting_other_chats()
 {
    for operation in ["replace", "remove"] {
        fixture(Settings::default(), |tracker, script| {
            emit(
                tracker,
                json!([
                    {"kind": "input", "text": "discard input"},
                    {"kind": "assistant", "text": "discard answer"},
                    {"chat": "c2", "kind": "input", "text": "keep input"},
                    {"chat": "c2", "kind": "assistant", "text": "keep answer"},
                    {"kind": "finished"},
                    {"chat": "c2", "kind": "finished"},
                    {"kind": operation},
                    {"kind": "idle"},
                    {"chat": "c2", "kind": "idle"},
                ]),
            );
            {
                let sent = script.sent.borrow();
                assert_eq!(sent.len(), 1);
                assert!(sent[0].1.contains("keep answer"));
            }
            emit(tracker, json!([{"kind": "finished"}, {"kind": "idle"}]));
            let sent = script.sent.borrow();
            assert_eq!(sent.len(), 2);
            assert!(!sent[1].1.contains("discard"));
        })
        .await;
    }
}

#[tokio::test]
async fn does_not_send_idle_notification_when_permission_is_pending() {
    fixture(Settings::default(), |tracker, script| {
        emit(
            tracker,
            json!([
                {"kind": "permission", "id": FIRST},
                {"kind": "idle"},
            ]),
        );
        assert_eq!(script.sent.borrow().len(), 1);
        emit(
            tracker,
            json!([
                {"kind": "failure", "text": "Queued dispatch failed"},
                {"kind": "idle"},
            ]),
        );
        let sent = script.sent.borrow();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].1.contains("Needs permission: Bash"));
    })
    .await;
}

struct FailedDelivery;

impl AttentionTelegram for FailedDelivery {
    fn is_configured(&self) -> bool {
        true
    }

    fn send_html(&self, recipient: &str, _: &str) -> Pin<Box<dyn Future<Output = bool>>> {
        assert_eq!(recipient, "telegram-recipient-1");
        Box::pin(std::future::ready(false))
    }
}

#[derive(Default)]
struct Warnings(RefCell<Vec<String>>);

impl Logger for Warnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        self.0.borrow_mut().push(message.into());
    }
    fn error(&self, _: &str) {}
}

#[tokio::test]
async fn logs_the_garcon_chat_id_when_telegram_delivery_fails() {
    LocalSet::new()
        .run_until(async {
            let warnings = Rc::new(Warnings::default());
            let mut tracker = AttentionTracker::new(
                Rc::new(Settings {
                    recipient: Some("telegram-recipient-1".into()),
                    ..Default::default()
                }),
                Rc::new(FailedDelivery),
            );
            tracker.logger = warnings.clone();
            emit(
                &tracker,
                json!([
                    {"chat": "garcon-chat-1", "kind": "finished"},
                    {"chat": "garcon-chat-1", "kind": "idle"},
                ]),
            );
            tracker.stop();
            tracker.drain().await;
            assert_eq!(
                *warnings.0.borrow(),
                ["attention: telegram delivery failed for chat garcon-chat-1"]
            );
        })
        .await;
}
