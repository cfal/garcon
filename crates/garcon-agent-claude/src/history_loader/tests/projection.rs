use crate::{
    cli_protocol::convert_cli_message_to_chat_messages, user_input::CLAUDE_STEERING_PROMPT_PREFIX,
};

use super::*;

mod provenance;

const SESSION: &str = "synthetic-session";

fn message(role: &str, uuid: &str, timestamp: &str, content: Value) -> Value {
    json!({
        "sessionId": SESSION, "type": role, "uuid": uuid, "timestamp": timestamp,
        "message": {"role": role, "content": content},
    })
}

fn queued(uuid: &str, content: Value) -> Value {
    json!({
        "sessionId": SESSION, "type": "attachment", "uuid": uuid,
        "timestamp": "2026-01-01T00:00:02.000Z",
        "attachment": {
            "type": "queued_command", "commandMode": "prompt", "prompt": content,
            "timestamp": "2026-01-01T00:00:02.500Z",
        },
    })
}

fn steering(input: &[&str]) -> Value {
    Value::Array(input.iter().map(|text| {
        json!({"type": "text", "text": format!("{CLAUDE_STEERING_PROMPT_PREFIX}{text}")})
    }).collect())
}

async fn load(rows: &[Value]) -> Vec<NativeSourced<ChatMessage>> {
    use std::fmt::Write;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("transcript.jsonl");
    let mut jsonl = String::new();
    for row in rows {
        writeln!(jsonl, "{row}").unwrap();
    }
    fs::write(&path, jsonl).await.unwrap();
    load_claude_chat_messages(Some(path.to_str().unwrap()), None, false)
        .await
        .unwrap()
}

fn user_content(rows: &[NativeSourced<ChatMessage>]) -> Vec<&str> {
    rows.iter()
        .map(|row| {
            let ChatMessage::User(user) = &row.value else {
                panic!("expected a user input");
            };
            user.content.as_str()
        })
        .collect()
}

fn native(
    uuid: &str,
    model: &str,
    display: Option<&str>,
    request: Option<&str>,
    content: Value,
) -> Value {
    let mut row = message("assistant", uuid, "2026-01-01T00:00:01.000Z", content);
    row["message"]["id"] = json!("msg_synthetic");
    row["message"]["model"] = json!(model);
    if let Some(display) = display {
        row["thinkingDisplay"] = json!(display);
    }
    if let Some(request) = request {
        row["requestId"] = json!(request);
    }
    row
}

fn note() -> Value {
    json!([{"type": "thinking", "thinking": "Synthetic progress note", "signature": "synthetic-signature"}])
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

#[tokio::test]
async fn native_history_keeps_routed_reasoning_and_unproven_blocks_as_thinking() {
    let signed = |text: &str| json!([{"type": "thinking", "thinking": text, "signature": "synthetic-signature"}]);
    let rows = load(&[
        native(
            "claude-progress",
            "claude-opus-5-6",
            Some("updates"),
            Some("req_synthetic"),
            note(),
        ),
        native(
            "claude-no-display",
            "claude-opus-5-6",
            None,
            Some("req_synthetic"),
            note(),
        ),
        native(
            "claude-no-request",
            "claude-opus-5-6",
            Some("updates"),
            None,
            note(),
        ),
        native(
            "claude-other-request",
            "claude-opus-5-6",
            Some("updates"),
            Some("synthetic-request"),
            note(),
        ),
        native("routed-glm", "glm-5.4", Some("updates"), None, note()),
        native(
            "routed-kimi",
            "k3.2-flash",
            Some("updates"),
            Some("req_synthetic"),
            note(),
        ),
        native(
            "claude-blank-text",
            "claude-opus-5-6",
            Some("updates"),
            Some("req_synthetic"),
            signed(" \n"),
        ),
        native(
            "claude-blank-signature",
            "claude-opus-5-6",
            Some("updates"),
            Some("req_synthetic"),
            json!([{"type": "thinking", "thinking": "Synthetic note", "signature": " "}]),
        ),
        native(
            "claude-empty",
            "claude-opus-5-6",
            Some("updates"),
            Some("req_synthetic"),
            signed(""),
        ),
    ])
    .await;
    assert_eq!(
        kinds(&rows),
        [
            "assistant-progress",
            "thinking",
            "thinking",
            "thinking",
            "thinking",
            "thinking",
            "thinking",
            "thinking",
        ]
    );
    assert_eq!(
        rows.iter()
            .map(|row| get_native_message_revision_source(row).unwrap().entry_id)
            .collect::<Vec<_>>(),
        [
            "claude-progress",
            "claude-no-display",
            "claude-no-request",
            "claude-other-request",
            "routed-glm",
            "routed-kimi",
            "claude-blank-text",
            "claude-blank-signature",
        ]
        .map(|id| Some(id.to_owned()))
    );
}

#[tokio::test]
async fn the_native_no_visible_output_note_is_not_a_user_message() {
    let text = "[Your previous response had no visible output. Please continue.]";
    let mut note = message(
        "user",
        "own-note",
        "2026-01-01T00:00:02.000Z",
        json!([{ "type": "text", "text": text }]),
    );
    note["isMeta"] = json!(true);
    note["ownNote"] = json!(true);
    assert!(load(&[note]).await.is_empty());
}

#[tokio::test]
async fn native_rows_reload_the_same_rows_their_stream_frames_produced() {
    let blocks = [
        json!({"type": "thinking", "thinking": "Synthetic progress note", "signature": "synthetic-signature"}),
        json!({"type": "text", "text": "Synthetic answer"}),
        json!({"type": "tool_use", "id": "toolu_synthetic", "name": "Bash", "input": {"command": "true"}}),
    ];
    for (model, request, thinking) in [
        (
            "claude-opus-5-6",
            Some("req_synthetic"),
            "assistant-progress",
        ),
        ("glm-5.4", None, "thinking"),
        ("claude-opus-5-6", None, "thinking"),
    ] {
        let (rows, frames): (Vec<_>, Vec<_>) = blocks
            .iter()
            .enumerate()
            .map(|(index, block)| {
                let uuid = format!("synthetic-row-{index}");
                let row = native(
                    &uuid,
                    model,
                    Some("updates"),
                    request,
                    json!([block.clone()]),
                );
                let mut frame = json!({
                    "type": "assistant", "uuid": uuid, "thinking_display": "updates",
                    "message": {"id": "msg_synthetic", "role": "assistant", "model": model, "content": [block.clone()]},
                });
                if let Some(request) = request {
                    frame["request_id"] = json!(request);
                }
                (row, frame)
            })
            .unzip();
        let native_rows = load(&rows).await;
        let stream_rows = frames
            .iter()
            .flat_map(|frame| {
                convert_cli_message_to_chat_messages(frame, "2026-01-01T00:00:00.000Z")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            shape(&stream_rows),
            shape(&native_rows),
            "{model} {request:?}"
        );
        assert_eq!(
            kinds(&native_rows),
            [thinking, "assistant-message", "bash-tool-use"],
            "{model} {request:?}"
        );
        assert_eq!(
            shape(&native_rows),
            [
                (
                    thinking.to_owned(),
                    "Synthetic progress note".to_owned(),
                    Some("synthetic-row-0".into()),
                    Some(0)
                ),
                (
                    "assistant-message".to_owned(),
                    "Synthetic answer".to_owned(),
                    Some("synthetic-row-1".into()),
                    Some(0)
                ),
                (
                    "bash-tool-use".to_owned(),
                    String::new(),
                    Some("synthetic-row-2".into()),
                    Some(0)
                ),
            ]
        );
    }
}

#[tokio::test]
async fn preserves_exact_recognized_steering_text_and_bypasses_provider_owned_filters() {
    let spaced = "  keep boundary whitespace  ";
    let caveat = "Caveat: keep the existing fallback";
    let reminder = "<system-reminder>literal guidance</system-reminder>";
    let rows = load(&[
        message(
            "user",
            "following-batch",
            "2026-01-01T00:00:01.000Z",
            steering(&[spaced, caveat]),
        ),
        queued("inline-steer", steering(&[reminder])),
    ])
    .await;
    assert_eq!(user_content(&rows), [spaced, caveat, reminder]);
}

#[tokio::test]
async fn projects_following_command_batches_and_inline_queued_commands_as_separate_inputs() {
    let rows = load(&[
        message(
            "user",
            "original",
            "2026-01-01T00:00:00.000Z",
            json!("original prompt"),
        ),
        message(
            "user",
            "following-batch",
            "2026-01-01T00:00:01.000Z",
            steering(&["first steer", "/second steer"]),
        ),
        queued("inline-steer", steering(&["inline steer"])),
    ])
    .await;
    assert_eq!(
        user_content(&rows),
        [
            "original prompt",
            "first steer",
            "/second steer",
            "inline steer"
        ]
    );
    for (row, id, line, ordinal) in [
        (&rows[0], "original", 1, 0),
        (&rows[1], "following-batch", 2, 0),
        (&rows[2], "following-batch", 2, 1),
        (&rows[3], "inline-steer", 3, 0),
    ] {
        let source = get_native_message_revision_source(row).unwrap();
        assert_eq!(source.entry_id.as_deref(), Some(id));
        assert_eq!(source.line_number.unwrap().0, f64::from(line));
        assert_eq!(source.within_source_ordinal, Some(ordinal));
    }
}

#[tokio::test]
async fn renders_a_re_appended_entry_once_and_keeps_the_first_occurrence_identity() {
    let mut user = message(
        "user",
        "user-1",
        "2026-01-01T00:00:00.000Z",
        json!("keep me"),
    );
    user["parentUuid"] = Value::Null;
    let mut assistant = message(
        "assistant",
        "assistant-1",
        "2026-01-01T00:00:01.000Z",
        json!([{"type": "text", "text": "answer"}]),
    );
    assistant["parentUuid"] = json!("user-1");
    let mut repeated_user = user.clone();
    repeated_user["parentUuid"] = json!("assistant-1");
    repeated_user["timestamp"] = json!("2026-01-01T00:00:03.000Z");
    let mut repeated_assistant = assistant.clone();
    repeated_assistant["timestamp"] = json!("2026-01-01T00:00:04.000Z");

    let rows = load(&[user, assistant, repeated_user, repeated_assistant]).await;
    assert!(matches!(&rows[..],
        [first, second] if matches!(&first.value, ChatMessage::User(user) if user.content == "keep me")
            && matches!(&second.value, ChatMessage::Assistant(assistant) if assistant.content == "answer")
    ));
    for (row, id, line) in [(&rows[0], "user-1", 1), (&rows[1], "assistant-1", 2)] {
        let source = get_native_message_revision_source(row).unwrap();
        assert_eq!(source.entry_id.as_deref(), Some(id));
        assert_eq!(source.line_number.unwrap().0, f64::from(line));
    }
}
