use garcon_contract::{chat_types::ToolUseChatMessage, chat_view::TranscriptMessage};
use garcon_js::{json, number_to_string, utf16};
use serde_json::Value;

use crate::output::terminal::{terminal_body, terminal_line};

const MESSAGE_TEXT_LIMIT: usize = 4_000;
const DATA_URL_OMISSION: &str = "[data URL omitted from text output]";
const TRUNCATION_MARKER: &str = "... [truncated; use read --json for the complete bounded value or export for the complete transcript]";

pub(crate) fn format_transcript_message(
    entry: &TranscriptMessage,
) -> Result<String, serde_json::Error> {
    let mut wire = json::to_value(&entry.message)?;
    let message = wire.as_object_mut().ok_or_else(|| {
        serde_json::Error::io(std::io::Error::other("transcript message is not an object"))
    })?;
    let kind = message.shift_remove("type");
    let kind = kind.as_ref().and_then(Value::as_str).unwrap_or_default();
    let timestamp = message.shift_remove("timestamp");
    let timestamp = timestamp
        .as_ref()
        .and_then(Value::as_str)
        .unwrap_or_default();
    let images = message
        .shift_remove("images")
        .and_then(|value| value.as_array().map(Vec::len))
        .unwrap_or_default();
    let title = message.shift_remove("title");
    let presentation = message.shift_remove("presentation");
    let mut content = if let Some(content) = message.get("content").and_then(Value::as_str) {
        redact_data_url(content).to_owned()
    } else {
        let mut payload = Value::Object(std::mem::take(message));
        redact_data_urls(&mut payload);
        let formatted = json::stringify_pretty(&payload);
        json::drop_value(payload);
        formatted
    };
    if images > 0 {
        content.push_str(&format!(
            "\n[{images} image attachments omitted from text output]"
        ));
    }
    let presentation = presentation.as_ref().filter(|value| !value.is_null());
    let title = (if kind == "user-message" {
        presentation.and_then(|value| value["title"].as_str())
    } else {
        None
    })
    .or_else(|| title.as_ref().and_then(Value::as_str))
    .filter(|title| !title.is_empty())
    .map_or_else(String::new, |title| format!(" \u{2014} {title}"));
    let label = match (kind, presentation) {
        ("user-message", Some(presentation))
            if garcon_contract::user_message_presentation::cli_presentation(presentation)
                .is_some() =>
        {
            match presentation["style"]
                .as_str()
                .filter(|style| !style.is_empty())
            {
                Some(style) => format!(" (CLI {style})"),
                None => " (CLI)".into(),
            }
        }
        ("cli-row", Some(presentation)) => format!(
            " (CLI {})",
            presentation["style"].as_str().unwrap_or_default()
        ),
        _ => String::new(),
    };
    let summary = terminal_line(&format!(
        "[{}] {timestamp} {kind}{label}{title}",
        number_to_string(entry.ordinal.0)
    ));
    json::drop_value(wire);
    Ok(format!(
        "{summary}\n{}",
        terminal_body(&truncate_transcript_text(&content))
    ))
}

pub(crate) fn format_permission_requested_tool(
    tool: &ToolUseChatMessage,
) -> Result<String, serde_json::Error> {
    let mut wire = json::to_value(tool)?;
    if let Some(wire) = wire.as_object_mut() {
        wire.shift_remove("type");
        wire.shift_remove("timestamp");
    }
    redact_data_urls(&mut wire);
    let formatted = json::stringify_pretty(&wire);
    json::drop_value(wire);
    Ok(terminal_body(&truncate_transcript_text(&formatted)))
}

fn redact_data_url(value: &str) -> &str {
    if value.starts_with("data:") {
        DATA_URL_OMISSION
    } else {
        value
    }
}

fn redact_data_urls(value: &mut Value) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(text) if text.starts_with("data:") => *text = DATA_URL_OMISSION.into(),
            Value::Array(items) => pending.extend(items),
            Value::Object(items) => pending.extend(items.values_mut()),
            _ => {}
        }
    }
}

fn truncate_transcript_text(content: &str) -> String {
    if utf16::len(content) <= MESSAGE_TEXT_LIMIT {
        return content.into();
    }
    let prefix = String::from_utf16_lossy(
        &content
            .encode_utf16()
            .take(MESSAGE_TEXT_LIMIT)
            .collect::<Vec<_>>(),
    );
    prefix + TRUNCATION_MARKER
}

#[cfg(test)]
mod tests {
    use garcon_contract::chat_types::parse_chat_message;

    use super::*;

    #[test]
    fn formats_and_redacts_a_depth_limit_tool_message_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                let depth = json::MAX_JSON_DEPTH - 2;
                let input = format!(
                    r#"{{"type":"write-stdin-tool-use","toolId":"synthetic-tool","timestamp":"2026-01-01T00:00:00.000Z","input":{}"data:image/png;base64,synthetic"{}}}"#,
                    r#"{"nested":"#.repeat(depth),
                    "}".repeat(depth),
                );
                let message = parse_chat_message(&json::parse(&input).unwrap())
                    .unwrap()
                    .unwrap();
                let display = format_transcript_message(&TranscriptMessage {
                    ordinal: garcon_js::Number(1.0),
                    message,
                })
                .unwrap();
                assert!(display.contains("write-stdin-tool-use"));
                assert!(display.contains(TRUNCATION_MARKER));

                let mut value = json::parse(&input).unwrap();
                redact_data_urls(&mut value);
                let mut leaf = &value["input"];
                for _ in 0..depth {
                    leaf = &leaf["nested"];
                }
                assert_eq!(leaf, DATA_URL_OMISSION);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[test]
fn unstyled_replies_have_no_cli_label() {
    let message = garcon_contract::chat_types::parse_chat_message(&serde_json::json!({
        "type":"user-message","content":"Hello",
        "presentation":{"origin":"cli","replyFrom":"1787974832309199"}
    }))
    .unwrap()
    .unwrap();
    let entry = TranscriptMessage {
        ordinal: garcon_js::Number(1.0),
        message,
    };
    assert!(!format_transcript_message(&entry).unwrap().contains("(CLI"));
}
