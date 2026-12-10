//! Tests permission message contracts, mirroring
//! `contract/__tests__/permission-message-contracts.test.js`.

use garcon_contract::chat_types::{ChatMessage, parse_chat_message};
use serde_json::{Value, json};

const AT: &str = "2026-08-15T00:00:00.000Z";

fn request() -> Value {
    json!({
        "type": "permission-request",
        "timestamp": AT,
        "permissionOccurrenceId": "requested-occurrence",
        "requestedTool": {
            "type": "bash-tool-use",
            "timestamp": AT,
            "toolId": "tool-1",
            "command": "bun test",
        },
    })
}

#[test]
fn tlv5_perm_03_contract_01_round_trips_the_occurrence_uuid_for_every_permission_lifecycle_message()
{
    for (message, expected_id) in [
        (request(), "requested-occurrence"),
        (
            json!({
                "type": "permission-resolved", "timestamp": AT,
                "permissionOccurrenceId": "resolved-occurrence", "allowed": true,
            }),
            "resolved-occurrence",
        ),
        (
            json!({
                "type": "permission-cancelled", "timestamp": AT,
                "permissionOccurrenceId": "cancelled-occurrence", "reason": "aborted",
            }),
            "cancelled-occurrence",
        ),
        (
            json!({
                "type": "permission-expired", "timestamp": AT,
                "permissionOccurrenceId": "expired-occurrence",
            }),
            "expired-occurrence",
        ),
    ] {
        let parsed = parse_chat_message(&message).unwrap().unwrap();
        let id = match &parsed {
            ChatMessage::PermissionRequest(msg) => &msg.permission_occurrence_id,
            ChatMessage::PermissionResolved(msg) => &msg.permission_occurrence_id,
            ChatMessage::PermissionCancelled(msg) => &msg.permission_occurrence_id,
            ChatMessage::PermissionExpired(msg) => &msg.permission_occurrence_id,
            _ => panic!("expected a permission lifecycle message: {parsed:?}"),
        };
        assert_eq!(id, expected_id);
        assert_eq!(serde_json::to_value(parsed).unwrap(), message);
    }
}

#[test]
fn round_trips_the_provider_reason_on_a_permission_request() {
    let base = request();
    let mut input = base.clone();
    input["reason"] = json!("Synthetic provider reason");
    let parsed = parse_chat_message(&input).unwrap().unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), input);

    for reason in [json!(""), json!(42)] {
        input["reason"] = reason;
        let parsed = parse_chat_message(&input).unwrap().unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), base);
    }
}

#[test]
fn rejects_a_permission_lifecycle_message_without_occurrence_identity() {
    assert_eq!(
        parse_chat_message(&json!({
            "type": "permission-cancelled", "timestamp": AT, "reason": "aborted",
        })),
        Ok(None)
    );
}
