use garcon_agents_acp::event_converter::{
    AcpEventConverter, AcpRuntimeBoundary, AcpSessionUpdateContext,
};
use garcon_contract::chat_types::{ChatMessage, ToolUseChatMessage};
use garcon_contract::file_mention_context::FILE_CONTEXT_SEPARATOR;
use garcon_contract::tool_result_message::tool_result_text_part;
use serde_json::{Map, Value, json};

use super::{EventNormalizer, FxAcpEventConverter, FxHistoryReplay, MAX_TOOL_ENTRIES_PER_SESSION};

const SESSION: &str = "synthetic-fx-session";
const T1: &str = "2026-01-02T03:04:05.006Z";
const T2: &str = "2026-01-02T03:04:06.007Z";

fn params(update: Value) -> Map<String, Value> {
    json!({"sessionId": SESSION, "update": update})
        .as_object()
        .unwrap()
        .clone()
}

fn text(kind: &str, id: &str, value: &str) -> Map<String, Value> {
    params(json!({
        "sessionUpdate": kind,
        "messageId": id,
        "content": {"type": "text", "text": value},
    }))
}

fn image(id: &str, data: &str) -> Map<String, Value> {
    params(json!({
        "sessionUpdate": "user_message_chunk",
        "messageId": id,
        "content": {"type": "image", "data": data, "mimeType": "image/png"},
    }))
}

fn tool_start(id: &str, name: &str) -> Map<String, Value> {
    let raw_input = match name {
        "read_file" => json!({"path": "synthetic.txt"}),
        "shell" => json!({"action": "run", "command": "printf synthetic"}),
        "subagent" => {
            json!({"action": "message", "agent": "synthetic-agent", "message": "synthetic task"})
        }
        _ => json!({"value": "synthetic"}),
    };
    params(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": id,
        "name": name,
        "title": "Synthetic call",
        "kind": "other",
        "status": "pending",
        "rawInput": raw_input,
        "_meta": {"fx": {"toolCall": {"internal": false}}},
    }))
}

fn internal_tool(id: &str) -> Map<String, Value> {
    let mut params = tool_start(id, "read_tool_result");
    params["update"]["_meta"]["fx"]["toolCall"]["internal"] = Value::Bool(true);
    params
}

fn tool_patch(id: &str, status: Option<&str>, value: Option<&str>) -> Map<String, Value> {
    let content =
        value.map(|text| json!([{"type": "content", "content": {"type": "text", "text": text}}]));
    let mut update = Map::from_iter([
        ("sessionUpdate".to_owned(), "tool_call_update".into()),
        ("toolCallId".to_owned(), id.into()),
    ]);
    if let Some(status) = status {
        update.insert("status".to_owned(), status.into());
    }
    if let Some(content) = content {
        update.insert("content".to_owned(), content);
    }
    params(Value::Object(update))
}

fn title_patch(id: &str, title: &str) -> Map<String, Value> {
    params(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": id,
        "title": title,
    }))
}

fn context(timestamp: &str) -> AcpSessionUpdateContext {
    AcpSessionUpdateContext {
        chat_id: "synthetic-chat".to_owned(),
        session_id: SESSION.to_owned(),
        timestamp: timestamp.to_owned(),
    }
}

fn live_push(
    converter: &FxAcpEventConverter,
    update: &Map<String, Value>,
    timestamp: &str,
) -> Vec<ChatMessage> {
    converter.from_session_update(update, &context(timestamp))
}

fn live_finish(converter: &FxAcpEventConverter) -> Vec<ChatMessage> {
    converter.end_turn(SESSION, &context(T2))
}

fn kind(message: &ChatMessage) -> &'static str {
    match message {
        ChatMessage::User(_) => "user",
        ChatMessage::Assistant(_) => "assistant",
        ChatMessage::Thinking(_) => "thinking",
        ChatMessage::ToolUse(_) => "tool-use",
        ChatMessage::ToolResult(_) => "tool-result",
        ChatMessage::Error(_) => "error",
        ChatMessage::Notice(_) => "notice",
        _ => "other",
    }
}

fn kinds(messages: &[ChatMessage]) -> Vec<&'static str> {
    messages.iter().map(kind).collect()
}

fn result_texts(message: &ChatMessage) -> Vec<String> {
    let ChatMessage::ToolResult(result) = message else {
        return Vec::new();
    };
    let value = result.content.as_value();
    if let Some(raw) = value.get("raw").and_then(Value::as_str) {
        return vec![raw.to_owned()];
    }
    value
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| tool_result_text_part(block).map(|part| part.text.to_owned()))
        .collect()
}

fn push_replay(replay: &mut FxHistoryReplay, updates: &[Map<String, Value>]) -> Vec<ChatMessage> {
    let mut rows = Vec::new();
    for update in updates {
        rows.extend(replay.push(update, T1).unwrap());
    }
    rows.extend(replay.finish(T2).unwrap());
    rows
}

#[test]
fn live_user_and_steering_echoes_never_duplicate_inputs() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    let mut steering = text("user_message_chunk", "live-steer", "steer");
    steering["update"]["_meta"] = json!({"fx": {"steering": {"requestId": 42}}});
    assert!(live_push(&converter, &text("agent_message_chunk", "a1", "before"), T1).is_empty());
    let rows = live_push(&converter, &steering, T1);
    assert_eq!(kinds(&rows), ["assistant"]);
    assert!(live_push(&converter, &image("live-steer", "c3ludGhldGlj"), T1).is_empty());
    assert!(live_push(&converter, &text("agent_message_chunk", "a2", "after"), T1).is_empty());
    let rows = live_finish(&converter);
    assert_eq!(kinds(&rows), ["assistant"]);
    let ChatMessage::Assistant(answer) = &rows[0] else {
        panic!("assistant expected");
    };
    assert_eq!(answer.content, "after");
}

#[test]
fn steering_flushes_deferred_results_and_separates_reasoning() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    let start = tool_start("subagent-1", "subagent");
    assert_eq!(kinds(&live_push(&converter, &start, T1)), ["tool-use"]);
    let done = tool_patch("subagent-1", Some("completed"), Some("sent"));
    assert!(live_push(&converter, &done, T1).is_empty());
    let before = text("agent_thought_chunk", "a1", "first thought");
    assert!(live_push(&converter, &before, T1).is_empty());
    let rows = converter.flush_pending(&context(T1), &AcpRuntimeBoundary::SteeringDelivery);
    assert_eq!(kinds(&rows), ["tool-result", "thinking"]);
    assert_eq!(result_texts(&rows[0]), ["sent"]);
    let after = text("agent_thought_chunk", "a1", "next thought");
    assert!(live_push(&converter, &after, T2).is_empty());
    assert_eq!(kinds(&live_finish(&converter)), ["thinking"]);
}

#[test]
fn replay_combines_user_text_and_images_and_strips_resolved_file_context() {
    let mut replay = FxHistoryReplay::new(SESSION);
    let prompt = format!("Inspect @notes{FILE_CONTEXT_SEPARATOR}synthetic resolved contents");
    assert!(
        replay
            .push(&text("user_message_chunk", "u1", &prompt), T1)
            .unwrap()
            .is_empty()
    );
    assert!(
        replay
            .push(&image("u1", "c3ludGhldGlj"), T1)
            .unwrap()
            .is_empty()
    );
    let rows = replay.finish(T2).unwrap();
    assert_eq!(kinds(&rows), ["user"]);
    let ChatMessage::User(user) = &rows[0] else {
        panic!("user expected");
    };
    assert_eq!(user.content, "Inspect @notes");
    assert_eq!(user.timestamp, T2);
    let images = user.images.as_ref().unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, "data:image/png;base64,c3ludGhldGlj");
    assert_eq!(images[0].name, "image-1");
}

#[test]
fn missing_image_notices_stay_separate_from_the_replayed_prompt() {
    let updates = [
        text("user_message_chunk", "u1", "Read this"),
        text("user_message_chunk", "u1", "Image #1 unavailable"),
        text("user_message_chunk", "u1", "Image #2 unavailable"),
    ];
    let rows = push_replay(&mut FxHistoryReplay::new(SESSION), &updates);
    let [ChatMessage::User(user)] = rows.as_slice() else {
        panic!("expected a single replayed user message")
    };
    assert_eq!(
        user.content,
        "Read this\nImage #1 unavailable\nImage #2 unavailable"
    );
}

#[test]
fn replay_joins_a_renamed_message_only_through_the_explicit_continuation_hook() {
    let mut joined = FxHistoryReplay::new(SESSION);
    assert!(
        joined
            .push(&text("user_message_chunk", "older-generated", "same"), T1)
            .unwrap()
            .is_empty()
    );
    joined.expect_continuation();
    assert!(
        joined
            .push(
                &text("user_message_chunk", "newer-generated", "-joined"),
                T1
            )
            .unwrap()
            .is_empty()
    );
    assert!(
        joined
            .push(&image("newer-generated", "aW1hZ2U="), T1)
            .unwrap()
            .is_empty()
    );
    let rows = joined.finish(T2).unwrap();
    assert_eq!(kinds(&rows), ["user"]);
    let ChatMessage::User(user) = &rows[0] else {
        panic!("user expected");
    };
    assert_eq!(user.content, "same-joined");
    assert_eq!(user.images.as_ref().unwrap().len(), 1);

    let separate = [
        text("user_message_chunk", "older-generated", "same"),
        text("user_message_chunk", "newer-generated", "same"),
    ];
    let rows = push_replay(&mut FxHistoryReplay::new(SESSION), &separate);
    assert_eq!(kinds(&rows), ["user", "user"]);
    assert!(
        rows.iter()
            .all(|row| matches!(row, ChatMessage::User(user) if user.content == "same"))
    );
}

#[test]
fn replay_rejects_a_broken_continuation_or_a_foreign_session() {
    let mut replay = FxHistoryReplay::new(SESSION);
    replay
        .push(&text("user_message_chunk", "u1", "cut"), T1)
        .unwrap();
    replay.expect_continuation();
    let error = replay
        .push(&text("agent_message_chunk", "a1", "not the user"), T1)
        .unwrap_err();
    assert!(error.to_string().contains("continuation"));

    let mut foreign = text("user_message_chunk", "u2", "foreign");
    foreign.insert("sessionId".to_owned(), "other-session".into());
    let error = replay.push(&foreign, T1).unwrap_err();
    assert!(error.to_string().contains("different session"));
}

#[test]
fn live_and_replay_use_the_same_non_user_normalization() {
    let updates = vec![
        text("agent_thought_chunk", "t1", "consider"),
        text("agent_message_chunk", "a1", "before"),
        tool_start("call-1", "read_file"),
        title_patch("call-1", "Retitled synthetic call"),
        tool_patch("call-1", Some("in_progress"), Some("working")),
        text("agent_message_chunk", "a2", "during"),
        tool_patch("call-1", Some("completed"), Some("done")),
        text("agent_message_chunk", "a3", "after"),
    ];
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    let mut live = Vec::new();
    for update in &updates {
        live.extend(live_push(&converter, update, T1));
    }
    live.extend(live_finish(&converter));
    let replayed = push_replay(&mut FxHistoryReplay::new(SESSION), &updates);
    assert_eq!(
        serde_json::to_string(&live).unwrap(),
        serde_json::to_string(&replayed).unwrap()
    );
    assert_eq!(
        kinds(&live),
        [
            "thinking",
            "assistant",
            "tool-use",
            "assistant",
            "tool-result",
            "assistant"
        ]
    );
}

#[test]
fn title_partial_and_duplicate_terminal_updates_emit_one_tool_pair_in_order() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    let mut rows = Vec::new();
    rows.extend(live_push(
        &converter,
        &text("agent_message_chunk", "a1", "before"),
        T1,
    ));
    rows.extend(live_push(
        &converter,
        &tool_start("call-1", "read_file"),
        T1,
    ));
    assert!(live_push(&converter, &title_patch("call-1", "Read synthetic.txt"), T1).is_empty());
    rows.extend(live_push(
        &converter,
        &text("agent_message_chunk", "a2", "between"),
        T1,
    ));
    rows.extend(live_push(
        &converter,
        &tool_patch("call-1", Some("in_progress"), Some("working")),
        T1,
    ));
    rows.extend(live_push(
        &converter,
        &text("agent_message_chunk", "a3", "after progress"),
        T1,
    ));
    rows.extend(live_push(
        &converter,
        &tool_patch("call-1", Some("completed"), Some("done")),
        T1,
    ));
    assert!(
        live_push(
            &converter,
            &tool_patch("call-1", Some("completed"), Some("done")),
            T1
        )
        .is_empty()
    );
    rows.extend(live_finish(&converter));
    assert_eq!(
        kinds(&rows),
        [
            "assistant",
            "tool-use",
            "assistant",
            "assistant",
            "tool-result"
        ]
    );
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row, ChatMessage::ToolUse(_)))
            .count(),
        1
    );
    let results = rows
        .iter()
        .filter(|row| matches!(row, ChatMessage::ToolResult(_)))
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 1);
    assert_eq!(result_texts(results[0]), ["done"]);
}

#[test]
fn terminal_without_content_keeps_streamed_output_and_structured_command_result() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    assert_eq!(
        live_push(&converter, &tool_start("shell-1", "shell"), T1).len(),
        1
    );
    assert!(
        live_push(
            &converter,
            &tool_patch("shell-1", None, Some("streamed")),
            T1
        )
        .is_empty()
    );
    let mut terminal = tool_patch("shell-1", Some("completed"), None);
    terminal["update"]["command_result"] = json!({
        "kind": "command",
        "command": "printf synthetic",
        "exit_code": 0,
        "timed_out": false,
    });
    let rows = live_push(&converter, &terminal, T1);
    assert_eq!(kinds(&rows), ["tool-result"]);
    assert_eq!(result_texts(&rows[0]), ["streamed"]);
    let ChatMessage::ToolResult(result) = &rows[0] else {
        panic!("result expected");
    };
    assert_eq!(
        garcon_js::json::as_number(&result.content.as_value()["commandResult"]["exit_code"]),
        Some(0.0)
    );
    assert!(!result.is_error);
}

#[test]
fn a_tool_id_can_be_reused_only_by_a_new_start_after_the_terminal() {
    let updates = vec![
        tool_start("reused", "read_file"),
        tool_start("reused", "read_file"),
        tool_patch("reused", Some("completed"), Some("first")),
        tool_patch("reused", Some("completed"), Some("first")),
        tool_start("reused", "read_file"),
        tool_patch("reused", Some("failed"), Some("second")),
    ];
    let rows = push_replay(&mut FxHistoryReplay::new(SESSION), &updates);
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row, ChatMessage::ToolUse(_)))
            .count(),
        2
    );
    let results = rows
        .iter()
        .filter(|row| matches!(row, ChatMessage::ToolResult(_)))
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 2);
    assert_eq!(result_texts(results[0]), ["first"]);
    assert_eq!(result_texts(results[1]), ["second"]);
    let ChatMessage::ToolResult(second) = results[1] else {
        panic!("result expected");
    };
    assert!(second.is_error);
}

#[test]
fn finalized_tools_are_evicted_before_an_early_pending_call_and_orphans_stay_unpaired() {
    let mut normalizer = EventNormalizer::new(false);
    let early = normalizer
        .push(&tool_start("early-pending", "read_file"), T1)
        .unwrap();
    assert_eq!(kinds(&early), ["tool-use"]);
    let mut completed = 0;
    for index in 0..MAX_TOOL_ENTRIES_PER_SESSION + 8 {
        let id = format!("ordinary-{index}");
        let started = normalizer.push(&tool_start(&id, "read_file"), T1).unwrap();
        assert_eq!(kinds(&started), ["tool-use"]);
        let result = normalizer
            .push(
                &tool_patch(&id, Some("completed"), Some("ordinary result")),
                T1,
            )
            .unwrap();
        assert_eq!(kinds(&result), ["tool-result"]);
        completed += 1;
        assert!(normalizer.tools.len() <= MAX_TOOL_ENTRIES_PER_SESSION);
    }
    assert!(normalizer.tools.contains_key("early-pending"));
    assert!(!normalizer.tools.contains_key("ordinary-0"));
    assert!(!normalizer.tools.contains_key("ordinary-1"));

    assert!(
        normalizer
            .push(
                &tool_patch("ordinary-0", Some("completed"), Some("late duplicate")),
                T1
            )
            .unwrap()
            .is_empty()
    );
    let mut named_orphan = tool_start("ordinary-1", "read_file");
    named_orphan["update"]["sessionUpdate"] = Value::from("tool_call_update");
    named_orphan["update"]["status"] = Value::from("completed");
    named_orphan["update"]["content"] = json!([
        {"type": "content", "content": {"type": "text", "text": "named duplicate"}}
    ]);
    assert!(normalizer.push(&named_orphan, T1).unwrap().is_empty());

    let early_result = normalizer
        .push(
            &tool_patch("early-pending", Some("completed"), Some("early result")),
            T2,
        )
        .unwrap();
    assert_eq!(kinds(&early_result), ["tool-result"]);
    let ChatMessage::ToolResult(result) = &early_result[0] else {
        panic!("early result expected");
    };
    assert_eq!(result.tool_id, "early-pending");
    assert_eq!(result_texts(&early_result[0]), ["early result"]);
    assert_eq!(completed, MAX_TOOL_ENTRIES_PER_SESSION + 8);
}

#[test]
fn the_unresolved_tool_limit_fails_before_any_active_call_is_lost() {
    let mut normalizer = EventNormalizer::new(false);
    for index in 0..MAX_TOOL_ENTRIES_PER_SESSION {
        let rows = normalizer
            .push(&tool_start(&format!("active-{index}"), "read_file"), T1)
            .unwrap();
        assert_eq!(kinds(&rows), ["tool-use"]);
    }
    assert_eq!(normalizer.tools.len(), MAX_TOOL_ENTRIES_PER_SESSION);
    let error = normalizer
        .push(&tool_start("one-too-many", "read_file"), T1)
        .unwrap_err();
    assert!(error.to_string().contains("512 unresolved tool calls"));
    assert_eq!(normalizer.tools.len(), MAX_TOOL_ENTRIES_PER_SESSION);
    for index in 0..MAX_TOOL_ENTRIES_PER_SESSION {
        assert!(normalizer.tools.contains_key(&format!("active-{index}")));
    }
    assert!(!normalizer.tools.contains_key("one-too-many"));

    let rows = normalizer
        .push(
            &tool_patch("active-0", Some("completed"), Some("preserved result")),
            T2,
        )
        .unwrap();
    assert_eq!(kinds(&rows), ["tool-result"]);
    let ChatMessage::ToolResult(result) = &rows[0] else {
        panic!("preserved result expected");
    };
    assert_eq!(result.tool_id, "active-0");
    assert_eq!(result_texts(&rows[0]), ["preserved result"]);
}

#[test]
fn only_explicitly_internal_calls_are_hidden_and_unknown_calls_remain_visible() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    assert!(live_push(&converter, &text("agent_message_chunk", "a1", "before"), T1).is_empty());
    assert!(live_push(&converter, &internal_tool("internal-1"), T1).is_empty());
    assert!(
        live_push(
            &converter,
            &tool_patch("internal-1", Some("completed"), Some("secret bookkeeping")),
            T1
        )
        .is_empty()
    );
    assert!(live_push(&converter, &text("agent_message_chunk", "a1", "after"), T1).is_empty());
    let rows = live_finish(&converter);
    assert_eq!(kinds(&rows), ["assistant"]);
    let ChatMessage::Assistant(answer) = &rows[0] else {
        panic!("assistant expected");
    };
    assert_eq!(answer.content, "beforeafter");

    let rows = live_push(
        &converter,
        &tool_start("future-1", "synthetic_future_tool"),
        T1,
    );
    assert_eq!(kinds(&rows), ["tool-use"]);
    let ChatMessage::ToolUse(tool) = &rows[0] else {
        panic!("unknown tool use expected");
    };
    assert_eq!(tool.message_type(), "external-tool-use");
    let rows = live_push(
        &converter,
        &tool_patch("future-1", Some("completed"), Some("visible")),
        T1,
    );
    assert_eq!(kinds(&rows), ["tool-result"]);
}

fn live_and_replay(updates: &[Map<String, Value>]) -> [Vec<ChatMessage>; 2] {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    let mut rows = Vec::new();
    for update in updates {
        rows.extend(live_push(&converter, update, T1));
    }
    rows.extend(live_finish(&converter));
    [
        rows,
        push_replay(&mut FxHistoryReplay::new(SESSION), updates),
    ]
}

#[test]
fn an_internal_call_does_not_hide_a_later_visible_use_of_its_id() {
    for rows in live_and_replay(&[
        internal_tool("shared"),
        tool_patch("shared", Some("completed"), Some("bookkeeping")),
        tool_start("shared", "read_file"),
        tool_patch("shared", Some("completed"), Some("visible")),
    ]) {
        assert_eq!(kinds(&rows), ["tool-use", "tool-result"]);
        assert_eq!(result_texts(&rows[1]), ["visible"]);
    }
}

#[test]
fn progress_does_not_separate_chunks_or_flush_a_deferred_sibling_result() {
    for rows in live_and_replay(&[
        tool_start("parent", "read_file"),
        tool_start("child", "subagent"),
        tool_patch("child", Some("completed"), Some("sent")),
        text("agent_thought_chunk", "t", "think"),
        title_patch("parent", "updated"),
        text("agent_thought_chunk", "t", "ing"),
        text("agent_message_chunk", "a", "an"),
        tool_patch("parent", Some("in_progress"), Some("progress")),
        tool_start("parent", "read_file"),
        text("agent_message_chunk", "a", "swer"),
        tool_patch("child", Some("completed"), Some("report")),
        tool_patch("parent", Some("completed"), Some("done")),
    ]) {
        assert_eq!(
            kinds(&rows),
            [
                "tool-use",
                "tool-use",
                "tool-result",
                "thinking",
                "assistant",
                "tool-result"
            ]
        );
        assert_eq!(result_texts(&rows[2]), ["sent\nreport"]);
        assert!(
            matches!(&rows[3], ChatMessage::Thinking(thought) if thought.content == "thinking")
        );
        assert!(matches!(&rows[4], ChatMessage::Assistant(answer) if answer.content == "answer"));
        assert_eq!(result_texts(&rows[5]), ["done"]);
    }
}

#[test]
fn malformed_reuse_preserves_pending_results_and_allows_the_next_call() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    live_push(&converter, &tool_start("reused", "read_file"), T1);
    live_push(
        &converter,
        &tool_patch("reused", Some("completed"), None),
        T1,
    );
    live_push(&converter, &tool_start("child", "subagent"), T1);
    live_push(
        &converter,
        &tool_patch("child", Some("completed"), Some("report")),
        T1,
    );
    let failure = live_push(&converter, &tool_start("reused", ""), T1);
    assert_eq!(kinds(&failure), ["tool-result", "error"]);
    assert_eq!(result_texts(&failure[0]), ["report"]);
    let rows = live_push(&converter, &tool_start("reused", "shell"), T1);
    assert_eq!(kinds(&rows), ["tool-use"]);
    let rows = live_push(
        &converter,
        &tool_patch("reused", Some("completed"), Some("done")),
        T1,
    );
    assert_eq!(result_texts(&rows[0]), ["done"]);
}

#[test]
fn internal_tool_approvals_keep_the_native_name_even_when_the_call_is_hidden() {
    let converter = FxAcpEventConverter::default();
    let call = internal_tool("call");
    assert!(live_push(&converter, &call, T1).is_empty());
    let mut permission = call["update"].as_object().unwrap().clone();
    let with_meta = permission.clone();
    permission.remove("_meta");
    for approval in [permission, with_meta] {
        assert!(matches!(
            converter.permission_tool_use(&approval, &context(T1)),
            Some(ToolUseChatMessage::External { name, .. }) if name == "read_tool_result"
        ));
    }
}

#[test]
fn question_results_require_a_complete_matching_answer_batch_live_and_on_reload() {
    let mut call = tool_start("question", "ask_user_question");
    call["update"]["rawInput"] = json!({"questions": [
        {"question":" Choose? ", "options":[{"label":" Text "},{"label":"Table"}]},
        {"question":"Notes?", "options":[]}
    ]});
    for (output, answered) in [
        (
            r#"[{"question":"Choose?","answer":"Text"},{"question":"Notes?","answer":"Short"}]"#,
            true,
        ),
        ("(user cancelled the question)", false),
        (
            "(ask_user_question is only available in the interactive shell; ask the user freeform instead)",
            false,
        ),
        ("(ask_user_question: invalid arguments)", false),
        (r#"[{"question":"Choose?","answer":"Text"}]"#, false),
        (r#"[{"question":"Choose?","answer":"Te"#, false),
        (
            r#"[{"question":"Other?","answer":"Text"},{"question":"Notes?","answer":"Short"}]"#,
            false,
        ),
    ] {
        let result = tool_patch("question", Some("completed"), Some(output));
        let converter = FxAcpEventConverter::default();
        converter.begin_turn(SESSION);
        let mut live = live_push(&converter, &call, T1);
        live.extend(live_push(&converter, &result, T1));
        let replay = push_replay(&mut FxHistoryReplay::new(SESSION), &[call.clone(), result]);
        for rows in [live, replay] {
            let [
                ChatMessage::ToolUse(ToolUseChatMessage::AskUserQuestion { questions, .. }),
                ChatMessage::ToolResult(result),
            ] = rows.as_slice()
            else {
                panic!("expected a question paired with its result")
            };
            assert_eq!(questions[0].prompt, "Choose?");
            assert_eq!(questions[0].options[0].label, "Text");
            assert_eq!(result.is_error, !answered);
            let content = result.content.as_value();
            assert_eq!(content["raw"], output);
            let expected = if answered {
                json!({"question-1":"Text", "question-2":"Short"})
            } else {
                json!({})
            };
            assert_eq!(content["toolUseResult"]["answers"], expected);
        }
    }
}

#[test]
fn provider_search_and_trimmed_tool_calls_keep_their_results_live_and_on_reload() {
    for (name, expected) in [
        ("web_search", "web-search-tool-use"),
        ("shell", "external-tool-use"),
    ] {
        let mut call = tool_start("call", name);
        call["update"]["rawInput"] = json!({});
        let result = tool_patch("call", Some("completed"), Some("synthetic result"));
        let converter = FxAcpEventConverter::default();
        converter.begin_turn(SESSION);
        let mut live = live_push(&converter, &call, T1);
        live.extend(live_push(&converter, &result, T1));
        let replay = push_replay(&mut FxHistoryReplay::new(SESSION), &[call, result]);
        for rows in [live, replay] {
            assert_eq!(kinds(&rows), ["tool-use", "tool-result"]);
            assert!(
                matches!(&rows[0], ChatMessage::ToolUse(tool) if tool.message_type() == expected)
            );
            assert_eq!(result_texts(&rows[1]), ["synthetic result"]);
        }
    }
}

#[test]
fn sparse_tool_and_permission_updates_preserve_the_original_subagent_call() {
    let mut converter = EventNormalizer::new(false);
    converter.push(&tool_start("call", "subagent"), T1).unwrap();
    let patch = params(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call",
        "name": "", "rawInput": null, "rawOutput": "original", "_meta": null,
    }));
    converter.push(&patch, T1).unwrap();
    let permission = json!({
        "toolCallId": "call", "name": null, "rawInput": null, "rawOutput": null,
    });
    assert!(matches!(
        converter.permission_tool(permission.as_object().unwrap(), T1),
        Some(ToolUseChatMessage::FxSubagent { agent: Some(agent), .. }) if agent == "synthetic-agent"
    ));
    let before = converter.tools["call"].snapshot.clone();
    let permission = json!({
        "toolCallId": "call", "status": "pending",
        "rawInput": {"action": "message", "agent": "permission-only"}
    });
    assert!(matches!(
        converter.permission_tool(permission.as_object().unwrap(), T1),
        Some(ToolUseChatMessage::FxSubagent { agent: Some(agent), .. }) if agent == "permission-only"
    ));
    assert_eq!(converter.tools["call"].snapshot, before);
    assert_eq!(converter.tools["call"].snapshot["rawOutput"], "original");
    assert_eq!(
        converter.tools["call"].snapshot["_meta"]["fx"]["toolCall"]["internal"],
        false
    );
    assert!(
        converter
            .push(&tool_patch("call", Some("completed"), Some("sent")), T2)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn subagent_terminal_reports_stitch_into_one_result_before_buffered_assistant_text() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    let mut rows = live_push(&converter, &tool_start("subagent-1", "subagent"), T1);
    assert!(
        live_push(
            &converter,
            &tool_patch("subagent-1", Some("completed"), Some("sent")),
            T1
        )
        .is_empty()
    );
    assert!(
        live_push(
            &converter,
            &text("agent_message_chunk", "a1", "parent answer"),
            T1
        )
        .is_empty()
    );
    assert!(
        live_push(
            &converter,
            &text("agent_message_chunk", "a2", "final answer"),
            T1
        )
        .is_empty()
    );
    assert!(
        live_push(
            &converter,
            &tool_patch("subagent-1", Some("completed"), Some("child report")),
            T1
        )
        .is_empty()
    );
    assert!(
        live_push(
            &converter,
            &tool_patch("subagent-1", Some("completed"), Some("child report")),
            T1
        )
        .is_empty()
    );
    rows.extend(live_finish(&converter));
    assert_eq!(
        kinds(&rows),
        ["tool-use", "tool-result", "assistant", "assistant"]
    );
    assert_eq!(result_texts(&rows[1]), ["sent\nchild report"]);
    assert!(
        matches!(&rows[2], ChatMessage::Assistant(answer) if answer.content == "parent answer")
    );
    assert!(matches!(&rows[3], ChatMessage::Assistant(answer) if answer.content == "final answer"));
}

#[test]
fn content_only_subagent_output_after_the_terminal_is_also_stitched() {
    let updates = vec![
        tool_start("subagent-1", "subagent"),
        tool_patch("subagent-1", Some("completed"), Some("sent")),
        tool_patch("subagent-1", None, Some("late child output")),
    ];
    let rows = push_replay(&mut FxHistoryReplay::new(SESSION), &updates);
    assert_eq!(kinds(&rows), ["tool-use", "tool-result"]);
    assert_eq!(result_texts(&rows[1]), ["sent\nlate child output"]);
}

#[test]
fn a_late_subagent_report_after_an_intervening_tool_is_not_a_second_result() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    let mut rows = live_push(&converter, &tool_start("subagent-old", "subagent"), T1);
    rows.extend(live_push(
        &converter,
        &tool_patch("subagent-old", Some("completed"), Some("initial result")),
        T1,
    ));
    rows.extend(live_push(
        &converter,
        &tool_start("intervening", "read_file"),
        T1,
    ));
    rows.extend(live_push(
        &converter,
        &tool_patch("intervening", Some("completed"), Some("other result")),
        T1,
    ));
    let late = tool_patch(
        "subagent-old",
        Some("completed"),
        Some("late child completion"),
    );
    rows.extend(live_push(&converter, &late, T1));
    assert!(live_push(&converter, &late, T1).is_empty());
    rows.extend(live_finish(&converter));

    assert_eq!(
        kinds(&rows),
        [
            "tool-use",
            "tool-result",
            "tool-use",
            "tool-result",
            "notice"
        ]
    );
    let old_results = rows
        .iter()
        .filter(|row| matches!(row, ChatMessage::ToolResult(result) if result.tool_id == "subagent-old"))
        .collect::<Vec<_>>();
    assert_eq!(old_results.len(), 1);
    assert_eq!(result_texts(old_results[0]), ["initial result"]);
    let ChatMessage::Notice(notice) = &rows[4] else {
        panic!("late report notice expected");
    };
    assert_eq!(notice.content, "late child completion");
    assert_eq!(
        notice.title.as_deref(),
        Some("Late fx subagent report for call subagent-old")
    );
}

#[test]
fn a_late_subagent_report_after_a_turn_boundary_names_the_original_call() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    assert_eq!(
        live_push(&converter, &tool_start("subagent-old", "subagent"), T1).len(),
        1
    );
    assert!(
        live_push(
            &converter,
            &tool_patch("subagent-old", Some("completed"), Some("initial result")),
            T1,
        )
        .is_empty()
    );
    let first = live_finish(&converter);
    assert_eq!(kinds(&first), ["tool-result"]);

    converter.begin_turn(SESSION);
    let mut second = Vec::new();
    assert!(
        live_push(
            &converter,
            &text("user_message_chunk", "next-user", "next prompt"),
            T1
        )
        .is_empty()
    );
    second.extend(live_push(
        &converter,
        &tool_patch(
            "subagent-old",
            Some("completed"),
            Some("late child completion"),
        ),
        T1,
    ));
    second.extend(live_push(
        &converter,
        &text("agent_message_chunk", "follow-up", "follow-up answer"),
        T1,
    ));
    second.extend(live_finish(&converter));
    assert_eq!(kinds(&second), ["notice", "assistant"]);
    let ChatMessage::Notice(notice) = &second[0] else {
        panic!("late report notice expected");
    };
    assert_eq!(
        notice.title.as_deref(),
        Some("Late fx subagent report for call subagent-old")
    );
    assert_eq!(notice.content, "late child completion");
    assert!(
        !second
            .iter()
            .any(|row| matches!(row, ChatMessage::ToolResult(_)))
    );
}

#[test]
fn reused_subagent_ids_fail_closed_instead_of_attributing_late_updates() {
    let converter = FxAcpEventConverter::default();
    converter.begin_turn(SESSION);
    assert_eq!(
        live_push(&converter, &tool_start("reused-subagent", "subagent"), T1).len(),
        1
    );
    assert!(
        live_push(
            &converter,
            &tool_patch("reused-subagent", Some("completed"), Some("old result")),
            T1,
        )
        .is_empty()
    );
    assert_eq!(kinds(&live_finish(&converter)), ["tool-result"]);

    converter.begin_turn(SESSION);
    let rows = live_push(&converter, &tool_start("reused-subagent", "subagent"), T1);
    assert_eq!(kinds(&rows), ["tool-use", "error"]);
    let ChatMessage::Error(error) = &rows[1] else {
        panic!("attribution error expected");
    };
    assert!(error.content.contains("cannot be attributed safely"));
    for name in ["read_file", "shell"] {
        let rows = live_push(&converter, &tool_start("reused-subagent", name), T1);
        assert_eq!(kinds(&rows), ["tool-use", "error"]);
    }
    assert!(
        live_push(
            &converter,
            &tool_patch(
                "reused-subagent",
                Some("completed"),
                Some("late old report")
            ),
            T1,
        )
        .is_empty()
    );
    assert!(
        live_push(
            &converter,
            &tool_patch(
                "reused-subagent",
                Some("completed"),
                Some("ambiguous new result")
            ),
            T1,
        )
        .is_empty()
    );
    assert!(live_finish(&converter).is_empty());
}

#[test]
fn tool_result_references_only_existing_text_blocks() {
    let image = json!({"type": "content", "content": {
        "type": "image", "data": "YWJj", "mimeType": "image/png"
    }});
    let text = json!({"type": "content", "content": {"type": "text", "text": "description"}});
    for (items, expected) in [
        (json!([image]), None),
        (json!([image, text]), Some(vec![1])),
    ] {
        let mut result = tool_patch("call", Some("completed"), None);
        result["update"]["content"] = items.clone();
        let updates = [tool_start("call", "read_file"), result];
        let rows = push_replay(&mut FxHistoryReplay::new(SESSION), &updates);
        let ChatMessage::ToolResult(result) = &rows[1] else {
            panic!("expected tool result")
        };
        assert_eq!(result.content.as_value()["items"], items);
        assert_eq!(result.primary_text_items, expected);
        let wire = serde_json::to_value(result).unwrap();
        assert_eq!(wire.get("primaryTextItems").is_some(), expected.is_some());
    }
}

#[test]
fn tool_state_crosses_a_page_boundary_without_a_text_continuation() {
    let mut replay = FxHistoryReplay::new(SESSION);
    let rows = replay
        .push(&tool_start("paged-call", "read_file"), T1)
        .unwrap();
    assert_eq!(kinds(&rows), ["tool-use"]);
    assert!(
        replay
            .push(&title_patch("paged-call", "Read across pages"), T1)
            .unwrap()
            .is_empty()
    );
    let rows = replay
        .push(
            &tool_patch("paged-call", Some("completed"), Some("paged result")),
            T2,
        )
        .unwrap();
    assert_eq!(kinds(&rows), ["tool-result"]);
    let ChatMessage::ToolResult(result) = &rows[0] else {
        panic!("expected tool result")
    };
    assert_eq!(result.content.as_value(), &json!({"raw": "paged result"}));
    assert_eq!(result.primary_text_items, None);
    assert!(replay.finish(T2).unwrap().is_empty());
}

#[test]
fn history_cannot_finish_while_waiting_for_a_continuation() {
    let mut replay = FxHistoryReplay::new(SESSION);
    replay
        .push(&text("user_message_chunk", "m1", "first part"), T1)
        .unwrap();
    replay.expect_continuation();
    assert!(replay.finish(T2).is_err());
}

#[test]
fn assistant_chunks_join_by_identity_not_adjacent_text() {
    let updates = vec![
        text("agent_message_chunk", "a1", "same"),
        text("agent_message_chunk", "a1", "-joined"),
        text("agent_message_chunk", "a2", "same-joined"),
    ];
    let rows = push_replay(&mut FxHistoryReplay::new(SESSION), &updates);
    assert_eq!(kinds(&rows), ["assistant", "assistant"]);
    assert!(matches!(&rows[0], ChatMessage::Assistant(answer) if answer.content == "same-joined"));
    assert!(matches!(&rows[1], ChatMessage::Assistant(answer) if answer.content == "same-joined"));
}
