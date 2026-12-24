use garcon_js::trim;
use serde::{Deserialize, Serialize};

use crate::tags::deserialize_canonical_tags;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetChatTagsRequest {
    pub chat_id: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatTagsResponse {
    pub success: bool,
    pub chat_id: String,
    #[serde(deserialize_with = "deserialize_canonical_tags")]
    pub tags: Vec<String>,
    pub changed: bool,
}

impl SetChatTagsResponse {
    pub fn is_confirmation(&self) -> bool {
        self.success && !self.chat_id.is_empty() && trim(&self.chat_id) == self.chat_id
    }
}
