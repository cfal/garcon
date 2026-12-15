use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    blocks::BlockEncoder,
    codec::StoredLedgerRow,
    connection_entry::{LedgerDatabase, LedgerMaintenance},
    contracts::TranscriptViewId,
    errors::{LedgerCodecError, LedgerError, UndecodableLedgerRowError},
    sqlite_operations::{StorageError, run_query, run_transaction},
};

mod append;
mod bulk_writer;
mod facts;
pub mod queries;
mod rows;
pub mod schema;
mod seal;

pub(crate) use append::{NewRow, TailInserter};
pub use bulk_writer::LedgerV4BulkWriter;
pub(crate) use facts::{PreambleBoundaryKey, is_provider_activity, preamble_boundary_key};
pub(crate) use queries::{
    current_session_ordinal, preamble_boundary_ordinal, provider_activity_watermark,
    submission_ordinal, ticket_outcome_ordinal,
};
pub(crate) use rows::{EdgeRow, ViewRows};
pub(crate) use seal::{
    SealSummary, delete_view_storage_batch, freelist_pages, incremental_vacuum,
    seal_complete_blocks, tail_stats, truncate_large_wal,
};

pub const MAX_V4_ORDINAL: u64 = 0xFFFF_FFFF;
pub const VACUUM_FREELIST_PAGES: u64 = 64;
pub const VACUUM_PAGES_PER_STEP: u64 = 1024;
pub const SEAL_BLOCKS_PER_STEP: usize = 8;
pub const WAL_TRUNCATE_BYTES: u64 = 4 * 1024 * 1024;
const AUTO_VACUUM_INCREMENTAL: i64 = 2;
const ORDINAL_MASK: i64 = 0xFFFF_FFFF;
const MAX_VIEW_SEQ: i64 = 0x7FFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewSeq(i64);

impl ViewSeq {
    fn new(value: i64) -> Result<Self, StorageError> {
        if (1..=MAX_VIEW_SEQ).contains(&value) {
            Ok(Self(value))
        } else {
            Err(corrupt_storage("Transcript view sequence is out of range"))
        }
    }

    pub(crate) fn value(self) -> i64 {
        self.0
    }

    pub(crate) fn first_id(self) -> i64 {
        (self.0 << 32) | 1
    }

    pub(crate) fn last_id(self) -> i64 {
        (self.0 << 32) | ORDINAL_MASK
    }

    pub(crate) fn bounded_id(self, ordinal: u64) -> i64 {
        (self.0 << 32) | ordinal.min(MAX_V4_ORDINAL) as i64
    }

    pub(crate) fn row_id(self, ordinal: u64) -> Result<i64, StorageError> {
        if ordinal == 0 || ordinal > MAX_V4_ORDINAL {
            return Err(LedgerError::Schema(format!(
                "Transcript ordinal {ordinal} is outside the ledger-v4 range"
            ))
            .into());
        }
        Ok(self.bounded_id(ordinal))
    }
}

pub(crate) fn ordinal_of_id(id: i64) -> u64 {
    (id & ORDINAL_MASK) as u64
}

pub(crate) fn view_seq(db: &Connection, view_id: &str) -> Result<Option<ViewSeq>, StorageError> {
    run_query(db, |db| {
        db.prepare_cached("SELECT view_seq FROM transcript_views WHERE view_id = ?")?
            .query_row([view_id], |row| row.get::<_, i64>(0))
            .optional()
    })?
    .map(ViewSeq::new)
    .transpose()
}

pub(crate) fn require_view_seq(db: &Connection, view_id: &str) -> Result<ViewSeq, StorageError> {
    view_seq(db, view_id)?
        .ok_or_else(|| LedgerError::Schema("Transcript view is missing".into()).into())
}

pub(crate) fn require_unoccupied_view(db: &Connection, view_id: &str) -> Result<(), StorageError> {
    let seq = require_view_seq(db, view_id)?;
    for sql in [
        "SELECT EXISTS(SELECT 1 FROM transcript_rows WHERE id BETWEEN ? AND ?)",
        "SELECT EXISTS(SELECT 1 FROM transcript_blocks WHERE id BETWEEN ? AND ?)",
    ] {
        let occupied: bool = db
            .prepare_cached(sql)
            .and_then(|mut statement| {
                statement.query_row(params![seq.first_id(), seq.last_id()], |row| row.get(0))
            })
            .map_err(StorageError::sqlite)?;
        if occupied {
            return Err(corrupt_storage(
                "A new transcript view sequence already holds rows or blocks",
            ));
        }
    }
    Ok(())
}

pub(crate) fn validated_next_ordinal(db: &Connection, view_id: &str) -> Result<u64, StorageError> {
    run_query(db, |db| -> Result<u64, StorageError> {
        match ViewRows::open(db, view_id, &crate::blocks::BlockDecoder::default())? {
            Some(rows) => Ok(rows.validated_last_ordinal()? + 1),
            None => Ok(1),
        }
    })
    .map_err(Into::into)
}

pub(crate) fn maintenance_snapshot(
    db: &Connection,
    current: Option<&TranscriptViewId>,
) -> Result<LedgerMaintenance, StorageError> {
    let (tail_rows, tail_bytes) = match current {
        Some(view) => {
            let decoder = crate::blocks::BlockDecoder::default();
            let rows = ViewRows::open(db, view.as_str(), &decoder)?
                .ok_or_else(|| LedgerError::Schema("Transcript view is missing".into()))?;
            rows.last_ordinal()?;
            tail_stats(db, rows.seq())?
        }
        None => (0, 0),
    };
    Ok(LedgerMaintenance {
        tail_rows,
        tail_bytes,
        freelist_pages: freelist_pages(db)?,
        ..LedgerMaintenance::default()
    })
}

pub(crate) struct MaintenanceStep {
    pub snapshot: LedgerMaintenance,
    pub written: usize,
    pub progressed: bool,
}

pub(crate) fn maintenance_step(
    db: &Connection,
    current: Option<&TranscriptViewId>,
    previous: LedgerMaintenance,
) -> Result<MaintenanceStep, StorageError> {
    let mut sealed = SealSummary::default();
    if let Some(view) = current {
        let seq = require_view_seq(db, view.as_str())?;
        let mut encoder = BlockEncoder::new()?;
        sealed = run_transaction(db, || {
            seal_complete_blocks(db, seq, &mut encoder, SEAL_BLOCKS_PER_STEP)
        })?;
    }
    let free = freelist_pages(db)?;
    let remaining = if free > 0 {
        incremental_vacuum(db, VACUUM_PAGES_PER_STEP)?;
        freelist_pages(db)?
    } else {
        0
    };
    let freed = free.saturating_sub(remaining);
    let mut snapshot = if sealed.blocks > 0 {
        LedgerMaintenance {
            tail_rows: previous.tail_rows.saturating_sub(sealed.rows as u64),
            tail_bytes: previous
                .tail_bytes
                .saturating_sub(sealed.payload_bytes as u64),
            freelist_pages: remaining,
            ..LedgerMaintenance::default()
        }
    } else {
        maintenance_snapshot(db, current)?
    };
    snapshot.recheck = free > VACUUM_PAGES_PER_STEP && snapshot.freelist_pages > 0;
    Ok(MaintenanceStep {
        snapshot,
        written: sealed.payload_bytes + freed as usize * 4096,
        progressed: sealed.blocks > 0 || freed > 0,
    })
}

pub(crate) fn reclaims_free_pages(db: &Connection) -> Result<bool, StorageError> {
    db.query_row("PRAGMA auto_vacuum", [], |row| row.get::<_, i64>(0))
        .map(|mode| mode == AUTO_VACUUM_INCREMENTAL)
        .map_err(StorageError::sqlite)
}

fn execute_cached(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<usize, StorageError> {
    db.prepare_cached(sql)
        .and_then(|mut statement| statement.execute(args))
        .map_err(StorageError::sqlite)
}

pub(crate) fn lookup_row(
    database: LedgerDatabase<'_>,
    view_id: &str,
    find: impl FnOnce(ViewSeq) -> Result<Option<u64>, StorageError>,
) -> Result<Option<StoredLedgerRow>, StorageError> {
    let Some(view) = database.view_rows(view_id)? else {
        return Ok(None);
    };
    let Some(ordinal) = find(view.seq())? else {
        return Ok(None);
    };
    view.row(ordinal)?
        .map(Some)
        .ok_or_else(|| corrupt_storage("Transcript lookup names a missing row"))
}

pub(crate) fn corrupt_storage(message: impl Into<String>) -> StorageError {
    StorageError::Undecodable(UndecodableLedgerRowError {
        cause: LedgerCodecError::Type(message.into()),
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod test_support;
