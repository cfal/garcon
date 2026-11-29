//! Ports `common/__tests__/chat-message-parsing.test.js`.

use garcon_contract::chat_types::{ChatMessage, parse_chat_message, parse_chat_messages};
use garcon_contract::chat_view::parse_transcript_message;
use garcon_contract::ws_events::{ServerWsMessage, parse_server_ws_message};
use garcon_js::Number;
use serde_json::{Value, json};

const AT: &str = "2026-01-01T00:00:00.000Z";
const INHERITED_KEYS: [&str; 5] = [
    "__proto__",
    "constructor",
    "toString",
    "valueOf",
    "hasOwnProperty",
];

fn invalid_messages() -> Vec<Value> {
    let mut messages = vec![
        Value::Null,
        json!(false),
        json!(42),
        json!("message"),
        json!([]),
        json!({}),
    ];
    messages.extend(
        INHERITED_KEYS
            .into_iter()
            .chain(["unknown-type"])
            .map(|kind| json!({"type": kind, "timestamp": AT})),
    );
    messages
}

fn assistant(content: &str) -> Value {
    json!({"type": "assistant-message", "timestamp": AT, "content": content})
}

#[test]
fn rejects_nonrecords_unknown_types_and_inherited_parser_names() {
    for message in invalid_messages() {
        assert_eq!(parse_chat_message(&message), Ok(None), "{message}");
    }
}

#[test]
fn drops_invalid_entries_without_losing_valid_messages_in_mixed_arrays() {
    let assistant = assistant("Synthetic reply");
    let tool = json!({"type":"bash-tool-use", "timestamp": AT, "toolId":"tool-1", "command":"pwd"});
    let mut messages = invalid_messages();
    messages.extend([assistant.clone(), Value::Null, tool.clone()]);
    let parsed = parse_chat_messages(&Value::Array(messages)).unwrap();
    assert_eq!(
        serde_json::to_value(parsed).unwrap(),
        json!([assistant, tool])
    );
    assert!(parse_chat_messages(&Value::Null).unwrap().is_empty());
}

#[test]
fn keeps_an_unsupported_message_placeholder_at_the_original_browser_ordinal() {
    for message in invalid_messages() {
        let parsed = parse_transcript_message(&json!({"ordinal": 7, "message": message}))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.ordinal, Number(7.0));
        let ChatMessage::Error(error) = parsed.message else {
            panic!("expected unsupported-message placeholder: {parsed:?}");
        };
        assert_eq!(
            error.content,
            "This message type is not supported by this app version. Reload to update."
        );
    }
}

#[test]
fn rejects_inherited_parser_keys_and_preserves_the_transcript_fallback() {
    for kind in INHERITED_KEYS {
        let message =
            json!({"type": kind, "timestamp": AT, "content": "Synthetic unsupported message"});
        assert_eq!(parse_chat_message(&message), Ok(None));
        let fallback = parse_transcript_message(&json!({"ordinal": 2, "message": message}))
            .unwrap()
            .unwrap();
        assert_eq!(fallback.ordinal, Number(2.0));
        let ChatMessage::Error(error) = &fallback.message else {
            panic!("expected unsupported-message placeholder: {fallback:?}");
        };
        assert_eq!(error.timestamp, AT);
        assert!(error.content.contains("not supported"));

        let first = json!({"ordinal": 1, "message": assistant("Synthetic first message")});
        let last = json!({"ordinal": 3, "message": assistant("Synthetic last message")});
        let ws = parse_server_ws_message(&json!({
            "type": "chat-messages",
            "chatId": "1700000000000001",
            "transcriptViewId": "synthetic-view",
            "firstOrdinal": 1,
            "lastOrdinal": 3,
            "resendCandidates": [],
            "messages": [first, {"ordinal": 2, "message": message}, last],
        }))
        .unwrap()
        .unwrap();
        assert!(matches!(ws, ServerWsMessage::ChatMessages(_)));
        assert_eq!(
            serde_json::to_value(ws).unwrap()["messages"],
            json!([first, fallback, last])
        );
    }
}
