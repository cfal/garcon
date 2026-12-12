use serde::{Deserialize, Serialize};

use crate::{chat_id::ChatId, chat_types::ChatProcessingPhase};

pub const LIST_CHATS_MAX_LIMIT: u32 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListChatsRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    pub limit: u32,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPage {
    pub offset: u64,
    pub limit: u32,
    pub total: u64,
    pub has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceChatSummary {
    pub chat_id: ChatId,
    pub executor_id: String,
    pub title: String,
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processing_phase: Option<ChatProcessingPhase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListChatsPage {
    pub items: Vec<WorkspaceChatSummary>,
    pub page: ChatPage,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn list_chats_arguments_do_not_accept_a_scope_override() {
        let input = json!({"filter":"title:workflow","limit":5,"offset":0});
        let request: ListChatsRequest = from_value(input.clone()).unwrap();
        assert_eq!(to_value(request).unwrap(), input);
        assert!(
            from_value::<ListChatsRequest>(json!({
                "filter":"title:workflow","limit":5,"offset":0,"executorId":"local"
            }))
            .is_err()
        );
    }

    #[test]
    fn list_chats_pages_carry_only_the_summary_and_paging() {
        let input = json!({
            "items":[{
                "chatId":"1700000000000000",
                "executorId":"local",
                "title":"Synthetic chat",
                "agentId":"shell"
            }],
            "page":{"offset":5,"limit":5,"total":6,"hasMore":false}
        });
        let page: ListChatsPage = from_value(input.clone()).unwrap();
        assert_eq!(to_value(page).unwrap(), input);
    }
}
