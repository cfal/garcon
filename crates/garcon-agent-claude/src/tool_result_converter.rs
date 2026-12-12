use garcon_agents_common::shared::normalize_util::normalize_tool_result_content;
use garcon_js::{json::Opaque, trim, trim_end, trim_start};
use serde_json::{Map, Value};

const UNREAD_METADATA_FIELDS: [&str; 4] = [
    "originalFile",
    "structuredPatch",
    "backgroundCwdHint",
    "noOutputExpected",
];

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
    let carried_stream = content
        .get("raw")
        .and_then(Value::as_str)
        .and_then(|raw| carried_command_stream(metadata, raw));
    metadata
        .iter()
        .filter(|(key, _)| {
            !UNREAD_METADATA_FIELDS.contains(&key.as_str()) && carried_stream != Some(key.as_str())
        })
        .filter_map(|(key, value)| match value {
            Value::Object(file) if key.as_str() == "file" => {
                file_beyond_content(file, content).map(|file| (key.clone(), file))
            }
            value => Some((key.clone(), value.clone())),
        })
        .collect()
}

fn carried_command_stream(metadata: &Map<String, Value>, raw: &str) -> Option<&'static str> {
    let stdout = metadata.get("stdout")?.as_str()?;
    let stderr = metadata.get("stderr")?.as_str()?;
    let (output, errors) = (cli_stdout_text(stdout), trim(stderr));
    let composed = match (output.is_empty(), errors.is_empty()) {
        (_, true) => raw == output,
        (true, false) => raw == errors,
        (false, false) => {
            raw.strip_prefix(output)
                .and_then(|rest| rest.strip_prefix('\n'))
                == Some(errors)
        }
    };
    let (longer, verbatim) = if stdout.len() >= stderr.len() {
        ("stdout", output == stdout)
    } else {
        ("stderr", errors == stderr)
    };
    (composed && verbatim).then_some(longer)
}

fn cli_stdout_text(stdout: &str) -> &str {
    let blank = &stdout[..stdout.len() - trim_start(stdout).len()];
    let blank_lines = blank.rfind('\n').map_or(0, |newline| newline + 1);
    trim_end(&stdout[blank_lines..])
}

fn file_beyond_content(file: &Map<String, Value>, content: &Map<String, Value>) -> Option<Value> {
    let Some(body) = carried_file_body(file, content) else {
        return Some(Value::Object(file.clone()));
    };
    let kept: Map<String, Value> = file
        .iter()
        .filter(|(key, _)| key.as_str() != body)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!kept.is_empty()).then_some(Value::Object(kept))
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
    (single_base64_image(items) == Some(data)).then_some("base64")
}

fn single_base64_image(items: &[Value]) -> Option<&str> {
    let mut payloads = items.iter().filter_map(base64_image_data);
    let first = payloads.next()?;
    payloads.all(|data| data == first).then_some(first)
}

fn base64_image_data(item: &Value) -> Option<&str> {
    let source = &item["source"];
    if item["type"] != "image" || source["type"] != "base64" {
        return None;
    }
    source["data"].as_str()
}

fn carries_file_text(raw: &str, text: &str) -> bool {
    let mut text_lines = text.split('\n');
    let mut text_matches = true;
    let mut last_number: Option<u64> = None;
    for listed in raw.split('\n') {
        let Some((number, line)) = numbered_line(listed) else {
            return raw == text;
        };
        if last_number.is_some_and(|last| last.checked_add(1) != Some(number)) {
            return raw == text;
        }
        last_number = Some(number);
        text_matches = text_matches && text_lines.next() == Some(line);
    }
    text_matches && text_lines.next().is_none()
}

fn numbered_line(listed: &str) -> Option<(u64, &str)> {
    let unpadded = listed.trim_start_matches(' ');
    let digits_end = unpadded.find(|character: char| !character.is_ascii_digit())?;
    let (digits, rest) = unpadded.split_at(digits_end);
    let line = rest.strip_prefix(['→', '\t', ':'])?;
    Some((digits.parse().ok()?, line))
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
            Ok(encoded_tool_results(&convert(part, metadata)))
        });
    }

    fn encoded_tool_results(rows: &[NativeSourced<ChatMessage>]) -> Value {
        let mut contents: Vec<Value> = rows
            .iter()
            .filter_map(|row| match &row.value {
                ChatMessage::ToolResult(result) => Some(encoded(&result.content)),
                _ => None,
            })
            .collect();
        if contents.len() == 1 {
            return contents.remove(0);
        }
        Value::Array(contents)
    }

    fn encoded(content: &Opaque) -> Value {
        garcon_js::json::from_slice(&serde_json::to_vec(content).unwrap()).unwrap()
    }

    fn live_tool_result(part: Value, metadata: Option<Value>) -> Vec<NativeSourced<ChatMessage>> {
        let mut frame = json!({
            "type": "user", "uuid": "synthetic-result",
            "message": {"role": "user", "content": [part]},
        });
        if let Some(metadata) = metadata {
            frame["tool_use_result"] = metadata;
        }
        convert_cli_message_to_chat_messages(&frame, AT)
    }

    fn history_tool_result(
        part: Value,
        metadata: Option<Value>,
    ) -> Vec<NativeSourced<ChatMessage>> {
        let mut entry = json!({
            "type": "user", "uuid": "synthetic-result", "sessionId": "synthetic-session",
            "timestamp": AT, "message": {"role": "user", "content": [part]},
        });
        if let Some(metadata) = metadata {
            entry["toolUseResult"] = metadata;
        }
        let entries = vec![NativeSourced::new(Opaque::from_value(entry))];
        convert_claude_entries(&sort_claude_entries(entries)).unwrap()
    }

    #[test]
    fn recorded_tool_results_match_through_the_live_stream() {
        replay_tool_results_through(live_tool_result);
    }

    #[test]
    fn recorded_tool_results_match_through_native_history() {
        replay_tool_results_through(history_tool_result);
    }

    #[test]
    fn summary_only_edits_discard_the_patch_in_live_and_history_results() {
        let raw = "The file /workspace/synthetic.txt has been updated.";
        let part = json!({"type": "tool_result", "tool_use_id": "synthetic-edit", "content": raw});
        let metadata = json!({
            "filePath": "/workspace/synthetic.txt",
            "structuredPatch": [{
                "oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1,
                "lines": ["-before", "+synthetic-patch-only-marker"],
            }],
        });
        let expected =
            json!({"raw": raw, "toolUseResult": {"filePath": "/workspace/synthetic.txt"}});
        assert_eq!(
            encoded_tool_results(&live_tool_result(part.clone(), Some(metadata.clone()))),
            expected,
        );
        assert_eq!(
            encoded_tool_results(&history_tool_result(part, Some(metadata))),
            expected,
        );
    }

    #[test]
    fn late_listing_errors_allow_verbatim_fallback() {
        for raw in [
            "1\talpha\n2\tbeta\nnot numbered",
            "1\talpha\n2\tbeta\n4\tgamma",
            "18446744073709551615\talpha\n18446744073709551616\tbeta",
            "18446744073709551615\talpha\n0\tbeta",
        ] {
            assert!(carries_file_text(raw, raw), "{raw:?}");
        }
        let valid = "18446744073709551614\talpha\n18446744073709551615\tbeta";
        assert!(carries_file_text(valid, "alpha\nbeta"));
        assert!(!carries_file_text(valid, valid));
    }

    #[test]
    fn numbered_file_text_preserves_trailing_empty_lines() {
        assert!(carries_file_text("1\talpha\n2\t", "alpha\n"));
        assert!(!carries_file_text("1\talpha\n2\t", "alpha"));
        assert!(!carries_file_text("1\talpha", "alpha\n"));
        assert!(carries_file_text("1\talpha\n", "1\talpha\n"));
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
