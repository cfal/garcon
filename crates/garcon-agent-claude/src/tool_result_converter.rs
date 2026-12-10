use garcon_agents_common::shared::normalize_util::normalize_tool_result_content;
use garcon_js::json::Opaque;
use serde_json::{Map, Value};

const UNREAD_METADATA_FIELDS: [&str; 4] = [
    "originalFile",
    "structuredPatch",
    "backgroundCwdHint",
    "noOutputExpected",
];
const COMMAND_OUTPUT_FIELDS: [&str; 2] = ["stdout", "stderr"];

pub(crate) fn claude_tool_result_content(
    content: Option<&Opaque>,
    tool_use_result: Option<&Opaque>,
) -> Opaque {
    let normalized = normalize_tool_result_content(content);
    let Some(Value::Object(metadata)) = tool_use_result.map(Opaque::as_value) else {
        return normalized;
    };
    let mut normalized = normalized.into_value();
    if let Some(fields) = normalized.as_object_mut() {
        let metadata = metadata_beyond_content(metadata, fields);
        if metadata.is_empty() {
            fields.shift_remove("toolUseResult");
        } else {
            fields.insert("toolUseResult".to_owned(), Value::Object(metadata));
        }
    }
    normalized.into()
}

fn metadata_beyond_content(
    metadata: &Map<String, Value>,
    content: &Map<String, Value>,
) -> Map<String, Value> {
    let mut metadata = metadata.clone();
    for field in UNREAD_METADATA_FIELDS {
        metadata.shift_remove(field);
    }
    if let Some(raw) = content.get("raw").and_then(Value::as_str) {
        for field in COMMAND_OUTPUT_FIELDS {
            if metadata
                .get(field)
                .and_then(Value::as_str)
                .is_some_and(|output| raw.contains(output))
            {
                metadata.shift_remove(field);
            }
        }
    }
    if let Some(Value::Object(file)) = metadata.get_mut("file")
        && let Some(body) = carried_file_body(file, content)
    {
        file.shift_remove(body);
        if file.is_empty() {
            metadata.shift_remove("file");
        }
    }
    metadata
}

fn carried_file_body(
    file: &Map<String, Value>,
    content: &Map<String, Value>,
) -> Option<&'static str> {
    if let (Some(raw), Some(text)) = (
        content.get("raw").and_then(Value::as_str),
        file.get("content").and_then(Value::as_str),
    ) && carries_file_text(raw, text)
    {
        return Some("content");
    }
    let data = file.get("base64").and_then(Value::as_str)?;
    let items = content.get("items").and_then(Value::as_array)?;
    items
        .iter()
        .any(|item| is_base64_image_of(item, data))
        .then_some("base64")
}

fn is_base64_image_of(item: &Value, data: &str) -> bool {
    let source = &item["source"];
    item["type"] == "image" && source["type"] == "base64" && source["data"] == data
}

fn carries_file_text(raw: &str, text: &str) -> bool {
    raw.contains(text) || is_numbered_listing_of(raw, text)
}

fn is_numbered_listing_of(raw: &str, text: &str) -> bool {
    let mut listed_lines = raw.split('\n');
    let mut last_number: Option<u64> = None;
    text.split('\n').all(|line| {
        let Some(number) = listed_lines
            .next()
            .and_then(|listed| listed.strip_suffix(line))
            .and_then(listing_line_number)
        else {
            return false;
        };
        let consecutive = last_number.is_none_or(|last| last.checked_add(1) == Some(number));
        last_number = Some(number);
        consecutive
    })
}

fn listing_line_number(prefix: &str) -> Option<u64> {
    let digits = prefix.trim_start_matches(' ').strip_suffix(['→', '\t'])?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use garcon_cases::{CaseError, replay, round_tripped};
    use garcon_contract::chat_types::ChatMessage;
    use garcon_interface::native_message_source::NativeSourced;
    use serde_json::json;

    use super::*;
    use crate::{
        cli_protocol::convert_cli_message_to_chat_messages,
        history_loader::{convert_claude_entries, sort_claude_entries},
    };

    const CASES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/cases/tool-result-converter"
    );
    const AT: &str = "2026-01-01T00:00:00.000Z";

    #[test]
    fn recorded_tool_results_match() {
        replay(CASES, |function, args| {
            if function != "claudeToolResultContent" {
                return Err(CaseError::unhandled(function));
            }
            let content = round_tripped(function, args.first())?
                .map(|value| Opaque::from_value(value.into_owned()));
            let metadata = round_tripped(function, args.get(1))?
                .map(|value| Opaque::from_value(value.into_owned()));
            let converted = claude_tool_result_content(content.as_ref(), metadata.as_ref());
            Ok(encoded(&converted))
        });
    }

    fn replay_tool_results_through(
        convert: impl Fn(Value, Option<Value>) -> Vec<NativeSourced<ChatMessage>>,
    ) {
        replay(CASES, |function, args| {
            if function != "claudeToolResultContent" {
                return Err(CaseError::unhandled(function));
            }
            let mut part = json!({"type": "tool_result", "tool_use_id": "synthetic-tool"});
            if let Some(content) = round_tripped(function, args.first())? {
                part["content"] = content.into_owned();
            }
            let metadata = round_tripped(function, args.get(1))?.map(|value| value.into_owned());
            let mut contents: Vec<Value> = convert(part, metadata)
                .iter()
                .filter_map(|row| match &row.value {
                    ChatMessage::ToolResult(result) => Some(encoded(&result.content)),
                    _ => None,
                })
                .collect();
            if contents.len() == 1 {
                return Ok(contents.remove(0));
            }
            Ok(Value::Array(contents))
        });
    }

    fn encoded(content: &Opaque) -> Value {
        garcon_js::json::from_slice(&serde_json::to_vec(content).unwrap()).unwrap()
    }

    #[test]
    fn recorded_tool_results_match_through_the_live_stream() {
        replay_tool_results_through(|part, metadata| {
            let mut frame = json!({
                "type": "user", "uuid": "synthetic-result",
                "message": {"role": "user", "content": [part]},
            });
            if let Some(metadata) = metadata {
                frame["tool_use_result"] = metadata;
            }
            convert_cli_message_to_chat_messages(&frame, AT)
        });
    }

    #[test]
    fn recorded_tool_results_match_through_native_history() {
        replay_tool_results_through(|part, metadata| {
            let mut entry = json!({
                "type": "user", "uuid": "synthetic-result", "sessionId": "synthetic-session",
                "timestamp": AT, "message": {"role": "user", "content": [part]},
            });
            if let Some(metadata) = metadata {
                entry["toolUseResult"] = metadata;
            }
            let entries = vec![NativeSourced::new(Opaque::from_value(entry))];
            convert_claude_entries(&sort_claude_entries(entries)).unwrap()
        });
    }

    #[test]
    fn provider_metadata_replaces_existing_metadata_without_reordering_other_keys() {
        let content = Opaque::parse(r#"{"toolUseResult":{"old":true},"raw":"body"}"#).unwrap();
        let metadata = Opaque::parse(r#"{"exitCode":0,"elapsed":1e21}"#).unwrap();
        let output = claude_tool_result_content(Some(&content), Some(&metadata));
        assert_eq!(
            serde_json::to_string(&output).unwrap(),
            r#"{"toolUseResult":{"exitCode":0,"elapsed":1e+21},"raw":"body"}"#
        );
        let array = Opaque::parse("[1,2]").unwrap();
        assert_eq!(
            claude_tool_result_content(Some(&content), Some(&array)),
            content,
        );
    }
}
