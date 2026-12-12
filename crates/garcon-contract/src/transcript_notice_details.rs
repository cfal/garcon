use std::collections::HashSet;

use serde::{Serialize, Serializer, ser::SerializeStruct};
use serde_json::Value;

use crate::agent_start_progress::{
    AgentStartProgressNoticeDetail, parse_agent_start_progress_notice,
};
use crate::chat_id::{ChatId, parse_chat_id};
use crate::garcon_command_results::{AgentCommandOutcomeNoticeDetail, parse_agent_command_outcome};
use crate::garcon_ticket_result::{TicketCommandOutcome, parse_ticket_command_outcome};
use crate::preambles::{PREAMBLE_MAX_COUNT, is_preamble_id, normalize_preamble_title};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppliedPreambleReference {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatIdDiscoveryFailureReason {
    Disabled,
    DeliveryFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterAgentMessageFailureReason {
    Disabled,
    SelfSend,
    TargetNotFound,
    TargetUnavailable,
    QueueFull,
    ProviderRejected,
    DeliveryUnknown,
    NotAttempted,
    ServerShuttingDown,
    DeliveryFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterAgentMessageResult {
    Delivered {
        chat_id: ChatId,
    },
    Queued {
        chat_id: ChatId,
    },
    Failed {
        chat_id: ChatId,
        reason: InterAgentMessageFailureReason,
    },
}

impl Serialize for InterAgentMessageResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (chat_id, status, reason) = match self {
            Self::Delivered { chat_id } => (chat_id, "delivered", None),
            Self::Queued { chat_id } => (chat_id, "queued", None),
            Self::Failed { chat_id, reason } => (chat_id, "failed", Some(reason)),
        };
        let mut result = serializer.serialize_struct(
            "InterAgentMessageResult",
            if reason.is_some() { 3 } else { 2 },
        )?;
        result.serialize_field("chatId", chat_id)?;
        result.serialize_field("status", status)?;
        if let Some(reason) = reason {
            result.serialize_field("reason", reason)?;
        }
        result.end()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptNoticeStatus {
    Ok,
    Error,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum TranscriptNoticeDetail {
    PreambleApplication {
        preambles: Vec<AppliedPreambleReference>,
    },
    PreambleSelectionChanged {
        preambles: Vec<AppliedPreambleReference>,
    },
    CarryoverMigrationQuarantine {
        artifact_id: String,
        error_code: String,
    },
    HistoryNotImported,
    HandoffSummary,
    PublicationGap,
    ScriptOutcome {
        request_view_id: String,
        request_ordinal: u64,
        status: ScriptNoticeStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        effect_count: u32,
    },
    ChatIdDisclosure,
    ChatIdDiscoveryFailure {
        reason: ChatIdDiscoveryFailureReason,
    },
    InterAgentMessageOutcome {
        results: Vec<InterAgentMessageResult>,
    },
    InterAgentMessageReceived {
        from_chat_id: Option<ChatId>,
    },
    #[serde(untagged)]
    AgentStartProgress(AgentStartProgressNoticeDetail),
    #[serde(untagged)]
    AgentCommandOutcome(AgentCommandOutcomeNoticeDetail),
    #[serde(untagged)]
    TicketCommandOutcome(TicketCommandOutcome),
}

fn has_type(value: &Value, kind: &str) -> bool {
    value.is_object() && value["type"] == kind
}

pub fn is_carryover_migration_quarantine_notice_detail(value: &Value) -> bool {
    has_type(value, "carryover-migration-quarantine")
        && value["artifactId"].as_str().is_some_and(|s| !s.is_empty())
        && value["errorCode"].as_str().is_some_and(|s| !s.is_empty())
}

fn preamble_references(value: &Value, min_count: usize) -> Option<Vec<AppliedPreambleReference>> {
    let entries = value["preambles"]
        .as_array()
        .filter(|entries| (min_count..=PREAMBLE_MAX_COUNT).contains(&entries.len()))?;
    let mut seen = HashSet::with_capacity(entries.len());
    entries
        .iter()
        .map(|entry| {
            let raw = entry.as_object()?;
            let id = entry["id"].as_str()?;
            if !is_preamble_id(&entry["id"]) || !seen.insert(id) {
                return None;
            }
            let title = normalize_preamble_title(&entry["title"])?;
            if entry["title"] != title
                || raw
                    .keys()
                    .any(|key| !matches!(key.as_str(), "id" | "title"))
            {
                return None;
            }
            Some(AppliedPreambleReference {
                id: id.to_owned(),
                title,
            })
        })
        .collect()
}

fn parse_preamble_references(
    value: &Value,
    kind: &str,
    min_count: usize,
) -> Option<Vec<AppliedPreambleReference>> {
    let raw = value.as_object()?;
    if value["type"] != kind
        || raw
            .keys()
            .any(|key| !matches!(key.as_str(), "type" | "preambles"))
    {
        return None;
    }
    preamble_references(value, min_count)
}

pub fn is_preamble_application_notice_detail(value: &Value) -> bool {
    parse_preamble_references(value, "preamble-application", 1).is_some()
}

pub fn is_preamble_selection_changed_notice_detail(value: &Value) -> bool {
    parse_preamble_references(value, "preamble-selection-changed", 0).is_some()
}

pub fn is_history_not_imported_notice_detail(value: &Value) -> bool {
    has_type(value, "history-not-imported")
}

pub fn is_handoff_summary_notice_detail(value: &Value) -> bool {
    has_type(value, "handoff-summary")
}

pub fn is_publication_gap_notice_detail(value: &Value) -> bool {
    has_type(value, "publication-gap")
}

pub fn is_chat_id_disclosure_notice_detail(value: &Value) -> bool {
    has_type(value, "chat-id-disclosure")
}

fn discovery_failure_reason(value: &Value) -> Option<ChatIdDiscoveryFailureReason> {
    if !has_type(value, "chat-id-discovery-failure") {
        return None;
    }
    match value["reason"].as_str()? {
        "disabled" => Some(ChatIdDiscoveryFailureReason::Disabled),
        "delivery-failed" => Some(ChatIdDiscoveryFailureReason::DeliveryFailed),
        _ => None,
    }
}

pub fn is_chat_id_discovery_failure_notice_detail(value: &Value) -> bool {
    discovery_failure_reason(value).is_some()
}

fn inter_agent_failure_reason(value: &Value) -> Option<InterAgentMessageFailureReason> {
    use InterAgentMessageFailureReason::*;
    match value.as_str()? {
        "disabled" => Some(Disabled),
        "self-send" => Some(SelfSend),
        "target-not-found" => Some(TargetNotFound),
        "target-unavailable" => Some(TargetUnavailable),
        "queue-full" => Some(QueueFull),
        "provider-rejected" => Some(ProviderRejected),
        "delivery-unknown" => Some(DeliveryUnknown),
        "not-attempted" => Some(NotAttempted),
        "server-shutting-down" => Some(ServerShuttingDown),
        "delivery-failed" => Some(DeliveryFailed),
        _ => None,
    }
}

fn parse_inter_agent_results(value: &Value) -> Option<Vec<InterAgentMessageResult>> {
    if !has_type(value, "inter-agent-message-outcome") {
        return None;
    }
    let entries = value["results"]
        .as_array()
        .filter(|entries| (1..=16).contains(&entries.len()))?;
    let mut seen = HashSet::with_capacity(entries.len());
    entries
        .iter()
        .map(|candidate| {
            let candidate = candidate.as_object()?;
            let raw_chat_id = candidate.get("chatId")?;
            if !seen.insert(raw_chat_id.as_str()?) {
                return None;
            }
            let chat_id = parse_chat_id(raw_chat_id).ok()?;
            match candidate.get("status")?.as_str()? {
                "delivered" => Some(InterAgentMessageResult::Delivered { chat_id }),
                "queued" => Some(InterAgentMessageResult::Queued { chat_id }),
                "failed" => Some(InterAgentMessageResult::Failed {
                    chat_id,
                    reason: inter_agent_failure_reason(candidate.get("reason")?)?,
                }),
                _ => None,
            }
        })
        .collect()
}

pub fn is_inter_agent_message_outcome_notice_detail(value: &Value) -> bool {
    parse_inter_agent_results(value).is_some()
}

fn parse_inter_agent_message_sender(value: &Value) -> Option<Option<ChatId>> {
    if !has_type(value, "inter-agent-message-received") {
        return None;
    }
    let chat_id = value.get("fromChatId")?;
    if chat_id.is_null() {
        return Some(None);
    }
    parse_chat_id(chat_id).ok().map(Some)
}

pub fn is_inter_agent_message_received_notice_detail(value: &Value) -> bool {
    parse_inter_agent_message_sender(value).is_some()
}

fn parse_script_outcome(value: &Value) -> Option<TranscriptNoticeDetail> {
    let raw = value.as_object()?;
    let request = crate::garcon_command_results::parse_command_correlation(value)?;
    let integer = |v: &Value| {
        let number = garcon_js::json::as_number(v)?;
        (number.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&number))
            .then_some(number as u32)
    };
    let effect_count = integer(&value["effectCount"])?;
    let status = match value["status"].as_str()? {
        "ok" => ScriptNoticeStatus::Ok,
        "error" => ScriptNoticeStatus::Error,
        "unknown" => ScriptNoticeStatus::Unknown,
        _ => return None,
    };
    let code = match raw.get("code") {
        None => None,
        Some(v) => Some(v.as_str()?.to_owned()),
    };
    let line = match raw.get("line") {
        None => None,
        Some(v) => Some(integer(v)?),
    };
    if line == Some(0)
        || code.as_ref().is_some_and(|s| {
            s.is_empty() || s.len() > 128 || !s.bytes().all(|b| b.is_ascii_graphic())
        })
        || raw.len() != 5 + usize::from(code.is_some()) + usize::from(line.is_some())
    {
        return None;
    }
    Some(TranscriptNoticeDetail::ScriptOutcome {
        request_view_id: request.request_view_id,
        request_ordinal: request.request_ordinal,
        status,
        code,
        line,
        effect_count,
    })
}

pub fn parse_transcript_notice_detail(value: &Value) -> Option<TranscriptNoticeDetail> {
    use TranscriptNoticeDetail::*;
    if has_type(value, "script-outcome") {
        return parse_script_outcome(value);
    }
    if is_publication_gap_notice_detail(value) {
        return Some(PublicationGap);
    }
    if let Some(progress) = parse_agent_start_progress_notice(value) {
        return Some(AgentStartProgress(progress));
    }
    if let Some(outcome) = parse_agent_command_outcome(value) {
        return Some(AgentCommandOutcome(outcome));
    }
    if let Some(outcome) = parse_ticket_command_outcome(value) {
        return Some(TicketCommandOutcome(outcome));
    }
    if let Some(preambles) = parse_preamble_references(value, "preamble-application", 1) {
        return Some(PreambleApplication { preambles });
    }
    if let Some(preambles) = parse_preamble_references(value, "preamble-selection-changed", 0) {
        return Some(PreambleSelectionChanged { preambles });
    }
    if is_carryover_migration_quarantine_notice_detail(value) {
        return Some(CarryoverMigrationQuarantine {
            artifact_id: value["artifactId"].as_str()?.to_owned(),
            error_code: value["errorCode"].as_str()?.to_owned(),
        });
    }
    if is_history_not_imported_notice_detail(value) {
        return Some(HistoryNotImported);
    }
    if is_handoff_summary_notice_detail(value) {
        return Some(HandoffSummary);
    }
    if is_chat_id_disclosure_notice_detail(value) {
        return Some(ChatIdDisclosure);
    }
    if let Some(reason) = discovery_failure_reason(value) {
        return Some(ChatIdDiscoveryFailure { reason });
    }
    if let Some(results) = parse_inter_agent_results(value) {
        return Some(InterAgentMessageOutcome { results });
    }
    if let Some(from_chat_id) = parse_inter_agent_message_sender(value) {
        return Some(InterAgentMessageReceived { from_chat_id });
    }
    None
}
