use super::*;

const AT: &str = "2026-01-01T00:00:00.000Z";
const QUEUED_AT: &str = "2026-01-01T00:00:02.500Z";

fn assert_source(row: &NativeSourced<ChatMessage>, entry: &str, line: u32) {
    let source = get_native_message_revision_source(row).unwrap();
    assert_eq!(source.entry_id.as_deref(), Some(entry));
    assert_eq!(source.line_number.unwrap().0, f64::from(line));
}

#[tokio::test]
async fn preserves_a_captured_cli_entity_bearing_input_with_its_native_identity() {
    let content = "Synthetic input: &amp; &lt; &gt; &quot; &#39; <literal>";
    let rows = load(&[message("user", "entity-input", AT, json!(content))]).await;
    assert_eq!(user_content(&rows), [content]);
    assert_source(&rows[0], "entity-input", 1);
}

#[tokio::test]
async fn converts_a_user_input_persisted_only_as_a_queued_command_attachment() {
    let content = "Synthetic queued prompt";
    let rows = load(&[queued("queued-only", json!(content))]).await;
    assert_eq!(user_content(&rows), [content]);
    assert!(matches!(&rows[0].value, ChatMessage::User(user) if user.timestamp == QUEUED_AT));
    assert_source(&rows[0], "queued-only", 1);
}

#[tokio::test]
async fn projects_queued_s_provenance_without_dropping_assistant_output() {
    let content = "Synthetic queued prompt";
    for (provenance, visible) in [
        (json!({"origin": {"kind": "peer"}}), false),
        (json!({"origin": {"kind": "future-provider-kind"}}), false),
        (json!({"origin": {"kind": "auto-continuation"}}), false),
        (json!({"isMeta": true}), false),
        (json!({"origin": {"kind": "human"}}), true),
        (json!({}), true),
    ] {
        let mut input = queued("queued-provenance", json!(content));
        input["attachment"]
            .as_object_mut()
            .unwrap()
            .extend(provenance.as_object().unwrap().clone());
        let rows = load(&[
            input,
            message(
                "assistant",
                "queued-reply",
                "2026-01-01T00:00:03.000Z",
                json!("Synthetic reply"),
            ),
        ])
        .await;
        assert_eq!(rows.len(), if visible { 2 } else { 1 }, "{provenance}");
        if visible {
            assert!(matches!(&rows[0].value, ChatMessage::User(user) if user.content == content));
        }
        assert!(
            matches!(&rows.last().unwrap().value, ChatMessage::Assistant(reply) if reply.content == "Synthetic reply")
        );
    }
}

#[tokio::test]
async fn keeps_recognized_queued_steering_despite_nested_provider_metadata() {
    let mut input = queued("queued-steering", steering(&["Synthetic steering"]));
    input["attachment"]["origin"] = json!({"kind": "peer"});
    input["attachment"]["isMeta"] = json!(true);
    assert_eq!(user_content(&load(&[input]).await), ["Synthetic steering"]);
}

#[tokio::test]
async fn prefers_queued_attachment_provenance_to_enclosing_entry_provenance() {
    let mut input = queued("queued-provenance-conflict", json!("Synthetic peer prompt"));
    input["origin"] = json!({"kind": "human"});
    input["attachment"]["origin"] = json!({"kind": "peer"});
    assert!(load(&[input]).await.is_empty());
}

#[tokio::test]
async fn retains_entry_level_queued_filtering_for_j() {
    for metadata in [json!({"origin": {"kind": "peer"}}), json!({"isMeta": true})] {
        let mut input = queued("queued-entry-provenance", json!("Synthetic queued prompt"));
        input
            .as_object_mut()
            .unwrap()
            .extend(metadata.as_object().unwrap().clone());
        assert!(load(&[input]).await.is_empty(), "{metadata}");
    }
}

#[tokio::test]
async fn filters_provider_origin_messages_while_preserving_human_user_messages() {
    let text = "A task completed with ordinary-looking prose.";
    let operation = json!({
        "sessionId": SESSION, "type": "queue-operation", "uuid": "queue-1",
        "timestamp": AT, "operation": "enqueue", "content": "Synthetic queued text",
    });
    let mut attachment = queued(
        "task-attachment",
        json!("<task-notification>Synthetic done</task-notification>"),
    );
    attachment["attachment"]["commandMode"] = json!("task-notification");
    let with_origin = |id, index, origin, content| {
        let mut row = message(
            "user",
            id,
            &format!("2026-01-01T00:00:0{index}.000Z"),
            json!(content),
        );
        row["origin"] = json!({"kind": origin});
        row
    };
    let rows = load(&[
        operation,
        attachment,
        with_origin("task-user", 2, "task-notification", text),
        with_origin("peer-user", 3, "peer", "Ordinary peer input."),
        with_origin(
            "future-provider-user",
            4,
            "future-provider-kind",
            "Ordinary provider input.",
        ),
        message(
            "user",
            "fallback-task-user",
            "2026-01-01T00:00:05.000Z",
            json!("<task-notification>Synthetic fallback</task-notification>"),
        ),
        with_origin("human-user", 6, "human", "Explicitly human input."),
        message(
            "user",
            "normal-user",
            "2026-01-01T00:00:07.000Z",
            json!(text),
        ),
    ])
    .await;
    assert_eq!(user_content(&rows), ["Explicitly human input.", text]);
    assert_source(&rows[0], "human-user", 7);
    assert_source(&rows[1], "normal-user", 8);
}

#[tokio::test]
async fn preserves_ask_user_question_tool_use_result_metadata_from_jsonl_tool_results() {
    let question = message(
        "assistant",
        "question",
        AT,
        json!([{
            "type": "tool_use", "id": "synthetic-tool", "name": "AskUserQuestion",
            "input": {"questions": [{
                "question": "Which mode?", "header": "Mode", "multiSelect": false,
                "options": [{"label": "Careful", "description": "Detailed path."}],
            }]},
        }]),
    );
    let mut answer = message(
        "user",
        "answer",
        "2026-01-01T00:00:01.000Z",
        json!([{
            "type": "tool_result", "tool_use_id": "synthetic-tool", "content": "Synthetic answer recorded.",
        }]),
    );
    answer["toolUseResult"] = json!({
        "questions": [{"question": "Which mode?"}], "answers": {"Which mode?": "Careful"},
    });
    let rows = load(&[question, answer]).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(encoded(&rows[0])["type"], "ask-user-question-tool-use");
    assert_eq!(encoded(&rows[1])["type"], "tool-result");
    assert_eq!(
        encoded(&rows[1])["content"]["toolUseResult"]["answers"],
        json!({"Which mode?": "Careful"}),
    );
}
