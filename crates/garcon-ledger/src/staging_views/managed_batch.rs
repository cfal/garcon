use std::collections::HashSet;

use crate::{
    blocks::BlockEncoder,
    codec::{EncodedLedgerDraft, materialize_staged_row},
    connection_entry::LedgerDatabase,
    connection_setup::view_record,
    contracts::{LedgerRow, LedgerRowDraft, TranscriptViewId},
    errors::LedgerError,
    input_composition::ResendCache,
    ledger_v4::{NewRow, delete_view_storage_batch, require_view_seq, seal_complete_blocks},
    sqlite_operations::{LedgerResult, as_error, run_transaction},
};

use super::{
    EncodedDraft, encode_draft, insert_rows, require_writable_format,
    state::{BULK_WRITE_BYTES, BULK_WRITE_ROWS},
};

pub(crate) struct Batch {
    first_ordinal: u64,
    rows: Vec<EncodedLedgerDraft>,
    materialized: Vec<LedgerRow>,
    bytes: usize,
}

pub(crate) struct Batches<'a> {
    drafts: &'a [LedgerRowDraft],
    client_ids: HashSet<String>,
    cursor: usize,
    pending: Option<EncodedDraft<'a>>,
}

impl<'a> Batches<'a> {
    pub(crate) fn new(drafts: &'a [LedgerRowDraft]) -> Self {
        Self {
            drafts,
            client_ids: HashSet::new(),
            cursor: 0,
            pending: None,
        }
    }

    pub(crate) fn has_more(&self) -> bool {
        self.cursor < self.drafts.len()
    }

    pub(crate) fn encode(&mut self, view: &TranscriptViewId) -> LedgerResult<Batch> {
        let first_ordinal = self.cursor as u64 + 1;
        let mut rows = Vec::new();
        let mut materialized = Vec::new();
        let mut bytes = 0;
        while self.has_more() && rows.len() < BULK_WRITE_ROWS && bytes < BULK_WRITE_BYTES {
            let row = match self.pending.take() {
                Some(row) => row,
                None => encode_draft(&self.drafts[self.cursor], &mut self.client_ids)?,
            };
            let size = row.encoded.payload_json.len();
            if !rows.is_empty() && bytes + size > BULK_WRITE_BYTES {
                self.pending = Some(row);
                break;
            }
            let materialized_row = materialize_staged_row(
                view,
                self.cursor as u64 + 1,
                row.draft,
                &row.encoded,
                row.user_input.as_ref(),
            )
            .map_err(as_error)?;
            materialized.push(materialized_row);
            bytes += size;
            rows.push(row.encoded);
            self.cursor += 1;
        }
        Ok(Batch {
            first_ordinal,
            rows,
            materialized,
            bytes,
        })
    }
}

impl Batch {
    pub(crate) fn insert(
        self,
        database: LedgerDatabase<'_>,
        view: &TranscriptViewId,
        mut resend: ResendCache,
    ) -> LedgerResult<(ResendCache, Option<usize>)> {
        let db = database.db;
        if view_record(db, view, "staging")?.is_none() {
            return Err(LedgerError::Schema("Transcript staging view was discarded".into()).into());
        }
        let mut encoder = BlockEncoder::new()?;
        run_transaction(db, || {
            insert_rows(
                database,
                view,
                self.rows
                    .iter()
                    .zip(&self.materialized)
                    .map(|(encoded, row)| NewRow {
                        kind: row.data.kind(),
                        at: &row.at,
                        client_message_id: encoded.client_message_id.as_deref(),
                        payload_json: &encoded.payload_json,
                        data: &row.data,
                    }),
                self.first_ordinal,
            )?;
            seal_complete_blocks(
                db,
                require_view_seq(db, view.as_str())?,
                &mut encoder,
                usize::MAX,
            )?;
            Ok(())
        })?;
        resend.record(view, &self.materialized);
        Ok((resend, Some(self.bytes)))
    }
}

pub(crate) fn delete_staging_batch(
    database: LedgerDatabase<'_>,
    view: &TranscriptViewId,
) -> LedgerResult<(bool, Option<usize>)> {
    require_writable_format(database)?;
    let db = database.db;
    if view_record(db, view, "staging")?.is_none() {
        return Ok((true, None));
    }
    run_transaction(db, || {
        if !delete_view_storage_batch(db, require_view_seq(db, view.as_str())?)? {
            return Ok((false, Some(0)));
        }
        db.prepare_cached("DELETE FROM transcript_views WHERE status = 'staging' AND view_id = ?")?
            .execute([view.as_str()])?;
        Ok((true, Some(0)))
    })
}
