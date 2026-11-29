use crate::user_input::CLAUDE_STEERING_PROMPT_PREFIX;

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
