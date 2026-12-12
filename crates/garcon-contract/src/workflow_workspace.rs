use serde::{Deserialize, Serialize};

use crate::{
    chat_id::ChatId,
    chat_search::{ChatSearchResponse, parse_chat_search_response},
    chat_types::ChatProcessingPhase,
    executors::ExecutorId,
    garcon_commands::{GARCON_MESSAGE_BODY_MAX_BYTES, MAX_GARCON_MESSAGE_RECIPIENTS},
    garcon_start_agent::GARCON_START_PROMPT_MAX_BYTES,
    garcon_ticket_result::TicketMutationReceipt,
    script::{accepts_script_read, accepts_script_search},
    script_result::{ScriptMessageEffect, ScriptMessageEffectStatus},
    ticket_commands::{TicketMutationPayload, TicketReadPayload},
    workspace_reads::{ReadChatRequest, ReadChatWindow, SearchTranscriptsRequest},
};

mod tickets;
pub use tickets::{
    WORKFLOW_TICKET_HISTORY_ACTION_ID, WORKFLOW_TICKET_LIST_ACTION_ID,
    WORKFLOW_TICKET_READ_ACTION_ID, WORKFLOW_TICKET_WRITE_ACTION_ID, WorkflowTicketReadResult,
};

pub const MAX_WORKFLOW_CHAT_PAGE: u32 = 100;
pub const MAX_WORKFLOW_CHAT_FILTER_BYTES: usize = 512;
pub const MAX_WORKFLOW_WORKSPACE_RESULT_BYTES: usize = 64 * 1024;
pub const WORKFLOW_LIST_CHATS_ACTION_ID: &str = "workspace:list_chats";
pub const WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID: &str = "wf:checkpoint";
pub const WORKFLOW_SEARCH_ACTION_ID: &str = "workspace:search_transcripts";
pub const WORKFLOW_READ_ACTION_ID: &str = "workspace:read_chat";
pub const WORKFLOW_SEND_ACTION_ID: &str = "workspace:send_message";
pub const WORKFLOW_RESUME_ACTION_ID: &str = "workspace:resume_agent";
pub const WORKFLOW_STOP_ACTION_ID: &str = "workspace:stop_agent";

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
    SearchTranscripts {
        request: SearchTranscriptsRequest,
    },
    ReadChat {
        request: ReadChatRequest,
    },
    SendMessage {
        recipients: Vec<ChatId>,
        body: String,
    },
    ResumeAgent {
        chat_id: ChatId,
        prompt: String,
    },
    StopAgent {
        chat_id: ChatId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
    TicketRead {
        payload: TicketReadPayload,
    },
    TicketWrite {
        #[serde(deserialize_with = "tickets::mutation")]
        payload: TicketMutationPayload,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    SearchTranscripts {
        page: Box<ChatSearchResponse>,
    },
    ReadChat {
        window: ReadChatWindow,
    },
    SendMessage {
        recipients: Vec<ScriptMessageEffect>,
    },
    ResumeAgent {
        chat_id: ChatId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        uncertain: bool,
    },
    StopAgent {
        chat_id: ChatId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        outcome: WorkflowStopOutcome,
    },
    TicketRead {
        reply: WorkflowTicketReadResult,
    },
    TicketWrite {
        receipt: TicketMutationReceipt,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowStopOutcome {
    NotCurrent,
    AlreadyIdle,
    InterruptRequested,
    Failed,
}

impl WorkflowWorkspaceResult {
    pub fn ticket_store_id(&self) -> Option<&str> {
        match self {
            Self::TicketRead { reply } => Some(&reply.version().store_id),
            Self::TicketWrite { receipt } => Some(&receipt.store_id),
            _ => None,
        }
    }

    pub fn has_uncertain_effect(&self) -> bool {
        match self {
            Self::SendMessage { recipients } => recipients
                .iter()
                .any(|receipt| receipt.status == ScriptMessageEffectStatus::Unknown),
            Self::ResumeAgent { uncertain, .. } => *uncertain,
            Self::StopAgent { outcome, .. } => *outcome == WorkflowStopOutcome::Failed,
            _ => false,
        }
    }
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
    pub fn action_id(&self) -> &'static str {
        match self {
            Self::ListChats { .. } => WORKFLOW_LIST_CHATS_ACTION_ID,
            Self::CaptureCheckpoint { .. } => WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID,
            Self::SearchTranscripts { .. } => WORKFLOW_SEARCH_ACTION_ID,
            Self::ReadChat { .. } => WORKFLOW_READ_ACTION_ID,
            Self::SendMessage { .. } => WORKFLOW_SEND_ACTION_ID,
            Self::ResumeAgent { .. } => WORKFLOW_RESUME_ACTION_ID,
            Self::StopAgent { .. } => WORKFLOW_STOP_ACTION_ID,
            Self::TicketRead { payload } => tickets::read_action_id(payload),
            Self::TicketWrite { .. } => WORKFLOW_TICKET_WRITE_ACTION_ID,
        }
    }

    pub fn writes(&self) -> bool {
        matches!(
            self,
            Self::SendMessage { .. }
                | Self::ResumeAgent { .. }
                | Self::StopAgent { .. }
                | Self::TicketWrite { .. }
        )
    }

    pub fn is_valid(&self) -> bool {
        match self {
            Self::ListChats { limit, filter, .. } => {
                (1..=MAX_WORKFLOW_CHAT_PAGE).contains(limit)
                    && filter
                        .as_ref()
                        .is_none_or(|filter| filter.len() <= MAX_WORKFLOW_CHAT_FILTER_BYTES)
            }
            Self::CaptureCheckpoint { .. } => true,
            Self::SearchTranscripts { request } => accepts_script_search(request),
            Self::ReadChat { request } => accepts_script_read(request),
            Self::SendMessage { recipients, body } => {
                (1..=MAX_GARCON_MESSAGE_RECIPIENTS).contains(&recipients.len())
                    && (1..=GARCON_MESSAGE_BODY_MAX_BYTES).contains(&body.len())
                    && !body.trim().is_empty()
                    && recipients
                        .iter()
                        .enumerate()
                        .all(|(index, chat)| !recipients[..index].contains(chat))
            }
            Self::ResumeAgent { prompt, .. } => {
                !prompt.trim().is_empty() && prompt.len() <= GARCON_START_PROMPT_MAX_BYTES
            }
            Self::StopAgent { turn_id, .. } => turn_id.as_deref().is_none_or(valid_turn),
            Self::TicketRead { payload } => tickets::valid_read(payload),
            Self::TicketWrite { payload } => tickets::valid_mutation(payload),
        }
    }

    pub fn accepts(&self, result: &WorkflowWorkspaceResult) -> bool {
        if !self.is_valid() {
            return false;
        }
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
                page.limit == *limit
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
            (Self::ReadChat { request }, WorkflowWorkspaceResult::ReadChat { window }) => {
                window.matches_request(request)
            }
            (
                Self::SearchTranscripts { request },
                WorkflowWorkspaceResult::SearchTranscripts { page },
            ) => serde_json::to_value(page).is_ok_and(|value| {
                parse_chat_search_response(&request.index_request(), &value).is_ok()
            }),
            (
                Self::SendMessage { recipients, .. },
                WorkflowWorkspaceResult::SendMessage {
                    recipients: receipts,
                },
            ) => {
                receipts.len() == recipients.len()
                    && receipts.iter().zip(recipients).all(|(receipt, chat)| {
                        &receipt.chat_id == chat
                            && match receipt.status {
                                ScriptMessageEffectStatus::Delivered
                                | ScriptMessageEffectStatus::Queued => receipt.reason.is_none(),
                                ScriptMessageEffectStatus::Unknown => {
                                    receipt.reason.as_deref() == Some("delivery-unknown")
                                }
                                ScriptMessageEffectStatus::Rejected => {
                                    receipt.reason.as_ref().is_some_and(|reason| {
                                        !reason.is_empty()
                                            && reason.len() <= 64
                                            && reason != "delivery-unknown"
                                            && reason.bytes().all(|byte| {
                                                byte.is_ascii_lowercase() || byte == b'-'
                                            })
                                    })
                                }
                            }
                    })
            }
            (
                Self::ResumeAgent { chat_id, .. },
                WorkflowWorkspaceResult::ResumeAgent {
                    chat_id: actual,
                    turn_id,
                    uncertain,
                },
            ) => {
                chat_id == actual
                    && turn_id.as_deref().is_none_or(valid_turn)
                    && (*uncertain || turn_id.is_some())
            }
            (
                Self::StopAgent { chat_id, turn_id },
                WorkflowWorkspaceResult::StopAgent {
                    chat_id: actual,
                    turn_id: stopped,
                    outcome,
                },
            ) => {
                chat_id == actual
                    && stopped.as_deref().is_none_or(valid_turn)
                    && turn_id
                        .as_ref()
                        .is_none_or(|expected| stopped.as_ref() == Some(expected))
                    && (stopped.is_some() || *outcome == WorkflowStopOutcome::AlreadyIdle)
            }
            (Self::TicketRead { payload }, WorkflowWorkspaceResult::TicketRead { reply }) => {
                reply.accepts(payload)
            }
            (Self::TicketWrite { payload }, WorkflowWorkspaceResult::TicketWrite { receipt }) => {
                tickets::accepts_mutation(payload, receipt)
            }
            _ => false,
        }
    }
}

fn valid_turn(turn_id: &str) -> bool {
    !turn_id.is_empty() && turn_id.len() <= 128 && !turn_id.chars().any(char::is_control)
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
