use garcon_contract::chat_command_contracts::{
    CommandErrorCode, SteerAcknowledgement, SteerDeliveryOutcome,
};
use garcon_test_doubles::{LogLevel, RecordingLogger};
use serde_json::Value;

use super::*;

fn context(chat_id: &ChatId) -> SteerLogContext<'_> {
    SteerLogContext {
        chat_id,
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
    level: LogLevel,
    event: &str,
    fields: Value,
) {
    let log = RecordingLogger::default();
    log_steer_outcome(&log, context, outcome);
    let entries = log.calls();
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
        context(&ChatId::parse_str("1795810498301000").unwrap()),
        SteerLogOutcome::Accepted(CommandStatus::Accepted),
        LogLevel::Info,
        "steer accepted",
        json!({
            "chatId":"1795810498301000","clientRequestId":"request-1","integrationId":"codex",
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
        context(&ChatId::parse_str("1795810498301000").unwrap()),
        SteerLogOutcome::Failed(&error),
        LogLevel::Warn,
        "steer rejected",
        json!({
            "chatId":"1795810498301000","clientRequestId":"request-1","integrationId":"codex",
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
            ..context(&ChatId::parse_str("1795810498301000").unwrap())
        },
        SteerLogOutcome::Failed(&error),
        LogLevel::Error,
        "steer failed",
        json!({
            "chatId":"1795810498301000","clientRequestId":"request-1","source":"inline",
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
            ..context(&ChatId::parse_str("1795810498301000").unwrap())
        },
        SteerLogOutcome::Failed(&error),
        LogLevel::Error,
        "steer failed",
        json!({
            "chatId":"1795810498301000","clientRequestId":"request-1","integrationId":"codex",
            "turnId":"turn-1","source":"queue-entry","entryId":"entry-1",
            "errorCode":"STEER_OUTCOME_UNKNOWN","deliveryOutcome":"unknown"
        }),
    );
}

fn steer_ledger() -> Rc<CommandLedger> {
    Rc::new(
        CommandLedger::new(Default::default(), Rc::new(garcon_js::ManualClock::new(0))).unwrap(),
    )
}

fn steer_input(chat: &str) -> LedgerAcceptInput {
    let request = SteerCommandRequest {
        client_request_id: "request".into(),
        client_message_id: "message".into(),
        chat_id: ChatId::parse_str(chat).unwrap(),
        transcript_view_id: "view".into(),
        content: "synthetic input".into(),
        question_reply: None,
        expected_agent_id: None,
        expected_agent_ownership_epoch: None,
        user_message_presentation: None,
        when_turn_unavailable: None,
        add_preamble_ids: None,
    };
    steer_acceptance(
        &request,
        &request.client_request_id,
        &request.client_message_id,
    )
}

#[tokio::test]
async fn identical_steer_request_ids_in_different_chats_have_independent_receipts() {
    let ledger = steer_ledger();
    let first = steer_input("1700000000000001");
    let second = steer_input("1700000000000002");
    let (original, duplicate) = accepted_record(ledger.accept(&first).await.unwrap()).unwrap();
    assert!(!duplicate);
    assert!(ledger.observe(&second).await.unwrap().is_none());
    let (other, duplicate) = accepted_record(ledger.accept(&second).await.unwrap()).unwrap();
    assert!(!duplicate);
    assert_ne!(original.key, other.key);
    for (input, expected) in [(&first, original), (&second, other)] {
        let (record, duplicate) = accepted_record(ledger.accept(input).await.unwrap()).unwrap();
        assert!(duplicate);
        assert_eq!(record, expected);
        let chat = ChatId::parse_str(&input.chat_id).unwrap();
        assert_eq!(
            accepted_command(&record, &chat).chat_id.as_str(),
            record.chat_id
        );
    }
}

#[tokio::test]
async fn duplicate_steer_replays_submission_after_ledger_eviction() {
    let ledger = Rc::new(
        CommandLedger::new(
            crate::command_ledger::CommandLedgerOptions {
                record_limit: Some(0.0),
                ..Default::default()
            },
            Rc::new(garcon_js::ManualClock::new(0)),
        )
        .unwrap(),
    );
    let chat = ChatId::parse_str("1700000000000001").unwrap();
    let input = steer_input(chat.as_str());
    let (record, _) = accepted_record(ledger.accept(&input).await.unwrap()).unwrap();
    ChatCommandSettlement::new(ledger.clone())
        .settle_steer_success(
            &accepted_command(&record, &chat),
            "turn",
            SteerAcknowledgement::Submitted,
        )
        .await
        .unwrap();
    assert!(ledger.update(&record.key, []).await.unwrap().is_none());
    let (record, duplicate) = accepted_record(ledger.accept(&input).await.unwrap()).unwrap();
    assert!(duplicate);
    let outcome = replayed_steer(&record, record.turn_id.clone().unwrap());
    let receipt = delivered_ack(record, chat, outcome, CommandStatus::Duplicate);
    assert_eq!(receipt.accepted.turn_id, "turn");
    assert_eq!(
        receipt.steer_acknowledgement,
        Some(SteerAcknowledgement::Submitted)
    );
}

#[tokio::test]
async fn duplicate_steer_receipt_preserves_the_chat_id_bytes() {
    let ledger = steer_ledger();
    let chat = ChatId::parse_str("1700000000000001").unwrap();
    let input = steer_input(chat.as_str());
    ledger.accept(&input).await.unwrap();
    let (record, duplicate) = accepted_record(ledger.accept(&input).await.unwrap()).unwrap();
    assert!(duplicate);
    let outcome = replayed_steer(&record, "turn".into());
    let receipt = SteerResponse::Delivered(delivered_ack(
        record,
        chat,
        outcome,
        CommandStatus::Duplicate,
    ));
    assert_eq!(
        serde_json::to_vec(&receipt).unwrap(),
        br#"{"success":true,"commandType":"steer","clientRequestId":"request","chatId":"1700000000000001","turnId":"turn","status":"duplicate","acceptedAt":"1970-01-01T00:00:00.000Z"}"#
    );
}
