//! Ports `server-agents/opencode/src/agents/opencode/prompt-response.ts` (TypeScript reference).

use std::error::Error;

use garcon_interface::producer::AgentFinalResponse;
use serde_json::{Map, Value};

use super::sse_events::{SseEvent, is_compaction_assistant};
use crate::errors::error;

/// The final answer of a turn, when its prompt response carried text.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnFinalResponse {
    pub message_id: String,
    pub response: AgentFinalResponse,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenCodePromptResponse {
    pub message_id: String,
    pub response_parent_id: Option<String>,
    pub message_event: SseEvent,
    pub parts: Vec<Value>,
    pub is_compaction: bool,
    pub final_response: Option<TurnFinalResponse>,
}

pub fn parse_open_code_prompt_response(
    result: &Value,
    session_id: &str,
) -> Result<OpenCodePromptResponse, Box<dyn Error>> {
    let response = result["data"].as_object();
    let info = response.and_then(|response| response.get("info").and_then(Value::as_object));
    let missing = || {
        error(
            "Error",
            "OpenCode prompt response is missing its assistant message",
        )
    };
    let Some(info) =
        info.filter(|info| info.get("role").and_then(Value::as_str) == Some("assistant"))
    else {
        return Err(missing());
    };
    let Some(message_id) = info
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return Err(missing());
    };

    let is_compaction = is_compaction_assistant(info);
    let parts = response
        .and_then(|response| response.get("parts").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let text_parts: Vec<&str> = parts
        .iter()
        .filter_map(|part| {
            let part = part.as_object()?;
            (part.get("type").and_then(Value::as_str) == Some("text")
                && part.get("messageID").and_then(Value::as_str) == Some(message_id))
            .then(|| part.get("text").and_then(Value::as_str))
            .flatten()
        })
        .collect();
    let final_response = (!is_compaction && !text_parts.is_empty()).then(|| TurnFinalResponse {
        message_id: message_id.to_owned(),
        response: AgentFinalResponse::Text {
            text: text_parts.join("\n\n"),
        },
    });
    Ok(OpenCodePromptResponse {
        message_id: message_id.to_owned(),
        response_parent_id: info
            .get("parentID")
            .and_then(Value::as_str)
            .filter(|parent| !parent.is_empty())
            .map(str::to_owned),
        message_event: SseEvent {
            id: None,
            kind: "message.updated".to_owned(),
            properties: Some(Map::from_iter([
                ("sessionID".to_owned(), Value::String(session_id.to_owned())),
                ("info".to_owned(), Value::Object(info.clone())),
            ])),
        },
        parts,
        is_compaction,
        final_response,
    })
}
