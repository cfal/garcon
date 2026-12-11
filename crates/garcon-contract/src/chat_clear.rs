use serde::Serialize;
use serde_json::Value;

use crate::chat_id::ChatId;
use crate::command_request_validation::{
    CommandRequestValidationError, request_record, required_chat_id, required_string,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearChatRequest {
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub last_ordinal: u64,
    pub target: ClearChatTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ClearChatTarget {
    All,
    BeforeMessage { ordinal: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearChatResponse {
    pub success: bool,
    pub chat_id: ChatId,
    pub transcript_view_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidClearChatResponse {
    #[error(transparent)]
    InvalidField(#[from] CommandRequestValidationError),
    #[error("Invalid clear chat response")]
    Unsuccessful,
}

impl InvalidClearChatResponse {
    pub fn name(&self) -> &'static str {
        match self {
            Self::InvalidField(_) => "CommandRequestValidationError",
            Self::Unsuccessful => "TypeError",
        }
    }
}

pub fn parse_clear_chat_response(
    value: &Value,
) -> Result<ClearChatResponse, InvalidClearChatResponse> {
    let body = request_record(value)?;
    if value["success"] != true {
        return Err(InvalidClearChatResponse::Unsuccessful);
    }
    Ok(ClearChatResponse {
        success: true,
        chat_id: required_chat_id(body, "chatId")?,
        transcript_view_id: required_string(body, "transcriptViewId")?.to_owned(),
    })
}
