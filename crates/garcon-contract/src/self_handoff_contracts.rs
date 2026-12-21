use serde::{Deserialize, Serialize};

use crate::chat_command_contracts::ForkRunCommandRequest;
use crate::chat_id::ChatId;
use crate::ws_requests::AgentCommandImage;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "ForkRunCommandRequest")]
pub struct SelfHandoffRunCommandRequest {
    pub client_request_id: String,
    pub client_message_id: String,
    pub source_chat_id: ChatId,
    pub chat_id: ChatId,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<AgentCommandImage>>,
}

impl TryFrom<ForkRunCommandRequest> for SelfHandoffRunCommandRequest {
    type Error = &'static str;

    fn try_from(fork: ForkRunCommandRequest) -> Result<Self, Self::Error> {
        if fork.expected_source.is_some() {
            return Err("expectedSource is not supported for continuation");
        }
        Ok(Self {
            client_request_id: fork.client_request_id,
            client_message_id: fork.client_message_id,
            source_chat_id: fork.source_chat_id,
            chat_id: fork.chat_id,
            command: fork.command,
            images: fork.images,
        })
    }
}
