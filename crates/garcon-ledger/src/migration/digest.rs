use garcon_contract::{chat_types::ChatMessage, preambles::PendingPreambleBoundary};
use garcon_js::{is_safe_integer, json::as_number};
use indexmap::IndexSet;
use sha2::{Digest, Sha256};

use crate::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    contracts::{LedgerNoticeDetail, LedgerRowData},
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
        expectations: Option<&mut LookupExpectations>,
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
        if let Some(expectations) = expectations {
            expectations.observe(row, &decoded.data);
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

#[derive(Debug, Clone, Default)]
pub struct LookupExpectations {
    pub(crate) submissions: Vec<String>,
    pub(crate) ticket_requests: IndexSet<u64>,
    pub(crate) preamble_boundaries: Vec<PendingPreambleBoundary>,
    pub(crate) activity_markers: Vec<u64>,
    view_id: String,
}

impl LookupExpectations {
    pub(crate) fn for_view(view_id: &str) -> Self {
        Self {
            view_id: view_id.into(),
            ..Self::default()
        }
    }

    fn observe(&mut self, row: &StoredLedgerRow, data: &LedgerRowData) {
        let ordinal = row.ordinal.0 as u64;
        if let Some(id) = &row.client_message_id {
            self.submissions.push(id.clone());
        }
        match data {
            LedgerRowData::UserInput { detail } => {
                self.activity_markers.push(ordinal);
                if let Some(boundary) = &detail.preamble_boundary {
                    self.preamble_boundaries.push(boundary.clone());
                }
            }
            LedgerRowData::RunEnded { .. }
            | LedgerRowData::ProviderRow {
                message: ChatMessage::User(_),
            } => self.activity_markers.push(ordinal),
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } => {
                let detail = detail.as_value();
                if detail.get("type").and_then(|kind| kind.as_str())
                    == Some("ticket-command-outcome")
                    && detail.get("requestViewId").and_then(|id| id.as_str())
                        == Some(self.view_id.as_str())
                    && let Some(request) = detail
                        .get("requestOrdinal")
                        .and_then(as_number)
                        .filter(|&ordinal| is_safe_integer(ordinal) && ordinal >= 0.0)
                {
                    self.ticket_requests.insert(request as u64);
                }
            }
            _ => {}
        }
    }
}
