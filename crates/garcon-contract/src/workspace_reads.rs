use serde::{Deserialize, Serialize};

use crate::{
    chat_id::ChatId,
    chat_list::ChatListEntry,
    chat_parentage::ChatLineage,
    chat_search::{ChatSearchRequest, ChatSearchResponse, ChatSearchResultMode, ChatSearchSort},
    chat_types::ChatProcessingPhase,
    chat_view::{InvalidHistoryPage, TranscriptMessage, parse_transcript_messages},
    executors::effective_executor_id,
    transcript_entry_categories::TranscriptEntryOptionalCategory,
};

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

pub const CHAT_CATALOG_PATH: &str = "/api/v1/chats/catalog";
pub const CHAT_SEARCH_PAGE_PATH: &str = "/api/v1/chats/search-page";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCatalogItem {
    pub chat_id: ChatId,
    pub executor_id: String,
    pub parent_chat_id: Option<ChatId>,
    pub lineage: Option<ChatLineage>,
    pub title: String,
    pub project_path: String,
    pub agent_id: String,
    pub model: Option<String>,
    pub provider_id: Option<String>,
    pub endpoint_id: Option<String>,
    pub tags: Vec<String>,
    pub created_at: Option<String>,
    pub last_activity_at: Option<String>,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub is_processing: bool,
    pub is_unread: bool,
}

impl From<ChatListEntry> for ChatCatalogItem {
    fn from(chat: ChatListEntry) -> Self {
        Self {
            executor_id: effective_executor_id(chat.executor_id.as_deref()),
            chat_id: chat.id,
            parent_chat_id: chat.parent_chat_id,
            lineage: chat.lineage,
            title: chat.title,
            project_path: chat.project_path,
            agent_id: chat.agent_id,
            model: chat.model,
            provider_id: chat.api_provider_id.as_deref().map(str::to_owned),
            endpoint_id: chat.model_endpoint_id.as_deref().map(str::to_owned),
            tags: chat.tags,
            created_at: chat.activity.created_at,
            last_activity_at: chat.activity.last_activity_at,
            is_pinned: chat.is_pinned,
            is_archived: chat.is_archived,
            is_processing: chat.is_processing,
            is_unread: chat.is_unread,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatCatalogPage {
    pub page: ChatPage,
    pub chats: Vec<ChatCatalogItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchTranscriptsRequest {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    pub sort: ChatSearchSort,
    pub offset: u64,
    pub limit: u32,
    pub snippet_limit: u32,
}

impl SearchTranscriptsRequest {
    pub fn index_request(&self) -> ChatSearchRequest {
        ChatSearchRequest {
            query: self.query.clone(),
            text_tokens: None,
            chat_ids: None,
            sort: Some(self.sort),
            mode: Some(ChatSearchResultMode::Page),
            offset: Some(garcon_js::Number(self.offset as f64)),
            limit: Some(garcon_js::Number(f64::from(self.limit))),
            snippet_limit: Some(garcon_js::Number(f64::from(self.snippet_limit))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchTranscriptsPage {
    pub search: ChatSearchResponse,
    pub candidate_chat_count: usize,
    pub metadata: Vec<ChatCatalogItem>,
}

pub const READ_CHAT_MAX_CONTEXT: u32 = 100;
pub const READ_CHAT_PATH: &str = "/api/v1/chats/read-window";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadChatRequest {
    pub chat_id: ChatId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u64>,
    #[serde(default)]
    pub before: u32,
    #[serde(default)]
    pub after: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default)]
    pub included_categories: Vec<TranscriptEntryOptionalCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_view_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadChatWindow {
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub messages: Vec<TranscriptMessage>,
    pub truncated: bool,
}

pub fn parse_read_chat_window(
    request: &ReadChatRequest,
    value: &serde_json::Value,
) -> Result<ReadChatWindow, InvalidHistoryPage> {
    let invalid = || InvalidHistoryPage::Field("window".into());
    let chat_id = serde_json::from_value(value["chatId"].clone()).map_err(|_| invalid())?;
    let view = value["transcriptViewId"]
        .as_str()
        .filter(|view| !view.is_empty())
        .ok_or_else(invalid)?;
    let truncated = value["truncated"].as_bool().ok_or_else(invalid)?;
    let messages = parse_transcript_messages(&value["messages"])?.ok_or_else(invalid)?;
    let max = request.ordinal.map_or_else(
        || request.limit.unwrap_or(20) as usize,
        |_| request.before as usize + request.after as usize + 1,
    );
    if chat_id != request.chat_id
        || request
            .transcript_view_id
            .as_deref()
            .is_some_and(|expected| expected != view)
        || messages.len() > max
        || request.ordinal.is_some_and(|target| {
            !messages
                .iter()
                .any(|entry| entry.ordinal.0 == target as f64)
        })
    {
        return Err(invalid());
    }
    Ok(ReadChatWindow {
        chat_id,
        transcript_view_id: view.into(),
        messages,
        truncated,
    })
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
