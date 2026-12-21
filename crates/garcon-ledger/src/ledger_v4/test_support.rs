use garcon_interface::producer::AgentEstablishedSession;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome},
    sqlite_operations::bind_ordinal,
    staging_views::encode_drafts,
};

pub(crate) const AT: &str = "2026-12-01T00:00:00.000Z";

pub(crate) fn notice(detail: Value) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "synthetic".into(),
            detail: LedgerNoticeDetail::Other(detail.into()),
        },
    }
}

pub(crate) fn session(id: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Session {
            detail: AgentEstablishedSession {
                agent_session_id: id.into(),
                native_session: None,
                native_seed_receipt: None,
            },
        },
    }
}

pub(crate) fn ended(outcome: RunOutcome, origin: RunOrigin) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::RunEnded {
            outcome,
            origin,
            error: None,
        },
    }
}

pub(crate) fn ticket(request_view_id: &str, request_ordinal: Value) -> LedgerRowDraft {
    notice(json!({
        "type": "ticket-command-outcome", "command": "create", "ref": "synthetic", "status": "ok",
        "ticketId": "G-1", "revision": 1, "requestViewId": request_view_id,
        "requestOrdinal": request_ordinal,
    }))
}

pub(crate) fn insert_legacy_rows(db: &Connection, view: &str, first: u64, rows: &[LedgerRowDraft]) {
    for (index, row) in encode_drafts(rows).unwrap().iter().enumerate() {
        db.execute(
            "INSERT INTO transcript_rows(
               view_id, ordinal, kind, at, client_message_id, payload_json
             ) VALUES (?, ?, ?, ?, ?, ?)",
            params![
                view,
                bind_ordinal(first + index as u64),
                row.draft.data.kind(),
                row.draft.at,
                row.encoded.client_message_id,
                row.encoded.payload_json,
            ],
        )
        .unwrap();
    }
}

pub(crate) fn view_row_count(db: &Connection, view_id: &str) -> i64 {
    crate::ledger_inspection::row_count(db, view_id)
        .optional()
        .unwrap()
        .unwrap_or(0)
}

pub(crate) fn stored_rows(db: &Connection, view_id: &str) -> Vec<crate::codec::StoredLedgerRow> {
    let mut rows = Vec::new();
    if let Some(view) =
        super::ViewRows::open(db, view_id, &crate::blocks::BlockDecoder::default()).unwrap()
    {
        view.ascending::<crate::sqlite_operations::StorageError>(0, u64::MAX, &mut |row| {
            rows.push(row);
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .unwrap();
    }
    rows
}
