use garcon_contract::{chat_types::ToolUseChatMessage, chat_view::TranscriptMessage};
use garcon_js::{
    json::{self, Opaque},
    number_to_string, utf16,
};
use serde_json::Value;

use crate::terminal_output::{terminal_body, terminal_line};

const MESSAGE_TEXT_LIMIT: usize = 4_000;
const DATA_URL_OMISSION: &str = "[data URL omitted from text output]";
const TRUNCATION_MARKER: &str = "... [truncated; use read --json for the complete bounded value or export for the complete transcript]";

pub fn format_transcript_message(entry: &TranscriptMessage) -> Result<String, serde_json::Error> {
    let mut wire: Value = json::from_slice(&serde_json::to_vec(&entry.message)?)?;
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
        serde_json::to_string_pretty(&Opaque::from(payload))?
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
        ("user-message", Some(presentation)) => match presentation["style"]
            .as_str()
            .filter(|style| !style.is_empty())
        {
            Some(style) => format!(" (CLI {style})"),
            None => " (CLI)".into(),
        },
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
    Ok(format!(
        "{summary}\n{}",
        terminal_body(&truncate_transcript_text(&content))
    ))
}

pub fn format_permission_requested_tool(
    tool: &ToolUseChatMessage,
) -> Result<String, serde_json::Error> {
    let mut wire: Value = json::from_slice(&serde_json::to_vec(tool)?)?;
    if let Some(wire) = wire.as_object_mut() {
        wire.shift_remove("type");
        wire.shift_remove("timestamp");
    }
    redact_data_urls(&mut wire);
    Ok(terminal_body(&truncate_transcript_text(
        &serde_json::to_string_pretty(&Opaque::from(wire))?,
    )))
}

fn redact_data_url(value: &str) -> &str {
    if value.starts_with("data:") {
        DATA_URL_OMISSION
    } else {
        value
    }
}

fn redact_data_urls(value: &mut Value) {
    match value {
        Value::String(text) if text.starts_with("data:") => *text = DATA_URL_OMISSION.into(),
        Value::Array(items) => items.iter_mut().for_each(redact_data_urls),
        Value::Object(items) => items.values_mut().for_each(redact_data_urls),
        _ => {}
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
