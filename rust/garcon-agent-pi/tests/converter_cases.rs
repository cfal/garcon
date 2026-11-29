use garcon_agent_pi::{
    message_converter::{ConvertPiMessageOptions, convert_pi_message, pi_final_response},
    tool_use_converter::convert_pi_tool_use,
};
use garcon_cases::{CaseError, markers, replay, round_tripped, text};
use garcon_contract::chat_types::{ChatMessage, ToolUseChatMessage};
use garcon_js::{
    ManualClock,
    json::{self as js_json, Opaque},
};
use serde::Serialize;
use serde_json::{Value, json};

fn undeliverable(error: impl std::fmt::Display) -> CaseError {
    CaseError::undeliverable(error.to_string())
}

fn wire(value: impl Serialize) -> Result<Value, CaseError> {
    let bytes = serde_json::to_vec(&value).map_err(undeliverable)?;
    js_json::from_slice(&bytes).map_err(undeliverable)
}

fn instance(class: &str, value: impl Serialize) -> Result<Value, CaseError> {
    let Value::Object(fields) = wire(value)? else {
        return Err(undeliverable("expected a message object"));
    };
    Ok(markers::instance(class, fields))
}

fn encode_tool(row: &ToolUseChatMessage) -> Result<Value, CaseError> {
    use ToolUseChatMessage as Row;
    let class = match row {
        Row::Mcp { .. } => "McpToolUseMessage",
        Row::Exec { .. } => "ExecToolUseMessage",
        Row::PiToolSearch { .. } => "PiToolSearchToolUseMessage",
        Row::Bash { .. } => "BashToolUseMessage",
        Row::Read { .. } => "ReadToolUseMessage",
        Row::List { .. } => "ListToolUseMessage",
        Row::Write { .. } => "WriteToolUseMessage",
        Row::Edit { .. } => "EditToolUseMessage",
        Row::Grep { .. } => "GrepToolUseMessage",
        Row::Glob { .. } => "GlobToolUseMessage",
        Row::Unknown { .. } => "UnknownToolUseMessage",
        _ => return Err(undeliverable("unexpected Pi tool message")),
    };
    instance(class, row)
}

fn encode_message(message: &ChatMessage) -> Result<Value, CaseError> {
    let class = match message {
        ChatMessage::Assistant(_) => "AssistantMessage",
        ChatMessage::Thinking(_) => "ThinkingMessage",
        ChatMessage::ToolResult(_) => "ToolResultMessage",
        ChatMessage::User(_) => "UserMessage",
        ChatMessage::ToolUse(tool) => return encode_tool(tool),
        _ => return Err(undeliverable("unexpected Pi message")),
    };
    instance(class, message)
}

#[test]
fn recorded_pi_tool_use_matches() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/tool-use-converter"
        ),
        |function, args| {
            if function != "convertPiToolUse" {
                return Err(CaseError::unhandled(function));
            }
            let string = |index| {
                text(function, args.get(index))?.ok_or_else(|| undeliverable("expected a string"))
            };
            let input = round_tripped(function, args.get(3))?
                .map(|value| Opaque::from_value(value.into_owned()));
            encode_tool(&convert_pi_tool_use(
                string(0)?,
                string(1)?,
                string(2)?,
                input.as_ref(),
            ))
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

#[test]
fn recorded_pi_messages_match() {
    let stats = replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/message-converter"),
        |function, args| {
            let raw = round_tripped(function, args.first())?;
            let raw = raw.as_deref().unwrap_or(&Value::Null);
            match function {
                "piFinalResponse" => {
                    pi_final_response(raw).map_or_else(|| Ok(markers::undefined()), wire)
                }
                "convertPiMessage" => {
                    let options = round_tripped(function, args.get(1))?;
                    let enabled = |name| {
                        options
                            .as_deref()
                            .and_then(|options| options[name].as_bool())
                            .unwrap_or(true)
                    };
                    let options = ConvertPiMessageOptions {
                        include_tool_calls: enabled("includeToolCalls"),
                        include_tool_results: enabled("includeToolResults"),
                        include_user: enabled("includeUser"),
                    };
                    let messages = convert_pi_message(raw, options, &ManualClock::new(0))
                        .map_err(|error| CaseError::new("RangeError", error.to_string()))?;
                    messages
                        .iter()
                        .map(encode_message)
                        .collect::<Result<Vec<_>, _>>()
                        .map(Value::Array)
                }
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.with_wildcards, 0);
}

fn messages(raw: Value, options: ConvertPiMessageOptions) -> Vec<Value> {
    convert_pi_message(&raw, options, &ManualClock::new(0))
        .unwrap()
        .into_iter()
        .map(|message| wire(message).unwrap())
        .collect()
}

#[test]
fn converts_user_text_and_images() {
    let output = messages(
        json!({
            "role":"user", "timestamp":"2026-01-01T00:00:00.000Z", "content":[
                {"type":"text", "text":"inspect this"},
                {"type":"image", "mimeType":"image/png", "data":"aW1hZ2U="},
            ],
        }),
        Default::default(),
    );
    let [user] = output.as_slice() else {
        panic!("expected one user row");
    };
    assert_eq!(user["type"], "user-message");
    assert_eq!(user["timestamp"], "2026-01-01T00:00:00.000Z");
    assert_eq!(user["content"], "inspect this");
    assert_eq!(
        user["images"],
        json!([{"name":"image-1", "data":"data:image/png;base64,aW1hZ2U="}])
    );
}

#[test]
fn converts_assistant_thinking_text_and_tool_calls_in_order() {
    let output = messages(
        json!({
            "role":"assistant", "timestamp":"2026-01-01T00:00:01.000Z", "content":[
                {"type":"thinking","thinking":"checking files"},
                {"type":"toolCall","id":"tool-1","name":"bash","arguments":{"command":"pwd"}},
                {"type":"text","text":"done"},
            ],
        }),
        Default::default(),
    );
    let [thinking, tool, assistant] = output.as_slice() else {
        panic!("expected three assistant rows");
    };
    assert_eq!(thinking["type"], "thinking");
    assert_eq!(thinking["content"], "checking files");
    assert_eq!(tool["type"], "bash-tool-use");
    assert_eq!(tool["command"], "pwd");
    assert_eq!(assistant["type"], "assistant-message");
    assert_eq!(assistant["content"], "done");
}

#[test]
fn converts_persisted_tool_results_with_durationms() {
    for duration in [None, Some(42)] {
        let mut input = json!({
            "role":"toolResult", "timestamp":"2026-01-01T00:00:02.000Z", "toolCallId":"tool-1",
            "content":{"stdout":"ok"}, "isError":false,
        });
        if let Some(duration) = duration {
            input["durationMs"] = json!(duration);
        }
        let output = messages(input, Default::default());
        let [result] = output.as_slice() else {
            panic!("expected one tool result");
        };
        assert_eq!(result["type"], "tool-result");
        assert_eq!(result["toolId"], "tool-1");
        assert_eq!(result["content"], json!({"stdout":"ok"}));
        assert_eq!(result["isError"], false);
    }
}

#[test]
fn preserves_rejected_tool_calls_and_their_error_results_without_reparsing_argumentserror() {
    let calls = ["bash", "read", "write", "edit"].map(|name| {
        json!({
            "type":"toolCall", "id":name, "name":name, "arguments":{},
            "argumentsError":"Received arguments:\n{\"path\":\"not-a-valid-call\",\"invalid\":.5}",
        })
    });
    let output = messages(
        json!({"role":"assistant", "content":calls}),
        Default::default(),
    );
    assert_eq!(output.len(), 4);
    for (tool, (name, input_field)) in output.iter().zip([
        ("bash", "command"),
        ("read", "filePath"),
        ("write", "filePath"),
        ("edit", "filePath"),
    ]) {
        assert_eq!(tool["type"], format!("{name}-tool-use"));
        assert_eq!(tool["toolId"], name);
        assert_eq!(tool[input_field], "");
    }
    let invalid = "Invalid arguments for tool \"write\"";
    let output = messages(
        json!({
            "role":"toolResult", "toolCallId":"write", "isError":true,
            "content":[{"type":"text", "text":invalid}],
        }),
        Default::default(),
    );
    let [result] = output.as_slice() else {
        panic!("expected one failed tool result");
    };
    assert_eq!(result["type"], "tool-result");
    assert_eq!(result["toolId"], "write");
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["content"],
        json!({"items":[{"type":"text", "text":invalid}]})
    );
}

#[test]
fn can_suppress_live_user_and_tool_result_echoes() {
    let options = ConvertPiMessageOptions {
        include_user: false,
        include_tool_results: false,
        include_tool_calls: false,
    };
    assert!(messages(json!({"role":"user", "content":"hello"}), options).is_empty());
    assert!(
        messages(
            json!({"role":"toolResult", "toolCallId":"tool-1", "content":"ok"}),
            options
        )
        .is_empty()
    );
    let output = messages(
        json!({
            "role":"assistant", "content":[
                {"type":"toolCall","id":"tool-2","name":"bash","arguments":{"command":"ls"}},
                {"type":"text","text":"finished"},
            ],
        }),
        options,
    );
    let [assistant] = output.as_slice() else {
        panic!("expected one assistant row");
    };
    assert_eq!(assistant["type"], "assistant-message");
    assert_eq!(assistant["content"], "finished");
}
