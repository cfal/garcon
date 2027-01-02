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
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub chat_id: ChatId,
    pub executor_id: String,
    pub title: String,
    pub agent_id: String,
    pub archived: bool,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<crate::chat_search::ChatSearchRole>,
}

impl SearchTranscriptsRequest {
    pub fn index_request(&self) -> ChatSearchRequest {
        ChatSearchRequest {
            role: self.role,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchTranscriptsPage {
    pub search: ChatSearchResponse,
    pub candidate_chat_count: usize,
    pub metadata: Vec<ChatCatalogItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadChatRow {
    #[serde(flatten)]
    pub entry: TranscriptMessage,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub text_truncated: bool,
}

fn read_rows(value: &serde_json::Value) -> Result<Vec<ReadChatRow>, InvalidHistoryPage> {
    let invalid = || InvalidHistoryPage::Field("messages".into());
    let entries = parse_transcript_messages(value)?.ok_or_else(invalid)?;
    entries
        .into_iter()
        .enumerate()
        .map(|(i, mut entry)| {
            let text_truncated = match value[i].get("textTruncated") {
                None => false,
                Some(v) => v.as_bool().ok_or_else(invalid)?,
            };
            if text_truncated
                && let crate::chat_types::ChatMessage::CommandResult(result) = &mut entry.message
            {
                let prefix = value[i]["message"]["content"]
                    .as_str()
                    .ok_or_else(invalid)?;
                if !result.content.starts_with(prefix) {
                    return Err(invalid());
                }
                result.content.truncate(prefix.len());
            }
            Ok(ReadChatRow {
                entry,
                text_truncated,
            })
        })
        .collect()
}

pub const READ_CHAT_MAX_CONTEXT: u32 = 100;
pub const READ_CHAT_PATH: &str = "/api/v1/chats/read-window";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadChatRequest<Id = ChatId> {
    pub chat_id: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_limit: Option<u32>,
    #[serde(default)]
    pub before: u32,
    #[serde(default)]
    pub after: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default)]
    pub included_categories: Vec<TranscriptEntryOptionalCategory>,
    #[serde(skip)]
    pub include_errors: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_view_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "ReadChatWindowInput<Id>",
    bound(deserialize = "Id: Deserialize<'de>")
)]
pub struct ReadChatWindow<Id = ChatId> {
    pub chat_id: Id,
    pub transcript_view_id: String,
    pub messages: Vec<ReadChatRow>,
    pub truncated: bool,
}

impl<Id: PartialEq> ReadChatWindow<Id> {
    pub fn matches_request(&self, request: &ReadChatRequest<Id>) -> bool {
        let mut before = 0;
        let mut after = 0;
        let mut anchor = false;
        let mut previous = 0.0;
        for message in &self.messages {
            if message.text_truncated && request.text_limit.is_none() {
                return false;
            }
            let ordinal = message.entry.ordinal.0;
            if !garcon_js::is_safe_integer(ordinal) || ordinal <= previous {
                return false;
            }
            previous = ordinal;
            if let Some(target) = request.ordinal {
                match (ordinal as u64).cmp(&target) {
                    std::cmp::Ordering::Less => before += 1,
                    std::cmp::Ordering::Equal => anchor = true,
                    std::cmp::Ordering::Greater => after += 1,
                }
            }
        }
        self.chat_id == request.chat_id
            && !self.transcript_view_id.is_empty()
            && self.transcript_view_id.len() <= 512
            && request
                .transcript_view_id
                .as_ref()
                .is_none_or(|view| view == &self.transcript_view_id)
            && if request.ordinal.is_some() {
                anchor && before <= request.before && after <= request.after
            } else {
                self.messages.len() <= request.limit.unwrap_or(20) as usize
            }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadChatWindowInput<Id> {
    chat_id: Id,
    transcript_view_id: String,
    messages: garcon_js::json::Opaque,
    truncated: bool,
}

impl<Id> TryFrom<ReadChatWindowInput<Id>> for ReadChatWindow<Id> {
    type Error = InvalidHistoryPage;

    fn try_from(input: ReadChatWindowInput<Id>) -> Result<Self, Self::Error> {
        let invalid = || InvalidHistoryPage::Field("window".into());
        if input.transcript_view_id.is_empty()
            || input.transcript_view_id.len() > 512
            || input
                .messages
                .as_array()
                .is_none_or(|items| items.len() > (2 * READ_CHAT_MAX_CONTEXT + 1) as usize)
        {
            return Err(invalid());
        }
        let messages = read_rows(input.messages.as_value())?;
        Ok(Self {
            chat_id: input.chat_id,
            transcript_view_id: input.transcript_view_id,
            messages,
            truncated: input.truncated,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadChatWindowHeader {
    chat_id: ChatId,
    transcript_view_id: String,
    truncated: bool,
}

pub fn parse_read_chat_window(
    request: &ReadChatRequest,
    value: &serde_json::Value,
) -> Result<ReadChatWindow, InvalidHistoryPage> {
    let invalid = || InvalidHistoryPage::Field("window".into());
    let ReadChatWindowHeader {
        chat_id,
        transcript_view_id,
        truncated,
    } = crate::strict_json::decode(value).map_err(|_| invalid())?;
    if transcript_view_id.is_empty() {
        return Err(invalid());
    }
    let messages = read_rows(&value["messages"])?;
    let max = request.ordinal.map_or_else(
        || request.limit.unwrap_or(20) as usize,
        |_| request.before as usize + request.after as usize + 1,
    );
    if chat_id != request.chat_id
        || request
            .transcript_view_id
            .as_deref()
            .is_some_and(|expected| expected != transcript_view_id.as_str())
        || messages.len() > max
        || request.ordinal.is_some_and(|target| {
            !messages
                .iter()
                .any(|row| row.entry.ordinal.0 == target as f64)
        })
    {
        return Err(invalid());
    }
    Ok(ReadChatWindow {
        chat_id,
        transcript_view_id,
        messages,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn cli_window_checks_chat_and_view_but_accepts_extensions_and_long_view_ids() {
        let view = "v".repeat(513);
        let request: ReadChatRequest = from_value(json!({
            "chatId":"1700000000000000", "transcriptViewId":view
        }))
        .unwrap();
        let reply = json!({
            "chatId":request.chat_id, "transcriptViewId":view,
            "truncated":true, "messages":[], "extra":42
        });
        let window = parse_read_chat_window(&request, &reply).unwrap();
        assert!(window.truncated);
        assert_eq!(window.transcript_view_id, view);
        for (key, bad) in [
            ("chatId", json!("1700000000000001")),
            ("transcriptViewId", json!("stale")),
            ("truncated", json!(1)),
            ("messages", json!(null)),
        ] {
            let mut invalid = reply.clone();
            invalid[key] = bad;
            assert!(parse_read_chat_window(&request, &invalid).is_err(), "{key}");
        }
    }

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
                "agentId":"shell",
                "archived":true
            }],
            "page":{"offset":5,"limit":5,"total":6,"hasMore":false}
        });
        let page: ListChatsPage = from_value(input.clone()).unwrap();
        assert_eq!(to_value(page).unwrap(), input);
        for missing in ["archived", "agentId"] {
            let mut incomplete = input.clone();
            incomplete["items"][0]
                .as_object_mut()
                .unwrap()
                .remove(missing);
            assert!(
                from_value::<ListChatsPage>(incomplete).is_err(),
                "{missing}"
            );
        }
    }
}
