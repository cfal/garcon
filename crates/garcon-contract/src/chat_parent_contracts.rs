use serde::{Deserialize, Serialize};

use crate::chat_id::ChatId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatParentRequest {
    pub chat_id: ChatId,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub parent_chat_id: Option<ChatId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatParentResponse {
    pub success: bool,
    pub chat_id: ChatId,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub parent_chat_id: Option<ChatId>,
    pub changed: bool,
}

impl SetChatParentResponse {
    pub fn is_confirmation(&self) -> bool {
        self.success && self.parent_chat_id.as_ref() != Some(&self.chat_id)
    }
}
