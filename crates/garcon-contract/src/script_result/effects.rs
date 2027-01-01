use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{
    chat_id::ChatId, garcon_command_results::is_command_uuid,
    garcon_ticket_result::TicketMutationReceipt, script::SCRIPT_MAX_CALLS,
    transcript_notice_details::InterAgentMessageResult,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptEffectStatus {
    Accepted,
    Rejected,
    PreambleRejected,
    Partial,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ScriptEffect {
    StartChat {
        call_index: u32,
        status: ScriptEffectStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_id: Option<ChatId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
    StartChildChat {
        call_index: u32,
        status: ScriptEffectStatus,
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_id: Option<ChatId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
    ResumeChat {
        call_index: u32,
        status: ScriptEffectStatus,
        chat_id: ChatId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
    ResumeChildChat {
        call_index: u32,
        status: ScriptEffectStatus,
        chat_id: ChatId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
    StopChat {
        call_index: u32,
        status: ScriptEffectStatus,
        chat_id: ChatId,
    },
    StopChildChat {
        call_index: u32,
        status: ScriptEffectStatus,
        chat_id: ChatId,
    },
    DeleteChildChat {
        call_index: u32,
        status: ScriptEffectStatus,
        chat_id: ChatId,
    },
    SendMessage {
        call_index: u32,
        status: ScriptEffectStatus,
        recipients: Vec<ScriptMessageEffect>,
    },
    Workspace {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<ChatId>,
        call_index: u32,
        status: ScriptEffectStatus,
        operation: crate::script::ScriptFunction,
    },
    TicketWrite {
        call_index: u32,
        status: ScriptEffectStatus,
        #[serde(
            rename = "idempotency_key",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        idempotency_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        receipt: Option<TicketMutationReceipt>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptMessageEffectStatus {
    Delivered,
    Queued,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptMessageEffect<Id = ChatId> {
    pub chat_id: Id,
    pub status: ScriptMessageEffectStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl From<InterAgentMessageResult> for ScriptMessageEffect {
    fn from(result: InterAgentMessageResult) -> Self {
        use crate::transcript_notice_details::InterAgentMessageFailureReason;
        let (chat_id, status, reason) = match result {
            InterAgentMessageResult::Delivered { chat_id } => {
                (chat_id, ScriptMessageEffectStatus::Delivered, None)
            }
            InterAgentMessageResult::Queued { chat_id } => {
                (chat_id, ScriptMessageEffectStatus::Queued, None)
            }
            InterAgentMessageResult::Failed { chat_id, reason } => {
                let status = if reason == InterAgentMessageFailureReason::DeliveryUnknown {
                    ScriptMessageEffectStatus::Unknown
                } else {
                    ScriptMessageEffectStatus::Rejected
                };
                let reason = serde_json::to_value(reason)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned));
                (chat_id, status, reason)
            }
        };
        Self {
            chat_id,
            status,
            reason,
        }
    }
}

impl ScriptEffect {
    pub fn status(&self) -> ScriptEffectStatus {
        match self {
            Self::StartChat { status, .. }
            | Self::StartChildChat { status, .. }
            | Self::ResumeChat { status, .. }
            | Self::ResumeChildChat { status, .. }
            | Self::StopChat { status, .. }
            | Self::StopChildChat { status, .. }
            | Self::DeleteChildChat { status, .. }
            | Self::SendMessage { status, .. }
            | Self::Workspace { status, .. }
            | Self::TicketWrite { status, .. } => *status,
        }
    }

    pub fn index(&self) -> u32 {
        match self {
            Self::StartChat { call_index, .. }
            | Self::StartChildChat { call_index, .. }
            | Self::ResumeChat { call_index, .. }
            | Self::ResumeChildChat { call_index, .. }
            | Self::StopChat { call_index, .. }
            | Self::StopChildChat { call_index, .. }
            | Self::DeleteChildChat { call_index, .. }
            | Self::SendMessage { call_index, .. }
            | Self::Workspace { call_index, .. }
            | Self::TicketWrite { call_index, .. } => *call_index,
        }
    }

    pub(super) fn is_valid(&self) -> bool {
        use crate::script::ScriptFunction as Function;
        use ScriptEffectStatus::*;
        if self.index() as usize >= SCRIPT_MAX_CALLS {
            return false;
        }
        let status = self.status();
        let reference_ok = |value: &Option<String>| {
            value
                .as_ref()
                .is_none_or(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        };
        let turn_ok = |value: &Option<String>| value.as_deref().is_none_or(is_command_uuid);
        match self {
            Self::Workspace { operation, .. } => {
                matches!(status, Accepted | Rejected | Unknown)
                    && matches!(
                        operation,
                        Function::SetPreambleData
                            | Function::DeletePreambleData
                            | Function::CreateTextSnippet
                            | Function::CreateScriptSnippet
                            | Function::UpdateSnippet
                            | Function::CreateSavedWorkflow
                            | Function::UpdateSavedWorkflow
                            | Function::DeleteSavedWorkflow
                            | Function::StartChildWorkflow
                            | Function::AnswerChildWorkflow
                            | Function::RetryChildWorkflow
                            | Function::StopChildWorkflow
                            | Function::AddRow
                            | Function::AddChatRow
                            | Function::ArchiveChildChat
                            | Function::WatchTurns
                            | Function::WatchChildTurns
                            | Function::ReplyParent
                            | Function::RenameChat
                            | Function::ArchiveChat
                            | Function::UnarchiveChat
                            | Function::PinChat
                            | Function::UnpinChat
                            | Function::SetChatTags
                            | Function::CreateSchedule
                            | Function::UpdateSchedule
                            | Function::EnableSchedule
                            | Function::DisableSchedule
                            | Function::DeleteSchedule
                            | Function::ExportChat
                            | Function::ExportHandoff
                            | Function::ForkChat
                            | Function::AnswerPermission
                            | Function::AnswerQuestion
                    )
            }
            Self::StartChat {
                chat_id, turn_id, ..
            } => {
                status != Partial
                    && turn_ok(turn_id)
                    && (status != Accepted || chat_id.is_some() && turn_id.is_some())
                    && (chat_id.is_some() || turn_id.is_none())
            }
            Self::StartChildChat {
                reference,
                chat_id,
                turn_id,
                ..
            } => {
                status != Partial
                    && reference_ok(reference)
                    && turn_ok(turn_id)
                    && (status != Accepted || chat_id.is_some() && turn_id.is_some())
                    && (chat_id.is_some() || turn_id.is_none())
            }
            Self::ResumeChat { turn_id, .. } | Self::ResumeChildChat { turn_id, .. } => {
                status != Partial && turn_ok(turn_id) && (status != Accepted || turn_id.is_some())
            }
            Self::StopChat { .. } | Self::StopChildChat { .. } | Self::DeleteChildChat { .. } => {
                matches!(status, Accepted | Rejected | Unknown)
            }
            Self::SendMessage { recipients, .. } => {
                use ScriptMessageEffectStatus as Recipient;
                let mut seen = HashSet::new();
                if recipients.is_empty()
                    || recipients.len() > crate::garcon_commands::MAX_GARCON_MESSAGE_RECIPIENTS
                    || !recipients.iter().all(|entry| {
                        seen.insert(&entry.chat_id)
                            && match entry.status {
                                Recipient::Delivered | Recipient::Queued => entry.reason.is_none(),
                                Recipient::Rejected | Recipient::Unknown => {
                                    entry.reason.as_deref().is_some_and(super::is_token)
                                }
                            }
                    })
                {
                    return false;
                }
                let any_unknown = recipients
                    .iter()
                    .any(|entry| entry.status == Recipient::Unknown);
                let succeeded = recipients
                    .iter()
                    .filter(|entry| {
                        matches!(entry.status, Recipient::Delivered | Recipient::Queued)
                    })
                    .count();
                status
                    == if any_unknown {
                        Unknown
                    } else if succeeded == recipients.len() {
                        Accepted
                    } else if succeeded == 0 {
                        Rejected
                    } else {
                        Partial
                    }
            }
            Self::TicketWrite {
                idempotency_key,
                receipt,
                ..
            } => {
                matches!(status, Accepted | Rejected | Unknown)
                    && reference_ok(idempotency_key)
                    && (status != Accepted || receipt.is_some())
                    && receipt.as_ref().is_none_or(|receipt| {
                        super::is_token(&receipt.store_id)
                            && super::is_token(&receipt.ticket_id)
                            && receipt.revision > 0
                            && receipt.collection_revision > 0
                    })
            }
        }
    }
}
