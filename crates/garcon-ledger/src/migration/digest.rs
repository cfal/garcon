use std::collections::BTreeSet;

use garcon_contract::{chat_types::ChatMessage, preambles::PendingPreambleBoundary};
use garcon_js::{is_safe_integer, json::as_number};
use sha2::{Digest, Sha256};

use crate::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    contracts::{LedgerNoticeDetail, LedgerRowData, RunOutcome},
    sqlite_operations::LedgerResult,
};

pub(crate) struct RowDigest {
    hasher: Sha256,
    rows: u64,
}

impl RowDigest {
    pub(crate) fn new() -> Self {
        Self {
            hasher: Sha256::new(),
            rows: 0,
        }
    }

    pub(crate) fn add(
        &mut self,
        row: &StoredLedgerRow,
        facts: Option<&mut LookupFacts>,
    ) -> LedgerResult<()> {
        let decoded = decode_stored_ledger_row(row)?;
        let ordinal = row.ordinal.0 as u64;
        self.hasher.update(ordinal.to_le_bytes());
        self.field(row.kind.as_bytes());
        self.field(row.at.as_bytes());
        match &row.client_message_id {
            Some(id) => {
                self.hasher.update([1]);
                self.field(id.as_bytes());
            }
            None => self.hasher.update([0]),
        }
        self.field(row.payload_json.as_bytes());
        self.field(&serde_json::to_vec(&decoded)?);
        self.rows += 1;
        if let Some(facts) = facts {
            facts.observe(row, &decoded.data);
        }
        Ok(())
    }

    fn field(&mut self, bytes: &[u8]) {
        self.hasher.update((bytes.len() as u64).to_le_bytes());
        self.hasher.update(bytes);
    }

    pub(crate) fn rows(&self) -> u64 {
        self.rows
    }

    pub(crate) fn finish(self) -> String {
        self.hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

pub(crate) type Submission = (u64, String);
pub(crate) type TicketOutcome = (String, i64, u64);
pub(crate) type PreambleBoundaryFact = (String, String, u64, Option<i64>);
pub(crate) type ActivityMarker = (u64, Option<String>);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LookupFacts {
    pub(crate) submissions: BTreeSet<Submission>,
    pub(crate) sessions: BTreeSet<u64>,
    pub(crate) ticket_outcomes: BTreeSet<TicketOutcome>,
    pub(crate) preamble_boundaries: BTreeSet<PreambleBoundaryFact>,
    pub(crate) activity_markers: BTreeSet<ActivityMarker>,
}

impl LookupFacts {
    fn observe(&mut self, row: &StoredLedgerRow, data: &LedgerRowData) {
        let ordinal = row.ordinal.0 as u64;
        if let Some(id) = &row.client_message_id {
            self.submissions.insert((ordinal, id.clone()));
        }
        match data {
            LedgerRowData::Session { .. } => {
                self.sessions.insert(ordinal);
            }
            LedgerRowData::UserInput { detail } => {
                self.activity_markers.insert((ordinal, None));
                if let Some(boundary) = &detail.preamble_boundary {
                    self.preamble_boundaries
                        .insert(preamble_boundary_fact(boundary, ordinal));
                }
            }
            LedgerRowData::ProviderRow {
                message: ChatMessage::User(_),
            } => {
                self.activity_markers.insert((ordinal, None));
            }
            LedgerRowData::RunEnded { outcome, .. } => {
                self.activity_markers
                    .insert((ordinal, Some(outcome_name(*outcome).into())));
            }
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } => {
                let detail = detail.as_value();
                if detail.get("type").and_then(|kind| kind.as_str())
                    == Some("ticket-command-outcome")
                    && let Some(request_view_id) =
                        detail.get("requestViewId").and_then(|id| id.as_str())
                    && let Some(request_ordinal) = detail
                        .get("requestOrdinal")
                        .and_then(as_number)
                        .filter(|&ordinal| is_safe_integer(ordinal))
                {
                    self.ticket_outcomes.insert((
                        request_view_id.into(),
                        request_ordinal as i64,
                        ordinal,
                    ));
                }
            }
            _ => {}
        }
    }
}

fn preamble_boundary_fact(
    boundary: &PendingPreambleBoundary,
    ordinal: u64,
) -> PreambleBoundaryFact {
    let (kind, epoch, revision) = match boundary {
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
            i64::try_from(*selection_revision).ok(),
        ),
    };
    (kind.into(), epoch.clone(), ordinal, revision)
}

fn outcome_name(outcome: RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::Finished => "finished",
        RunOutcome::Failed => "failed",
        RunOutcome::Interrupted => "interrupted",
    }
}
