use garcon_contract::{chat_types::ChatMessage, preambles::PendingPreambleBoundary};
use garcon_js::{is_safe_integer, json::as_number};
use rusqlite::{Connection, params};
use serde_json::Value;

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRowData, RunOrigin, RunOutcome},
    sqlite_operations::{LedgerResult, as_error},
};

use super::ViewSeq;

const PROVIDER_ACTIVITY_NOTICES: [&str; 10] = [
    "chat-id-request",
    "chat-id-disclosure",
    "inter-agent-send-request",
    "agent-start-request",
    "agent-resume-request",
    "agent-stop-request",
    "agent-schedule-request",
    "ticket-command-request",
    "garcon-command-rejection-input",
    "inter-agent-message-received",
];

const NATIVE_RESULT_OUTCOME_NOTICES: [&str; 4] = [
    "agent-start-outcome",
    "agent-resume-outcome",
    "agent-schedule-outcome",
    "ticket-command-outcome",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TicketOutcomeKey<'a> {
    pub request_view_id: &'a str,
    pub request_ordinal: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PreambleBoundaryKey<'a> {
    pub kind: &'static str,
    pub ownership_epoch: &'a str,
    pub selection_revision: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivityMarker {
    Reset,
    Ended(RunOutcome),
}

impl ActivityMarker {
    fn outcome(self) -> Option<&'static str> {
        match self {
            Self::Reset => None,
            Self::Ended(outcome) => Some(run_outcome_name(outcome)),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RowFacts<'a> {
    pub submission: Option<&'a str>,
    pub session: bool,
    pub ticket_outcome: Option<TicketOutcomeKey<'a>>,
    pub preamble_boundary: Option<PreambleBoundaryKey<'a>>,
    pub activity_marker: Option<ActivityMarker>,
    pub provider_activity: bool,
}

impl<'a> RowFacts<'a> {
    pub(crate) fn of(data: &'a LedgerRowData, client_message_id: Option<&'a str>) -> Self {
        Self {
            submission: client_message_id,
            session: matches!(data, LedgerRowData::Session { .. }),
            ticket_outcome: ticket_outcome(data),
            preamble_boundary: match data {
                LedgerRowData::UserInput { detail } => {
                    detail.preamble_boundary.as_ref().map(preamble_boundary_key)
                }
                _ => None,
            },
            activity_marker: activity_marker(data),
            provider_activity: is_provider_activity(data, client_message_id),
        }
    }

    pub(crate) fn record(&self, db: &Connection, seq: ViewSeq, ordinal: u64) -> LedgerResult<()> {
        let view_seq = seq.value();
        let ordinal = ordinal as i64;
        if let Some(client_message_id) = self.submission {
            db.prepare_cached(
                "INSERT INTO transcript_submissions(view_seq, client_message_id, ordinal)
                 VALUES (?, ?, ?)",
            )
            .and_then(|mut statement| {
                statement.execute(params![view_seq, client_message_id, ordinal])
            })
            .map_err(as_error)?;
        }
        if self.session {
            db.prepare_cached("INSERT INTO transcript_sessions(view_seq, ordinal) VALUES (?, ?)")
                .and_then(|mut statement| statement.execute(params![view_seq, ordinal]))
                .map_err(as_error)?;
        }
        if let Some(key) = self.ticket_outcome {
            db.prepare_cached(
                "INSERT INTO transcript_ticket_outcomes(
                   view_seq, request_view_id, request_ordinal, ordinal
                 ) VALUES (?, ?, ?, ?)",
            )
            .and_then(|mut statement| {
                statement.execute(params![
                    view_seq,
                    key.request_view_id,
                    key.request_ordinal,
                    ordinal
                ])
            })
            .map_err(as_error)?;
        }
        if let Some(key) = self.preamble_boundary {
            db.prepare_cached(
                "INSERT INTO transcript_preamble_boundaries(
                   view_seq, boundary_kind, ownership_epoch, ordinal, selection_revision
                 ) VALUES (?, ?, ?, ?, ?)",
            )
            .and_then(|mut statement| {
                statement.execute(params![
                    view_seq,
                    key.kind,
                    key.ownership_epoch,
                    ordinal,
                    key.selection_revision
                        .and_then(|revision| i64::try_from(revision).ok())
                ])
            })
            .map_err(as_error)?;
        }
        if let Some(marker) = self.activity_marker {
            db.prepare_cached(
                "INSERT INTO transcript_activity_markers(view_seq, ordinal, outcome)
                 VALUES (?, ?, ?)",
            )
            .and_then(|mut statement| {
                statement.execute(params![view_seq, ordinal, marker.outcome()])
            })
            .map_err(as_error)?;
        }
        Ok(())
    }
}

pub(crate) fn record_provider_activity(
    db: &Connection,
    seq: ViewSeq,
    ordinal: u64,
    at: &str,
) -> LedgerResult<()> {
    db.prepare_cached(
        "UPDATE transcript_views
         SET last_provider_activity_ordinal = ?1, last_provider_activity_at = ?2
         WHERE view_seq = ?3
           AND (last_provider_activity_ordinal IS NULL OR last_provider_activity_ordinal < ?1)",
    )
    .and_then(|mut statement| statement.execute(params![ordinal as i64, at, seq.value()]))
    .map_err(as_error)?;
    Ok(())
}

pub(crate) fn preamble_boundary_key(boundary: &PendingPreambleBoundary) -> PreambleBoundaryKey<'_> {
    let (kind, ownership_epoch, selection_revision) = match boundary {
        PendingPreambleBoundary::NewChat { ownership_epoch } => ("new-chat", ownership_epoch, None),
        PendingPreambleBoundary::Fork { ownership_epoch } => ("fork", ownership_epoch, None),
        PendingPreambleBoundary::Continuation { ownership_epoch } => {
            ("continuation", ownership_epoch, None)
        }
        PendingPreambleBoundary::AgentSwitch { ownership_epoch } => {
            ("agent-switch", ownership_epoch, None)
        }
        PendingPreambleBoundary::SelectionChange {
            ownership_epoch,
            selection_revision,
        } => (
            "selection-change",
            ownership_epoch,
            Some(*selection_revision),
        ),
    };
    PreambleBoundaryKey {
        kind,
        ownership_epoch,
        selection_revision,
    }
}

pub(crate) fn run_outcome_name(outcome: RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::Finished => "finished",
        RunOutcome::Failed => "failed",
        RunOutcome::Interrupted => "interrupted",
    }
}

fn other_notice_detail(data: &LedgerRowData) -> Option<&Value> {
    match data {
        LedgerRowData::Notice {
            detail: LedgerNoticeDetail::Other(detail),
            ..
        } => Some(detail.as_value()),
        _ => None,
    }
}

fn notice_type(detail: &Value) -> Option<&str> {
    detail.get("type").and_then(Value::as_str)
}

fn ticket_outcome(data: &LedgerRowData) -> Option<TicketOutcomeKey<'_>> {
    let detail = other_notice_detail(data)?;
    if notice_type(detail) != Some("ticket-command-outcome") {
        return None;
    }
    let request_view_id = detail.get("requestViewId")?.as_str()?;
    let request_ordinal = detail
        .get("requestOrdinal")
        .and_then(as_number)
        .filter(|&ordinal| is_safe_integer(ordinal))?;
    Some(TicketOutcomeKey {
        request_view_id,
        request_ordinal: request_ordinal as i64,
    })
}

fn activity_marker(data: &LedgerRowData) -> Option<ActivityMarker> {
    match data {
        LedgerRowData::UserInput { .. }
        | LedgerRowData::ProviderRow {
            message: ChatMessage::User(_),
        } => Some(ActivityMarker::Reset),
        LedgerRowData::RunEnded { outcome, .. } => Some(ActivityMarker::Ended(*outcome)),
        _ => None,
    }
}

fn is_provider_activity(data: &LedgerRowData, client_message_id: Option<&str>) -> bool {
    match data {
        LedgerRowData::ProviderRow { .. }
        | LedgerRowData::Session { .. }
        | LedgerRowData::PermissionRequested { .. }
        | LedgerRowData::PermissionCancelled { .. }
        | LedgerRowData::PermissionExpired { .. } => true,
        LedgerRowData::RunEnded { origin, .. } => *origin == RunOrigin::Provider,
        LedgerRowData::UserInput { .. } => client_message_id.is_none(),
        LedgerRowData::Notice { .. } => other_notice_detail(data).is_some_and(|detail| {
            let Some(kind) = notice_type(detail) else {
                return false;
            };
            PROVIDER_ACTIVITY_NOTICES.contains(&kind)
                || (NATIVE_RESULT_OUTCOME_NOTICES.contains(&kind)
                    && detail.get("nativeResultInput") == Some(&Value::Bool(true)))
                || (kind == "chat-id-discovery-failure"
                    && detail.get("reason").and_then(Value::as_str) == Some("disabled"))
        }),
        LedgerRowData::AgentSwitch { .. } | LedgerRowData::PermissionResolved { .. } => false,
    }
}

#[cfg(test)]
mod tests;
