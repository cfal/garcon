use rusqlite::{Connection, OptionalExtension};

use crate::{
    codec::StoredLedgerRow,
    errors::{LedgerCodecError, LedgerError, UndecodableLedgerRowError},
    sqlite_operations::{LedgerResult, run_query},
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
pub(crate) use facts::{PreambleBoundaryKey, preamble_boundary_key};
pub(crate) use queries::{
    current_session_ordinal, has_preamble_boundary, provider_activity_watermark,
    submission_ordinal, ticket_outcome_ordinal,
};
pub(crate) use rows::ViewRows;
pub(crate) use seal::{delete_view_storage_batch, seal_complete_blocks};

pub const MAX_V4_ORDINAL: u64 = 0xFFFF_FFFF;
const ORDINAL_MASK: i64 = 0xFFFF_FFFF;
const MAX_VIEW_SEQ: i64 = 0x7FFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewSeq(i64);

impl ViewSeq {
    fn new(value: i64) -> LedgerResult<Self> {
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

    pub(crate) fn row_id(self, ordinal: u64) -> LedgerResult<i64> {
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

pub(crate) fn view_seq(db: &Connection, view_id: &str) -> LedgerResult<Option<ViewSeq>> {
    run_query(|| {
        db.prepare_cached("SELECT view_seq FROM transcript_views WHERE view_id = ?")?
            .query_row([view_id], |row| row.get::<_, i64>(0))
            .optional()
    })?
    .map(ViewSeq::new)
    .transpose()
}

pub(crate) fn require_view_seq(db: &Connection, view_id: &str) -> LedgerResult<ViewSeq> {
    view_seq(db, view_id)?
        .ok_or_else(|| LedgerError::Schema("Transcript view is missing".into()).into())
}

pub(crate) fn lookup_row(
    db: &Connection,
    view_id: &str,
    find: impl FnOnce(ViewSeq) -> LedgerResult<Option<u64>>,
) -> LedgerResult<Option<StoredLedgerRow>> {
    let Some(view) = ViewRows::open(db, view_id)? else {
        return Ok(None);
    };
    let Some(ordinal) = find(view.seq())? else {
        return Ok(None);
    };
    view.row(ordinal)?
        .map(Some)
        .ok_or_else(|| corrupt_storage("Transcript lookup names a missing row"))
}

pub(crate) fn corrupt_storage(message: impl Into<String>) -> Box<dyn std::error::Error> {
    Box::new(UndecodableLedgerRowError {
        cause: LedgerCodecError::Type(message.into()),
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod test_support;
