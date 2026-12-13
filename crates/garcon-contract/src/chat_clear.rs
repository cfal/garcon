use serde::Serialize;

use crate::chat_id::ChatId;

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
