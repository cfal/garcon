use garcon_interface::native_message_source::get_native_message_revision_source;

use super::*;
use crate::history_loader::{convert_claude_entries, parse_claude_jsonl_entry_with_source};

const AT: &str = "2026-01-01T00:00:00.000Z";

fn facts() -> Value {
    json!({
        "display": "updates",
        "request": "req_synthetic",
        "model": "claude-opus-5-6",
        "signature": "synthetic-signature",
        "text": "Synthetic progress note",
    })
}

fn cases() -> Vec<(&'static str, Value)> {
    let changed = |key, value: Value| {
        let mut facts = facts();
        facts[key] = value;
        facts
    };
    let absent = |key| {
        let mut facts = facts();
        facts.as_object_mut().unwrap().shift_remove(key);
        facts
    };
    vec![
        ("every condition", facts()),
        ("display absent", absent("display")),
        ("another display", changed("display", json!("hidden"))),
        ("request id absent", absent("request")),
        (
            "another request id prefix",
            changed("request", json!("chatreq_synthetic")),
        ),
        ("empty request id", changed("request", json!(""))),
        ("model absent", absent("model")),
        ("routed model", changed("model", json!("glm-5.4"))),
        (
            "model that only contains claude",
            changed("model", json!("us.anthropic/claude-opus-5-6")),
        ),
        ("signature absent", absent("signature")),
        ("blank signature", changed("signature", json!(" \n"))),
        (
            "signature that is not a string",
            changed("signature", json!(17)),
        ),
        ("blank text", changed("text", json!(" \n"))),
    ]
}

fn copy(facts: &Value, from: &str, target: &mut Value, to: &str) {
    if let Some(value) = facts.get(from) {
        target[to] = value.clone();
    }
}

fn block(text: &Value, signature: &Value) -> Value {
    json!({"type": "thinking", "thinking": text, "signature": signature})
}

fn stream_frame(facts: &Value) -> Value {
    let mut frame = json!({
        "type": "assistant",
        "uuid": "synthetic-row",
        "message": {
            "id": "msg_synthetic",
            "role": "assistant",
            "content": [block(&facts["text"], &facts["signature"])],
        },
    });
    copy(facts, "display", &mut frame, "thinking_display");
    copy(facts, "request", &mut frame, "request_id");
    copy(facts, "model", &mut frame["message"], "model");
    frame
}

fn native_row(facts: &Value) -> Value {
    let mut row = json!({
        "sessionId": "synthetic-session",
        "type": "assistant",
        "uuid": "synthetic-row",
        "timestamp": AT,
        "message": {
            "id": "msg_synthetic",
            "role": "assistant",
            "content": [block(&facts["text"], &facts["signature"])],
        },
    });
    copy(facts, "display", &mut row, "thinkingDisplay");
    copy(facts, "request", &mut row, "requestId");
    copy(facts, "model", &mut row["message"], "model");
    row
}

fn stream_rows(frame: &Value) -> Vec<NativeSourced<ChatMessage>> {
    convert_cli_message_to_chat_messages(frame, AT)
}

fn native_rows(row: &Value) -> Vec<NativeSourced<ChatMessage>> {
    let entry = parse_claude_jsonl_entry_with_source(&row.to_string(), 1.0).unwrap();
    convert_claude_entries(&[entry]).unwrap()
}

fn kind(message: &ChatMessage) -> &str {
    match message {
        ChatMessage::Assistant(_) => "assistant-message",
        ChatMessage::AssistantProgress(_) => "assistant-progress",
        ChatMessage::Thinking(_) => "thinking",
        ChatMessage::ToolUse(tool) => tool.message_type(),
        _ => "other",
    }
}

fn kinds(rows: &[NativeSourced<ChatMessage>]) -> Vec<&str> {
    rows.iter().map(|row| kind(&row.value)).collect()
}

fn shape(
    rows: &[NativeSourced<ChatMessage>],
) -> Vec<(String, String, Option<String>, Option<u64>)> {
    rows.iter()
        .map(|row| {
            let value = serde_json::to_value(&row.value).unwrap();
            let source = get_native_message_revision_source(row).unwrap();
            (
                kind(&row.value).to_owned(),
                String::from(value["content"].as_str().unwrap_or_default()),
                source.entry_id,
                source.within_source_ordinal,
            )
        })
        .collect()
}

#[test]
fn each_condition_of_the_rule_is_required_on_stream_frames_and_native_rows() {
    for (label, facts) in cases() {
        let expected = if label == "every condition" {
            "assistant-progress"
        } else {
            "thinking"
        };
        let stream = stream_rows(&stream_frame(&facts));
        let native = native_rows(&native_row(&facts));
        assert_eq!(kinds(&stream), [expected], "stream: {label}");
        assert_eq!(kinds(&native), [expected], "native: {label}");
        assert_eq!(shape(&stream), shape(&native), "{label}");
    }
}

#[test]
fn a_block_without_text_emits_no_row_on_either_path() {
    let mut facts = facts();
    facts["text"] = json!("");
    assert!(stream_rows(&stream_frame(&facts)).is_empty());
    assert!(native_rows(&native_row(&facts)).is_empty());
}

#[test]
fn a_frame_with_several_blocks_emits_rows_in_block_order_with_source_ordinals() {
    let facts = facts();
    let mut frame = stream_frame(&facts);
    frame["message"]["content"] = json!([
        block(&facts["text"], &facts["signature"]),
        "not a block",
        {"type": "thinking", "thinking": "", "signature": ""},
        {"type": "text", "text": "Synthetic answer"},
        {"type": "tool_use", "id": "toolu_synthetic", "name": "Bash", "input": {"command": "true"}},
    ]);
    let rows = stream_rows(&frame);
    assert_eq!(
        kinds(&rows),
        ["assistant-progress", "assistant-message", "bash-tool-use"]
    );
    assert_eq!(
        shape(&rows),
        [
            (
                "assistant-progress".into(),
                "Synthetic progress note".into(),
                Some("synthetic-row".into()),
                Some(0)
            ),
            (
                "assistant-message".into(),
                "Synthetic answer".into(),
                Some("synthetic-row".into()),
                Some(1)
            ),
            (
                "bash-tool-use".into(),
                String::new(),
                Some("synthetic-row".into()),
                Some(2)
            ),
        ]
    );
    assert!(matches!(
        &rows[0].value,
        ChatMessage::AssistantProgress(progress)
            if progress.timestamp == AT && progress.content == "Synthetic progress note"
    ));
}

#[test]
fn a_user_frame_never_carries_progress_updates() {
    let mut user = stream_frame(&facts());
    user["type"] = json!("user");
    assert!(stream_rows(&user).is_empty());
}

#[test]
fn the_synthetic_no_visible_output_user_frame_is_not_a_user_message() {
    let text = "[Your previous response had no visible output. Please continue.]";
    for content in [json!(text), json!([{ "type": "text", "text": text }])] {
        let frame = json!({
            "type": "user", "uuid": "synthetic-retry", "isSynthetic": true,
            "message": { "role": "user", "content": content },
        });
        assert!(
            convert_cli_message_to_chat_messages(&frame, AT).is_empty(),
            "{frame}"
        );
    }
}

#[test]
fn progress_updates_count_as_turn_output_but_never_as_assistant_text() {
    let mut turn = ClaudeTurnState::new("submitted-input".into(), 0);
    assert_eq!(
        turn.settlement_failure_message().as_deref(),
        Some("Claude CLI completed the submitted message without producing a response.")
    );
    turn.observe_input(&started());
    turn.add_output_messages(1, false);
    turn.note_progress_output();
    assert!(turn.settlement_failure_message().is_none());
    assert!(!turn.assistant_content_since_last_result());
    let empty = || {
        Some(AgentFinalResponse::Text {
            text: String::new(),
        })
    };
    turn.record_accepted_result(&json!({ "result": "" }));
    assert_eq!(turn.final_response, None);
    turn.record_accepted_result(&json!({ "result": "" }));
    assert_eq!(turn.final_response, empty());
    turn.add_output_messages(1, false);
    turn.note_progress_output();
    turn.add_output_messages(1, true);
    turn.record_accepted_result(&json!({ "result": "" }));
    assert_eq!(turn.final_response, empty());
    turn.add_output_messages(1, false);
    turn.note_progress_output();
    turn.record_accepted_result(&json!({ "result": "synthetic answer" }));
    assert_eq!(
        turn.final_response,
        Some(AgentFinalResponse::Text {
            text: "synthetic answer".into()
        })
    );
}
