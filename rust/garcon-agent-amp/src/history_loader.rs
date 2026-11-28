//! Ports `server-agents/amp/src/agents/amp/history-loader.ts`.

use std::collections::HashSet;

use garcon_agents_common::shared::{
    file_mention_context::strip_resolved_file_mention_context,
    normalize_util::normalize_tool_result_content,
};
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::chat_types::{
    AssistantMessage, ChatMessage, ErrorMessage, ThinkingMessage, ToolResultMessage, UserMessage,
};
use garcon_interface::{
    native_message_source::{
        NativeMessageSourceInput, NativeSourced, attach_native_message_source,
    },
    resources::ExecutorResult,
};
use garcon_js::{
    Clock, InvalidTimeValue,
    date_parse::date_parse,
    is_safe_integer,
    json::{Opaque, as_number},
    to_iso_string, trim,
};
use serde_json::Value;

use crate::tool_use_converter::{convert_amp_tool_use, is_amp_housekeeping_tool_use};

fn timestamp(value: &Value) -> Result<Option<String>, InvalidTimeValue> {
    if let Some(value) = as_number(value).filter(|value| value.is_finite()) {
        return to_iso_string(value as i64).map(Some);
    }
    value
        .as_str()
        .filter(|text| !trim(text).is_empty())
        .and_then(date_parse)
        .map(to_iso_string)
        .transpose()
}

fn message_id(message: &Value) -> Option<i64> {
    as_number(&message["messageId"])
        .filter(|id| is_safe_integer(*id))
        .map(|id| id as i64)
}

fn message_time(message: &Value, fallback: &str) -> ExecutorResult<String> {
    for raw in [
        &message["meta"]["sentAt"],
        &message["usage"]["timestamp"],
        &message["createdAt"],
    ] {
        if let Some(time) = timestamp(raw)? {
            return Ok(time);
        }
    }
    Ok(fallback.to_owned())
}

fn user_text(parts: &[Value]) -> String {
    parts
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .map(trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_result_payload(part: &Value) -> (Opaque, bool) {
    let run = part.get("run");
    let is_error = run
        .and_then(|run| run["status"].as_str())
        .is_some_and(|status| !status.is_empty() && status != "done");
    let content = if is_error {
        run
    } else {
        run.and_then(|run| run.get("result"))
            .or_else(|| run.filter(|run| !run.is_null()))
    };
    (
        normalize_tool_result_content(content.cloned().map(Opaque::from_value).as_ref()),
        is_error,
    )
}

pub async fn load_amp_chat_messages(
    thread: &Value,
    clock: &dyn Clock,
) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
    if !thread.is_object() {
        return Err("Amp thread export must be an object".into());
    }
    let messages = thread["messages"]
        .as_array()
        .ok_or("Amp thread export has invalid messages")?;
    let created = thread.get("created").map(timestamp).transpose()?.flatten();
    if created.is_none() && thread.get("created").is_some() {
        return Err("Amp thread export has an invalid creation time".into());
    }
    let mut steps = EventLoopSteps::new("amp-thread-conversion");
    let mut sorted = Vec::with_capacity(messages.len());
    for message in messages {
        let parts = message["content"]
            .as_array()
            .filter(|_| message.is_object() && message["role"].is_string())
            .ok_or("Amp thread export contains an invalid message")?;
        let id = message_id(message);
        if id.is_none() && message.get("messageId").is_some() {
            return Err("Amp thread export contains an invalid message ID".into());
        }
        for part in parts {
            let kind = part["type"].as_str().filter(|kind| !kind.is_empty());
            if !part.is_object()
                || kind.is_none()
                || (kind == Some("text") && !part["text"].is_string())
            {
                return Err("Amp thread export contains an invalid content part".into());
            }
        }
        sorted.push((id, message, parts));
        steps.next().await;
    }
    let created = match created {
        Some(created) => created,
        None => to_iso_string(clock.now_ms())?,
    };
    sorted.sort_by_key(|(id, _, _)| id.unwrap_or(0));
    let mut hidden = HashSet::new();
    for (_, _, parts) in &sorted {
        for part in *parts {
            if part["type"] == "tool_use"
                && is_amp_housekeeping_tool_use(part)
                && let Some(id) = part["id"].as_str().filter(|id| !id.is_empty())
            {
                hidden.insert(id);
            }
        }
        steps.next().await;
    }
    let mut rows = Vec::new();
    for (id, message, parts) in sorted {
        let timestamp = message_time(message, &created)?;
        let mut converted = Vec::new();
        match message["role"].as_str() {
            Some("user") => {
                for part in parts.iter().filter(|part| part["type"] == "tool_result") {
                    let id = part["toolUseID"].as_str().unwrap_or_default();
                    if !id.is_empty() && hidden.contains(id) {
                        continue;
                    }
                    let (content, error) = tool_result_payload(part);
                    converted.push(ChatMessage::ToolResult(ToolResultMessage::new(
                        timestamp.clone(),
                        id.to_owned(),
                        content,
                        error,
                        None,
                    )));
                }
                let text = user_text(parts);
                if !text.is_empty() {
                    converted.push(ChatMessage::User(UserMessage {
                        timestamp,
                        content: strip_resolved_file_mention_context(&text).to_owned(),
                        images: None,
                        metadata: None,
                        presentation: None,
                    }));
                }
            }
            Some("assistant") => {
                for part in parts {
                    let kind = part["type"].as_str();
                    if kind == Some("thinking")
                        && let Some(text) =
                            part["thinking"].as_str().filter(|text| !text.is_empty())
                    {
                        converted.push(ChatMessage::Thinking(ThinkingMessage {
                            timestamp: timestamp.clone(),
                            content: text.to_owned(),
                        }));
                    } else if kind == Some("text")
                        && let Some(text) =
                            part["text"].as_str().filter(|text| !trim(text).is_empty())
                    {
                        converted.push(ChatMessage::Assistant(AssistantMessage {
                            timestamp: timestamp.clone(),
                            content: text.to_owned(),
                            questions: None,
                        }));
                    } else if kind == Some("tool_use") && !is_amp_housekeeping_tool_use(part) {
                        converted
                            .push(ChatMessage::ToolUse(convert_amp_tool_use(&timestamp, part)));
                    }
                }
            }
            Some("info") => {
                let text = user_text(parts);
                if !text.is_empty() {
                    converted.push(ChatMessage::Error(ErrorMessage {
                        timestamp,
                        content: text,
                    }));
                }
            }
            _ => {}
        }
        let entry = id.map(|id| format!("amp-message:{id}"));
        for (ordinal, message) in converted.into_iter().enumerate() {
            let mut row = NativeSourced::new(message);
            attach_native_message_source(
                &mut row,
                Some(NativeMessageSourceInput {
                    entry_id: entry.as_deref(),
                    within_source_ordinal: Some(ordinal as f64),
                    ..Default::default()
                }),
            );
            rows.push(row);
        }
        steps.next().await;
    }
    Ok(rows)
}
