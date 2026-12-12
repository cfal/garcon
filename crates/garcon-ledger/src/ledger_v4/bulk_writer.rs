use std::{path::Path, time::Duration};

use rusqlite::{Connection, params};

use crate::{
    blocks::BlockEncoder,
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    connection_setup::LedgerSynchronous,
    contracts::{TranscriptView, TranscriptViewId, TranscriptViewStatus},
    directories::prepare_v4_file,
    errors::LedgerError,
    file_stat::{RegularFileProbe, not_a_regular_file, probe_regular_file},
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, run_transaction},
};

use super::{NewRow, TailInserter, ViewSeq, require_view_seq, schema, seal::seal_complete_blocks};

const BULK_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

pub struct LedgerV4BulkWriter {
    db: Connection,
    encoder: BlockEncoder,
    view: Option<BulkView>,
}

struct BulkView {
    view_id: TranscriptViewId,
    seq: ViewSeq,
    next_ordinal: u64,
}

impl LedgerV4BulkWriter {
    pub fn create(path: &Path, synchronous: LedgerSynchronous) -> LedgerResult<Self> {
        match probe_regular_file(path)? {
            RegularFileProbe::Missing | RegularFileProbe::Regular(0) => {}
            RegularFileProbe::Regular(_) => {
                return Err(LedgerError::Schema("Bulk ledger target is not empty".into()).into());
            }
            RegularFileProbe::NotRegular => return Err(not_a_regular_file().into()),
        }
        if path.to_str().is_none() {
            return Err(LedgerError::Schema("Bulk ledger path is not valid UTF-8".into()).into());
        }
        prepare_v4_file(path, true)?;
        let db = Connection::open(path).map_err(as_error)?;
        db.busy_timeout(BULK_BUSY_TIMEOUT).map_err(as_error)?;
        schema::prepare_new_file(&db).map_err(as_error)?;
        db.execute_batch(match synchronous {
            LedgerSynchronous::Normal => {
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON"
            }
            LedgerSynchronous::Full => {
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON"
            }
        })
        .map_err(as_error)?;
        schema::create_schema(&db)?;
        Ok(Self {
            db,
            encoder: BlockEncoder::new()?,
            view: None,
        })
    }

    pub fn begin_view(&mut self, view: &TranscriptView) -> LedgerResult<()> {
        if self.view.is_some() {
            return Err(LedgerError::Schema("Bulk ledger already holds a view".into()).into());
        }
        let status = match view.status {
            TranscriptViewStatus::Current => "current",
            TranscriptViewStatus::Staging => "staging",
        };
        run_transaction(&self.db, || {
            self.db
                .prepare_cached(
                    "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                     VALUES (?, ?, ?, ?)",
                )
                .and_then(|mut statement| {
                    statement.execute(params![
                        view.view_id.as_str(),
                        status,
                        view.created_at,
                        bind_ordinal(view.content_start_ordinal)
                    ])
                })
                .map_err(as_error)?;
            Ok(())
        })?;
        self.view = Some(BulkView {
            view_id: view.view_id.clone(),
            seq: require_view_seq(&self.db, view.view_id.as_str())?,
            next_ordinal: 1,
        });
        Ok(())
    }

    pub fn append(&mut self, rows: &[StoredLedgerRow]) -> LedgerResult<()> {
        let Self { db, encoder, view } = self;
        let view = view
            .as_mut()
            .ok_or_else(|| LedgerError::Schema("Bulk ledger has no view".into()))?;
        let mut decoded = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let ordinal = view.next_ordinal + index as u64;
            if row.view_id != view.view_id.as_str() || row.ordinal.0 != ordinal as f64 {
                return Err(LedgerError::Schema(
                    "Bulk ledger rows must continue their view contiguously".into(),
                )
                .into());
            }
            decoded.push(decode_stored_ledger_row(row)?);
        }
        run_transaction(db, || {
            let mut inserter = TailInserter::open(db, view.view_id.as_str())?;
            for (index, (row, decoded)) in rows.iter().zip(&decoded).enumerate() {
                inserter.insert(
                    view.next_ordinal + index as u64,
                    NewRow {
                        kind: &row.kind,
                        at: &row.at,
                        client_message_id: row.client_message_id.as_deref(),
                        payload_json: &row.payload_json,
                        data: &decoded.data,
                    },
                )?;
            }
            inserter.finish()?;
            seal_complete_blocks(db, view.seq, encoder, usize::MAX)?;
            Ok(())
        })?;
        view.next_ordinal += rows.len() as u64;
        Ok(())
    }

    pub fn last_ordinal(&self) -> u64 {
        self.view.as_ref().map_or(0, |view| view.next_ordinal - 1)
    }

    pub fn connection(&self) -> &Connection {
        &self.db
    }

    pub fn finish(self) -> LedgerResult<()> {
        let frames = self
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(as_error);
        let closed = self.db.close().map_err(|(_, error)| as_error(error));
        let (busy_frames, log_frames, checkpointed_frames) = frames?;
        closed?;
        if busy_frames != 0 || (log_frames > 0 && log_frames != checkpointed_frames) {
            return Err(LedgerError::IncompleteCheckpoint {
                busy_frames,
                log_frames,
                checkpointed_frames,
            }
            .into());
        }
        Ok(())
    }
}
