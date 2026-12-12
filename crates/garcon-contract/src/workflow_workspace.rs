use serde::{Deserialize, Serialize};

use crate::{chat_id::ChatId, chat_types::ChatProcessingPhase, executors::ExecutorId};

pub const MAX_WORKFLOW_CHAT_PAGE: u32 = 100;
pub const MAX_WORKFLOW_CHAT_FILTER_BYTES: usize = 512;
pub const MAX_WORKFLOW_WORKSPACE_RESULT_BYTES: usize = 64 * 1024;
pub const WORKFLOW_LIST_CHATS_ACTION_ID: &str = "workspace:list_chats";
pub const WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID: &str = "wf:checkpoint";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkflowWorkspaceCall {
    ListChats {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<String>,
        limit: u32,
        offset: u32,
    },
    CaptureCheckpoint {
        chat_id: ChatId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkflowWorkspaceResult {
    ListChats {
        items: Vec<WorkflowChatSummary>,
        page: WorkflowPage,
    },
    CaptureCheckpoint {
        chat_id: ChatId,
        checkpoint_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowChatSummary {
    pub chat_id: ChatId,
    pub executor_id: ExecutorId,
    pub title: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing_phase: Option<ChatProcessingPhase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPage {
    pub offset: u32,
    pub limit: u32,
    pub total: u32,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
}

impl WorkflowWorkspaceCall {
    pub fn accepts(&self, result: &WorkflowWorkspaceResult) -> bool {
        match (self, result) {
            (
                Self::ListChats { limit, offset, .. },
                WorkflowWorkspaceResult::ListChats { items, page },
            ) => {
                let Ok(count) = u32::try_from(items.len()) else {
                    return false;
                };
                let end = offset.saturating_add(count);
                let page_end = offset.saturating_add(*limit);
                (1..=MAX_WORKFLOW_CHAT_PAGE).contains(limit)
                    && page.limit == *limit
                    && page.offset == *offset
                    && count <= *limit
                    && count <= page.total.saturating_sub(*offset)
                    && match (page.has_more, page.next_offset) {
                        (true, Some(next)) => {
                            next > *offset && next >= end && next <= page_end && next < page.total
                        }
                        (false, None) => page.total <= page_end,
                        _ => false,
                    }
            }
            (
                Self::CaptureCheckpoint { chat_id },
                WorkflowWorkspaceResult::CaptureCheckpoint {
                    chat_id: actual,
                    checkpoint_id,
                },
            ) => chat_id == actual && !checkpoint_id.is_empty() && checkpoint_id.len() <= 1024,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn list_chat_receipt_round_trips_and_matches_only_its_page() {
        let call: WorkflowWorkspaceCall = serde_json::from_value(json!({
            "kind": "listChats", "filter": "synthetic", "limit": 1, "offset": 0,
        }))
        .unwrap();
        let receipt = json!({
            "kind": "listChats",
            "items": [{
                "chatId": "1700000000000001",
                "executorId": "local",
                "title": "Synthetic",
                "agentId": "claude",
            }],
            "page": {"offset": 0, "limit": 1, "total": 2, "hasMore": true, "nextOffset": 1},
        });
        let result: WorkflowWorkspaceResult = serde_json::from_value(receipt.clone()).unwrap();
        assert!(call.accepts(&result));
        assert_eq!(serde_json::to_value(result).unwrap(), receipt);
        let mut wrong = receipt;
        wrong["page"]["nextOffset"] = json!(2);
        assert!(!call.accepts(&serde_json::from_value(wrong).unwrap()));
    }
}
