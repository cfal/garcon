use std::cell::RefCell;

use garcon_contract::chat_command_contracts::{CommandErrorCode, SteerDeliveryOutcome};
use serde_json::Value;

use super::*;

#[derive(Default)]
struct Logged(RefCell<Vec<(&'static str, String)>>);

impl Logger for Logged {
    fn debug(&self, message: &str) {
        self.0.borrow_mut().push(("debug", message.into()));
    }
    fn info(&self, message: &str) {
        self.0.borrow_mut().push(("info", message.into()));
    }
    fn warn(&self, message: &str) {
        self.0.borrow_mut().push(("warn", message.into()));
    }
    fn error(&self, message: &str) {
        self.0.borrow_mut().push(("error", message.into()));
    }
}

fn context() -> SteerLogContext<'static> {
    SteerLogContext {
        chat_id: "chat-1",
        client_request_id: "request-1",
        integration_id: Some("codex"),
        turn_id: Some("turn-1"),
        source: "inline",
        entry_id: None,
    }
}

fn assert_log(
    context: SteerLogContext<'_>,
    outcome: SteerLogOutcome<'_>,
    level: &str,
    event: &str,
    fields: Value,
) {
    let log = Logged::default();
    log_steer_outcome(&log, context, outcome);
    let entries = log.0.into_inner();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, level);
    let payload = entries[0]
        .1
        .strip_prefix(event)
        .unwrap()
        .strip_prefix(' ')
        .unwrap();
    assert_eq!(garcon_js::json::parse(payload).unwrap(), fields);
}

#[test]
fn records_accepted_command_correlation_without_prompt_content() {
    assert_log(
        context(),
        SteerLogOutcome::Accepted(CommandStatus::Accepted),
        "info",
        "steer accepted",
        json!({
            "chatId":"chat-1","clientRequestId":"request-1","integrationId":"codex",
            "turnId":"turn-1","source":"inline","status":"accepted"
        }),
    );
}

#[test]
fn records_core_rejections_at_the_command_boundary() {
    let error = validation(
        ErrorCode::STEER_TURN_CHANGED,
        "The active turn changed",
        409,
    );
    assert_log(
        context(),
        SteerLogOutcome::Failed(&error),
        "warn",
        "steer rejected",
        json!({
            "chatId":"chat-1","clientRequestId":"request-1","integrationId":"codex",
            "turnId":"turn-1","source":"inline","errorCode":"STEER_TURN_CHANGED"
        }),
    );
}

#[test]
fn records_unknown_delivery_as_an_attempted_send_error() {
    let error = SteerDeliveryError::new(
        "transport closed".into(),
        SteerDeliveryFailureOutcome::Unknown,
    );
    assert_log(
        SteerLogContext {
            integration_id: None,
            turn_id: None,
            ..context()
        },
        SteerLogOutcome::Failed(&error),
        "error",
        "steer failed",
        json!({
            "chatId":"chat-1","clientRequestId":"request-1","source":"inline",
            "errorCode":"STEER_OUTCOME_UNKNOWN","sendAttempted":true
        }),
    );
}

#[test]
fn records_queued_steering_source_identity_and_delivery_outcome() {
    let error = QueueEntrySteerError::new(
        CommandErrorCode::try_from(ErrorCode::STEER_OUTCOME_UNKNOWN).unwrap(),
        "Steering delivery could not be confirmed",
        500,
        SteerDeliveryOutcome::Unknown,
        None,
        None,
    );
    assert_log(
        SteerLogContext {
            source: "queue-entry",
            entry_id: Some("entry-1"),
            ..context()
        },
        SteerLogOutcome::Failed(&error),
        "error",
        "steer failed",
        json!({
            "chatId":"chat-1","clientRequestId":"request-1","integrationId":"codex",
            "turnId":"turn-1","source":"queue-entry","entryId":"entry-1",
            "errorCode":"STEER_OUTCOME_UNKNOWN","deliveryOutcome":"unknown"
        }),
    );
}
