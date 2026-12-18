use garcon_agent_antigravity::acp_event_converter::{
    AntigravityAcpEventConverter, split_executor_error,
};
use garcon_agents_acp::event_converter::{
    AcpEventConverter, AcpRuntimeBoundary, AcpSessionUpdateContext, as_object,
};
use garcon_cases::{CaseError, replay, text, unknown};
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::native_message_source::{NativeSourced, get_native_message_source};
use serde::Serialize;
use serde_json::{Value, json};

#[path = "../support/event_text_runs.rs"]
mod event_text_runs;

fn wire(value: impl Serialize) -> Result<Value, CaseError> {
    let bytes =
        serde_json::to_vec(&value).map_err(|error| CaseError::undeliverable(error.to_string()))?;
    garcon_js::json::from_slice(&bytes).map_err(|error| CaseError::undeliverable(error.to_string()))
}

fn string(value: &Value) -> Result<&str, CaseError> {
    value
        .as_str()
        .ok_or_else(|| CaseError::undeliverable("expected a string"))
}

fn context(value: &Value) -> Result<AcpSessionUpdateContext, CaseError> {
    Ok(AcpSessionUpdateContext {
        chat_id: string(&value["chatId"])?.to_owned(),
        session_id: string(&value["sessionId"])?.to_owned(),
        timestamp: string(&value["timestamp"])?.to_owned(),
    })
}

fn boundary(value: &Value) -> Result<AcpRuntimeBoundary, CaseError> {
    Ok(match string(&value["kind"])? {
        "stderr" => AcpRuntimeBoundary::Stderr,
        "permission-request" => AcpRuntimeBoundary::PermissionRequest {
            tool_call_id: string(&value["toolCallId"])?.to_owned(),
        },
        "permission-settlement" => AcpRuntimeBoundary::PermissionSettlement {
            tool_call_id: string(&value["toolCallId"])?.to_owned(),
        },
        other => {
            return Err(CaseError::undeliverable(format!(
                "unknown ACP boundary {other}"
            )));
        }
    })
}

fn scripted_events(steps: &[Value]) -> Result<Value, CaseError> {
    let converter = AntigravityAcpEventConverter::default();
    steps
        .iter()
        .map(|step| match string(&step[0])? {
            "beginTurn" => {
                converter.begin_turn(string(&step[1])?);
                Ok(Value::Null)
            }
            "fromSessionUpdate" => {
                wire(converter.from_session_update(as_object(&step[1]), &context(&step[2])?))
            }
            "permissionToolUse" => {
                wire(converter.permission_tool_use(as_object(&step[1]), &context(&step[2])?))
            }
            "endTurn" => wire(converter.end_turn(string(&step[1])?, &context(&step[2])?)),
            "flushPending" => {
                wire(converter.flush_pending(&context(&step[1])?, &boundary(&step[2])?))
            }
            "takeTurnFailure" => Ok(json!(converter.take_turn_failure(string(&step[1])?))),
            "releaseSession" => {
                converter.release_session(string(&step[1])?);
                Ok(Value::Null)
            }
            other => Err(CaseError::undeliverable(format!(
                "unknown ACP event step {other}"
            ))),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn dispatch(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    match function {
        "scriptedAntigravityEvents" => {
            let steps = unknown(function, args.first())?;
            let steps = event_text_runs::unpack(steps.into_owned())?;
            scripted_events(
                steps
                    .as_array()
                    .ok_or_else(|| CaseError::undeliverable("expected event steps"))?,
            )
            .map(event_text_runs::pack)
        }
        "splitExecutorError" => {
            let chunk = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("expected text"))?;
            let result = split_executor_error(chunk);
            Ok(json!({"text": result.text, "failure": result.failure}))
        }
        _ => Err(CaseError::unhandled(function)),
    }
}

#[test]
fn recorded_antigravity_event_converter_cases_match() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/event-converter"),
        dispatch,
    );
}

fn session_context() -> AcpSessionUpdateContext {
    AcpSessionUpdateContext {
        chat_id: "chat".to_owned(),
        session_id: "session".to_owned(),
        timestamp: "now".to_owned(),
    }
}

fn text_update(kind: &str, text: &str, message_id: Option<&str>) -> Value {
    let mut update = json!({
        "sessionUpdate": kind,
        "content": { "type": "text", "text": text }
    });
    if let Some(message_id) = message_id {
        update["messageId"] = json!(message_id);
    }
    update
}

fn reply(text: &str, id: Option<&str>) -> Value {
    text_update("agent_message_chunk", text, id)
}

fn thought(text: &str, id: Option<&str>) -> Value {
    text_update("agent_thought_chunk", text, id)
}

fn read_file_call(id: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call",
        "toolCallId": id,
        "name": "read_file",
        "rawInput": { "Path": "notes.txt" }
    })
}

fn send(
    converter: &AntigravityAcpEventConverter,
    context: &AcpSessionUpdateContext,
    update: Value,
) -> Vec<ChatMessage> {
    let notification = json!({ "update": update });
    converter.from_session_update(as_object(&notification), context)
}

fn source_entry_id(row: &NativeSourced<ChatMessage>) -> Option<String> {
    get_native_message_source(row).and_then(|source| source.entry_id)
}

fn assistant_entry(rows: &[NativeSourced<ChatMessage>], content: &str) -> Option<String> {
    let [row] = rows else {
        panic!("expected one row, got {}", rows.len());
    };
    assert!(matches!(&row.value, ChatMessage::Assistant(answer) if answer.content == content));
    source_entry_id(row)
}

#[test]
fn marks_only_the_final_assistant_row_with_the_last_assistant_message_id() {
    let (c, ctx) = (AntigravityAcpEventConverter::default(), session_context());
    let send_update = |update| send(&c, &ctx, update);
    c.begin_turn(&ctx.session_id);
    assert!(send_update(thought("Inspecting.", Some("step-1"))).is_empty());
    assert!(matches!(
        send_update(reply("Checking.", Some("step-1"))).as_slice(),
        [ChatMessage::Thinking(_)]
    ));
    assert!(matches!(
        send_update(read_file_call("call-1")).as_slice(),
        [ChatMessage::Assistant(answer), ChatMessage::ToolUse(_)]
            if answer.content == "Checking."
    ));
    assert!(send_update(reply("Final answer.", Some("step-2"))).is_empty());
    assert!(send_update(reply("", Some("step-3"))).is_empty());
    assert!(send_update(reply("", None)).is_empty());
    assert!(
        send_update(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type":"image","mimeType":"image/png","data":"AA=="}
        }))
        .is_empty()
    );
    let rows = c.finish_prompt(&ctx);
    assert_eq!(
        assistant_entry(&rows, "Final answer.").as_deref(),
        Some("step-2")
    );
}

#[test]
fn clears_stale_message_ids_between_prompts_and_on_tool_flushes() {
    let (c, ctx) = (AntigravityAcpEventConverter::default(), session_context());
    let send_update = |update| send(&c, &ctx, update);
    c.begin_turn(&ctx.session_id);
    for (text, id, expected) in [
        ("First.", Some("step-3"), Some("step-3")),
        ("Second.", None, None),
        ("Third.", Some("step-4"), Some("step-4")),
    ] {
        assert!(send_update(reply(text, id)).is_empty());
        let rows = c.finish_prompt(&ctx);
        assert_eq!(assistant_entry(&rows, text).as_deref(), expected);
    }

    c.begin_turn(&ctx.session_id);
    assert!(send_update(reply("Checking.", Some("step-5"))).is_empty());
    assert!(matches!(
        send_update(read_file_call("call-2")).as_slice(),
        [ChatMessage::Assistant(_), ChatMessage::ToolUse(_)]
    ));
    assert!(send_update(reply("After tool.", None)).is_empty());
    let rows = c.finish_prompt(&ctx);
    assert_eq!(assistant_entry(&rows, "After tool."), None);

    c.begin_turn(&ctx.session_id);
    assert!(send_update(reply("Before tool.", Some("step-6"))).is_empty());
    assert!(matches!(
        send_update(read_file_call("call-3")).as_slice(),
        [ChatMessage::Assistant(_), ChatMessage::ToolUse(_)]
    ));
    assert!(c.finish_prompt(&ctx).is_empty());
}

#[test]
fn marks_only_assistant_messages_and_never_thought_or_error_rows() {
    let (c, ctx) = (AntigravityAcpEventConverter::default(), session_context());
    let send_update = |update| send(&c, &ctx, update);
    c.begin_turn(&ctx.session_id);
    assert!(send_update(thought("Shared thinking.", Some("step-9"))).is_empty());
    assert!(matches!(
        send_update(reply("Shared step.", Some("step-9"))).as_slice(),
        [ChatMessage::Thinking(_)]
    ));
    let rows = c.finish_prompt(&ctx);
    assert_eq!(
        assistant_entry(&rows, "Shared step.").as_deref(),
        Some("step-9")
    );

    c.begin_turn(&ctx.session_id);
    assert!(send_update(thought("Only a thought.", Some("step-10"))).is_empty());
    let rows = c.finish_prompt(&ctx);
    assert!(matches!(
        rows.as_slice(),
        [row] if matches!(&row.value, ChatMessage::Thinking(_))
            && source_entry_id(row).is_none()
    ));

    c.begin_turn(&ctx.session_id);
    assert!(
        send_update(reply(
            "\n\u{26a0} agent executor error: boom",
            Some("step-11")
        ))
        .is_empty()
    );
    let rows = c.finish_prompt(&ctx);
    assert!(matches!(
        rows.as_slice(),
        [row] if matches!(&row.value, ChatMessage::Error(_))
            && source_entry_id(row).is_none()
    ));
}

#[test]
fn matches_only_the_complete_marker_chunk() {
    assert_eq!(
        split_executor_error("agent executor error: quoted by the model").failure,
        None
    );
    assert_eq!(
        split_executor_error("Note: \u{26a0} agent executor error: not at a line start").failure,
        None
    );
    assert_eq!(
        split_executor_error("\n\u{26a0} agent executor error: Error 429\n")
            .failure
            .as_deref(),
        Some("Antigravity agent executor error: Error 429")
    );
}
