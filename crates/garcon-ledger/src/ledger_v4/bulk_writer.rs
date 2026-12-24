use std::path::Path;

use rusqlite::{Connection, params};

use crate::{
    blocks::BlockEncoder,
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    connection_setup::{LedgerSynchronous, OFF_LOOP_BUSY_TIMEOUT, truncate_checkpoint_frames},
    contracts::{LedgerRow, TranscriptView, TranscriptViewId, TranscriptViewStatus},
    directories::prepare_v4_file,
    errors::LedgerError,
    file_stat::{RegularFileProbe, not_a_regular_file, probe_regular_file},
    sqlite_operations::{StorageError, bind_ordinal, run_transaction},
};

use super::{NewRow, TailInserter, ViewSeq, require_view_seq, schema, seal::seal_complete_blocks};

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
    pub fn create(path: &Path, synchronous: LedgerSynchronous) -> Result<Self, StorageError> {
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
        let db = Connection::open(path).map_err(StorageError::sqlite)?;
        db.busy_timeout(OFF_LOOP_BUSY_TIMEOUT)
            .map_err(StorageError::sqlite)?;
        schema::prepare_new_file(&db).map_err(StorageError::sqlite)?;
        db.execute_batch(match synchronous {
            LedgerSynchronous::Normal => {
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON"
            }
            LedgerSynchronous::Full => {
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON"
            }
        })
        .map_err(StorageError::sqlite)?;
        schema::create_schema(&db)?;
        Ok(Self {
            db,
            encoder: BlockEncoder::new()?,
            view: None,
        })
    }

    pub fn begin_view(&mut self, view: &TranscriptView) -> Result<(), StorageError> {
        if self.view.is_some() {
            return Err(LedgerError::Schema("Bulk ledger already holds a view".into()).into());
        }
        let status = match view.status {
            TranscriptViewStatus::Current => "current",
            TranscriptViewStatus::Staging => "staging",
        };
        run_transaction(&self.db, || -> Result<(), StorageError> {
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
                .map_err(StorageError::sqlite)?;
            Ok(())
        })?;
        self.view = Some(BulkView {
            view_id: view.view_id.clone(),
            seq: require_view_seq(&self.db, view.view_id.as_str())?,
            next_ordinal: 1,
        });
        Ok(())
    }

    pub fn append(&mut self, rows: &[StoredLedgerRow]) -> Result<(), StorageError> {
        self.append_with(
            rows,
            |row| Ok(decode_stored_ledger_row(row)?),
            std::convert::identity,
        )
    }

    pub(crate) fn append_with<E>(
        &mut self,
        rows: &[StoredLedgerRow],
        mut decode: impl FnMut(&StoredLedgerRow) -> Result<LedgerRow, E>,
        target: impl Fn(StorageError) -> E,
    ) -> Result<(), E> {
        let Self { db, encoder, view } = self;
        let view = view
            .as_mut()
            .ok_or_else(|| target(LedgerError::Schema("Bulk ledger has no view".into()).into()))?;
        let mut decoded = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            let ordinal = view.next_ordinal + index as u64;
            if row.view_id != view.view_id.as_str() || row.ordinal.0 != ordinal as f64 {
                return Err(target(
                    LedgerError::Schema(
                        "Bulk ledger rows must continue their view contiguously".into(),
                    )
                    .into(),
                ));
            }
            decoded.push(decode(row)?);
        }
        run_transaction(db, || -> Result<(), StorageError> {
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
        })
        .map_err(|error| target(error.into()))?;
        view.next_ordinal += rows.len() as u64;
        Ok(())
    }

    pub fn last_ordinal(&self) -> u64 {
        self.view.as_ref().map_or(0, |view| view.next_ordinal - 1)
    }

    pub fn connection(&self) -> &Connection {
        &self.db
    }

    pub fn finish(self) -> Result<(), StorageError> {
        let frames = truncate_checkpoint_frames(&self.db);
        let closed = self
            .db
            .close()
            .map_err(|(_, error)| StorageError::sqlite(error));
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
