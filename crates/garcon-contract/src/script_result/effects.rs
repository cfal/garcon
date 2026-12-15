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
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        chat_id: ChatId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
    StopChat {
        call_index: u32,
        status: ScriptEffectStatus,
        chat_id: ChatId,
    },
    DeleteChat {
        call_index: u32,
        status: ScriptEffectStatus,
        chat_id: ChatId,
    },
    SendMessage {
        call_index: u32,
        status: ScriptEffectStatus,
        recipients: Vec<ScriptMessageEffect>,
    },
    Schedule {
        call_index: u32,
        status: ScriptEffectStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_run_at: Option<String>,
    },
    Workspace {
        call_index: u32,
        status: ScriptEffectStatus,
        operation: crate::script::ScriptFunction,
    },
    TicketWrite {
        call_index: u32,
        status: ScriptEffectStatus,
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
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
            | Self::ResumeChat { status, .. }
            | Self::StopChat { status, .. }
            | Self::DeleteChat { status, .. }
            | Self::SendMessage { status, .. }
            | Self::Schedule { status, .. }
            | Self::Workspace { status, .. }
            | Self::TicketWrite { status, .. } => *status,
        }
    }

    pub fn index(&self) -> u32 {
        match self {
            Self::StartChat { call_index, .. }
            | Self::ResumeChat { call_index, .. }
            | Self::StopChat { call_index, .. }
            | Self::DeleteChat { call_index, .. }
            | Self::SendMessage { call_index, .. }
            | Self::Schedule { call_index, .. }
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
                        Function::AddRow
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
                            | Function::ForkChat
                    )
            }
            Self::StartChat {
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
            Self::ResumeChat {
                reference, turn_id, ..
            } => {
                status != Partial
                    && reference_ok(reference)
                    && turn_ok(turn_id)
                    && (status != Accepted || turn_id.is_some())
            }
            Self::StopChat { .. } | Self::DeleteChat { .. } => {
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
            Self::Schedule {
                schedule_id,
                next_run_at,
                ..
            } => {
                matches!(status, Accepted | Rejected | Unknown)
                    && schedule_id.as_deref().is_none_or(is_command_uuid)
                    && next_run_at.as_ref().is_none_or(|value| {
                        value.len() <= 32 && garcon_js::date_parse::date_parse(value).is_some()
                    })
                    && (status != Accepted || schedule_id.is_some() && next_run_at.is_some())
            }
            Self::TicketWrite {
                reference, receipt, ..
            } => {
                matches!(status, Accepted | Rejected | Unknown)
                    && reference_ok(reference)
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

pub(super) fn historical_effect(value: crate::script::ScriptValue) -> Option<ScriptEffect> {
    let mut raw = serde_json::to_value(value).ok()?;
    let fields = raw.as_object_mut()?;
    let kind = match fields.get("kind")?.as_str()? {
        "start_agent" => "start_chat",
        "resume_agent" => "resume_chat",
        "stop_agent" => match (fields.get("status")?.as_str()?, fields.get("removed")) {
            ("accepted", Some(serde_json::Value::Bool(removed))) => {
                let kind = if *removed { "delete_chat" } else { "stop_chat" };
                fields.remove("removed");
                kind
            }
            ("rejected" | "unknown", None) => "stop_chat",
            _ => return None,
        },
        "start_chat" | "resume_chat" | "stop_chat" | "delete_chat" => return None,
        "workspace" => {
            match fields.get("operation")?.as_str()? {
                "set_tags" => {
                    fields.insert("operation".into(), "set_chat_tags".into());
                }
                "set_chat_tags" => return None,
                _ => {}
            }
            "workspace"
        }
        _ => return serde_json::from_value(raw).ok(),
    };
    fields.insert("kind".into(), kind.into());
    serde_json::from_value(raw).ok()
}
