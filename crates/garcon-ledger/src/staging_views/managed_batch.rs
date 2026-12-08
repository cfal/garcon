use std::collections::HashSet;

use rusqlite::{Connection, params};

use crate::{
    codec::{EncodedLedgerDraft, materialize_staged_row},
    connection_setup::view_record,
    contracts::{LedgerRow, LedgerRowDraft, TranscriptViewId},
    errors::LedgerError,
    input_composition::ResendCache,
    sqlite_operations::{LedgerResult, as_error, run_transaction},
};

use super::{
    encode_draft, insert_rows,
    state::{BULK_DELETE_ROWS, BULK_WRITE_BYTES, BULK_WRITE_ROWS},
};

pub(crate) struct Batch {
    first_ordinal: u64,
    rows: Vec<OwnedDraft>,
    materialized: Vec<LedgerRow>,
}

struct OwnedDraft {
    kind: &'static str,
    at: String,
    encoded: EncodedLedgerDraft,
}

impl Batch {
    pub(crate) fn encode(
        view: &TranscriptViewId,
        drafts: &[LedgerRowDraft],
        cursor: &mut usize,
        client_ids: &mut HashSet<String>,
    ) -> LedgerResult<Self> {
        let first_ordinal = *cursor as u64 + 1;
        let mut rows = Vec::new();
        let mut materialized = Vec::new();
        let mut units = 0;
        while *cursor < drafts.len() && rows.len() < BULK_WRITE_ROWS && units < BULK_WRITE_BYTES {
            let draft = &drafts[*cursor];
            let row = encode_draft(draft, client_ids)?;
            let materialized_row = materialize_staged_row(
                view,
                *cursor as u64 + 1,
                draft,
                &row.encoded,
                row.user_input.as_ref(),
            )
            .map_err(as_error)?;
            materialized.push(materialized_row);
            units += garcon_js::utf16::len(&row.encoded.payload_json);
            rows.push(OwnedDraft {
                kind: draft.data.kind(),
                at: draft.at.clone(),
                encoded: row.encoded,
            });
            *cursor += 1;
        }
        Ok(Self {
            first_ordinal,
            rows,
            materialized,
        })
    }

    pub(crate) fn insert(
        self,
        db: &Connection,
        view: &TranscriptViewId,
        mut resend: ResendCache,
    ) -> LedgerResult<(ResendCache, Option<usize>)> {
        if view_record(db, view, "staging")?.is_none() {
            return Err(LedgerError::Schema("Transcript staging view was discarded".into()).into());
        }
        run_transaction(db, || {
            insert_rows(
                db,
                view,
                self.rows
                    .iter()
                    .map(|row| (row.kind, row.at.as_str(), &row.encoded)),
                self.first_ordinal,
            )
        })?;
        resend.record(view, &self.materialized);
        Ok((
            resend,
            Some(
                self.rows
                    .iter()
                    .map(|row| row.encoded.payload_json.len())
                    .sum(),
            ),
        ))
    }
}

pub(crate) fn delete_staging_batch(
    db: &Connection,
    view: &TranscriptViewId,
) -> LedgerResult<(bool, Option<usize>)> {
    if view_record(db, view, "staging")?.is_none() {
        return Ok((true, None));
    }
    run_transaction(db, || {
        let deleted = db
            .prepare_cached(
                "DELETE FROM transcript_rows WHERE view_id = ? AND ordinal IN (
                SELECT ordinal FROM transcript_rows WHERE view_id = ? ORDER BY ordinal LIMIT ?
            )",
            )?
            .execute(params![
                view.as_str(),
                view.as_str(),
                BULK_DELETE_ROWS as i64
            ])?;
        if deleted >= BULK_DELETE_ROWS {
            return Ok((false, Some(0)));
        }
        db.prepare_cached("DELETE FROM transcript_views WHERE status = 'staging' AND view_id = ?")?
            .execute([view.as_str()])?;
        Ok((true, Some(0)))
    })
}
