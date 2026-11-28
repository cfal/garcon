//! Ports `server-agents/amp/src/agents/amp/amp-message.ts`.

use std::collections::HashSet;

use garcon_agents_common::shared::normalize_util::normalize_tool_result_content;
use garcon_contract::chat_types::{
    AssistantMessage, ChatMessage, ThinkingMessage, ToolResultMessage,
};
use garcon_js::{
    json::{Opaque, as_number},
    trim,
};
use serde_json::Value;

use crate::tool_use_converter::{convert_amp_tool_use, is_amp_housekeeping_tool_use};

pub fn get_assistant_content(message: &Value) -> &[Value] {
    message["content"]
        .as_array()
        .or_else(|| message["message"]["content"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub fn get_user_text(message: &Value) -> String {
    get_assistant_content(message)
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(value) => !value.is_empty(),
        Value::Number(_) => as_number(value).is_some_and(|number| number != 0.0),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub(crate) fn tool_result(timestamp: &str, part: &Value) -> ChatMessage {
    ChatMessage::ToolResult(ToolResultMessage::new(
        timestamp.to_owned(),
        part["tool_use_id"].as_str().unwrap_or_default().to_owned(),
        normalize_tool_result_content(
            part.get("content")
                .cloned()
                .map(Opaque::from_value)
                .as_ref(),
        ),
        truthy(&part["is_error"]),
        None,
    ))
}

pub fn convert_amp_message_to_chat_messages(
    timestamp: &str,
    message: &Value,
    hidden: &mut HashSet<String>,
) -> Vec<ChatMessage> {
    if message["type"] != "assistant" {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for part in get_assistant_content(message) {
        match part["type"].as_str() {
            Some("text") => {
                if let Some(text) = part["text"].as_str().filter(|text| !trim(text).is_empty()) {
                    rows.push(ChatMessage::Assistant(AssistantMessage {
                        timestamp: timestamp.to_owned(),
                        content: text.to_owned(),
                        questions: None,
                    }));
                }
            }
            Some("thinking") => {
                if let Some(text) = part["thinking"].as_str().filter(|text| !text.is_empty()) {
                    rows.push(ChatMessage::Thinking(ThinkingMessage {
                        timestamp: timestamp.to_owned(),
                        content: text.to_owned(),
                    }));
                }
            }
            Some("tool_use") if is_amp_housekeeping_tool_use(part) => {
                if let Some(id) = part["id"].as_str().filter(|id| !id.is_empty()) {
                    hidden.insert(id.to_owned());
                }
            }
            Some("tool_use") => {
                rows.push(ChatMessage::ToolUse(convert_amp_tool_use(timestamp, part)))
            }
            Some("tool_result")
                if !part["tool_use_id"]
                    .as_str()
                    .is_some_and(|id| hidden.remove(id)) =>
            {
                rows.push(tool_result(timestamp, part));
            }
            _ => {}
        }
    }
    rows
}
