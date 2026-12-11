use std::{io, ops::ControlFlow, sync::Arc};

use garcon_base::panic_containment::test_fault::{self, Reached};
use garcon_js::Number;
use rusqlite::{Connection, OptionalExtension, Row, blob::Blob, ffi, params};

use crate::{
    blocks::{BlockError, BlockExtent, BlockRow, open_block, open_block_kind_from},
    codec::StoredLedgerRow,
    errors::{BlockReadFailure, LedgerCodecError, UndecodableLedgerRowError},
    fault_points,
    sqlite_operations::{LedgerResult, as_error, is_structural_sqlite_error, non_negative_integer},
};

use super::{MAX_V4_ORDINAL, ViewSeq, corrupt_storage, ordinal_of_id, view_seq};

const TAIL_ROW_SQL: &str = "SELECT id, kind, at, client_message_id, payload_json
     FROM transcript_rows WHERE id = ?";
const TAIL_LIMITED_ASCENDING_SQL: &str = "SELECT id, kind, at, client_message_id,
       CASE WHEN payload_bytes <= ? THEN payload_json END
     FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id";
const TAIL_DESCENDING_SQL: &str = "SELECT id, kind, at, client_message_id, payload_json
     FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id DESC";
const BLOCK_AT_OR_BEFORE_SQL: &str = "SELECT id, end_ordinal, raw_bytes, max_row_bytes
     FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1";
const BLOCK_ASCENDING_SQL: &str = "SELECT id, end_ordinal, raw_bytes, max_row_bytes
     FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id";
const BLOCK_DESCENDING_SQL: &str = "SELECT id, end_ordinal, raw_bytes, max_row_bytes
     FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id DESC";
const BLOCK_PAYLOAD_SQL: &str = "SELECT payload_zstd FROM transcript_blocks WHERE id = ?";
const TAIL_FIRST_SQL: &str =
    "SELECT id FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id LIMIT 1";
const TAIL_LAST_SQL: &str =
    "SELECT id FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1";

const NONCONTIGUOUS_ROWS: &str = "Transcript rows do not cover a contiguous ordinal range";

pub(crate) enum EdgeRow {
    Stored(StoredLedgerRow),
    Oversized { ordinal: u64, kind: String },
}

enum ScannedRow {
    Full(BlockRow),
    Oversized { kind: String },
}

#[derive(Clone, Copy)]
struct BlockMeta {
    id: i64,
    extent: BlockExtent,
    max_row_bytes: u64,
}

pub(crate) struct ViewRows<'a> {
    db: &'a Connection,
    view_id: &'a str,
    seq: ViewSeq,
}

impl<'a> ViewRows<'a> {
    pub(crate) fn open(db: &'a Connection, view_id: &'a str) -> LedgerResult<Option<Self>> {
        Ok(view_seq(db, view_id)?.map(|seq| Self { db, view_id, seq }))
    }

    pub(crate) fn seq(&self) -> ViewSeq {
        self.seq
    }

    pub(crate) fn last_ordinal(&self) -> LedgerResult<u64> {
        let sealed = self.sealed_through()?;
        let Some(first) = self.tail_edge(TAIL_FIRST_SQL)? else {
            return Ok(sealed);
        };
        if ordinal_of_id(first) != sealed + 1 {
            return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
        }
        Ok(self.tail_edge(TAIL_LAST_SQL)?.map_or(sealed, ordinal_of_id))
    }

    pub(crate) fn validated_last_ordinal(&self) -> LedgerResult<u64> {
        let mut sealed = 0;
        let mut last_block = None;
        {
            let mut statement = self
                .db
                .prepare_cached(BLOCK_ASCENDING_SQL)
                .map_err(as_error)?;
            let mut blocks = statement
                .query(params![self.seq.first_id(), self.seq.last_id()])
                .map_err(as_error)?;
            while let Some(block) = blocks.next().map_err(as_error)? {
                let block = block_meta(block)?;
                block.extent.row_count().map_err(undecodable)?;
                if block.extent.start_ordinal != sealed + 1 {
                    return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
                }
                sealed = block.extent.end_ordinal;
                last_block = Some(block);
            }
        }
        if let Some(block) = last_block {
            self.open_block_kind(block)?;
        }
        let Some(first) = self.tail_edge(TAIL_FIRST_SQL)? else {
            return Ok(sealed);
        };
        if ordinal_of_id(first) != sealed + 1 {
            return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
        }
        Ok(self.tail_edge(TAIL_LAST_SQL)?.map_or(sealed, ordinal_of_id))
    }

    fn tail_edge(&self, sql: &str) -> LedgerResult<Option<i64>> {
        self.db
            .prepare_cached(sql)
            .and_then(|mut statement| {
                statement
                    .query_row(params![self.seq.first_id(), self.seq.last_id()], |row| {
                        row.get::<_, i64>(0)
                    })
                    .optional()
            })
            .map_err(as_error)
    }

    pub(crate) fn sealed_through(&self) -> LedgerResult<u64> {
        let end = self
            .db
            .prepare_cached(
                "SELECT end_ordinal FROM transcript_blocks
                 WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1",
            )
            .and_then(|mut statement| {
                statement
                    .query_row(params![self.seq.first_id(), self.seq.last_id()], |row| {
                        non_negative_integer(row.get(0)?, 0)
                    })
                    .optional()
            })
            .map_err(as_error)?;
        Ok(end.unwrap_or(0))
    }

    pub(crate) fn row(&self, ordinal: u64) -> LedgerResult<Option<StoredLedgerRow>> {
        if ordinal == 0 || ordinal > MAX_V4_ORDINAL {
            return Ok(None);
        }
        let tail = self
            .db
            .prepare_cached(TAIL_ROW_SQL)
            .and_then(|mut statement| {
                statement
                    .query_row([self.seq.bounded_id(ordinal)], tail_row)
                    .optional()
            })
            .map_err(as_error)?;
        if let Some(row) = tail {
            return Ok(Some(self.stored(row, ordinal)));
        }
        let mut statement = self
            .db
            .prepare_cached(BLOCK_AT_OR_BEFORE_SQL)
            .map_err(as_error)?;
        let mut blocks = statement
            .query(params![self.seq.first_id(), self.seq.bounded_id(ordinal)])
            .map_err(as_error)?;
        let Some(block) = blocks.next().map_err(as_error)? else {
            return Ok(None);
        };
        let block = block_meta(block)?;
        let extent = block.extent;
        if extent.end_ordinal < ordinal {
            return Ok(None);
        }
        let row = self
            .open_block_rows(block)?
            .into_iter()
            .nth((ordinal - extent.start_ordinal) as usize);
        Ok(row.map(|row| self.stored(row, ordinal)))
    }

    pub(crate) fn ascending(
        &self,
        after: u64,
        through: u64,
        visit: &mut dyn FnMut(StoredLedgerRow) -> LedgerResult<ControlFlow<()>>,
    ) -> LedgerResult<()> {
        self.scan_ascending(after, through, None, &mut |ordinal, row| match row {
            ScannedRow::Full(row) => visit(self.stored(row, ordinal)),
            ScannedRow::Oversized { .. } => Ok(ControlFlow::Continue(())),
        })
    }

    pub(crate) fn edge_rows(
        &self,
        after: u64,
        through: u64,
        payload_limit: u64,
        visit: &mut dyn FnMut(EdgeRow) -> LedgerResult<()>,
    ) -> LedgerResult<()> {
        self.scan_ascending(after, through, Some(payload_limit), &mut |ordinal, row| {
            visit(match row {
                ScannedRow::Full(row) => EdgeRow::Stored(self.stored(row, ordinal)),
                ScannedRow::Oversized { kind } => EdgeRow::Oversized { ordinal, kind },
            })?;
            Ok(ControlFlow::Continue(()))
        })
    }

    fn scan_ascending(
        &self,
        after: u64,
        through: u64,
        payload_limit: Option<u64>,
        visit: &mut dyn FnMut(u64, ScannedRow) -> LedgerResult<ControlFlow<()>>,
    ) -> LedgerResult<()> {
        let through = through.min(MAX_V4_ORDINAL);
        let Some(first) = after.checked_add(1).filter(|&first| first <= through) else {
            return Ok(());
        };
        let mut expected = first;
        let start_id = self
            .db
            .prepare_cached(
                "SELECT id FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1",
            )
            .and_then(|mut statement| {
                statement
                    .query_row(
                        params![self.seq.first_id(), self.seq.bounded_id(first)],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()
            })
            .map_err(as_error)?
            .unwrap_or_else(|| self.seq.bounded_id(first));
        {
            let mut statement = self
                .db
                .prepare_cached(BLOCK_ASCENDING_SQL)
                .map_err(as_error)?;
            let mut blocks = statement
                .query(params![start_id, self.seq.bounded_id(through)])
                .map_err(as_error)?;
            while let Some(block) = blocks.next().map_err(as_error)? {
                let block = block_meta(block)?;
                let extent = block.extent;
                let continues = if expected == first {
                    extent.start_ordinal <= expected
                } else {
                    extent.start_ordinal == expected
                };
                if extent.end_ordinal < expected && expected == first {
                    continue;
                }
                if !continues || extent.end_ordinal < expected {
                    return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
                }
                let oversized = match payload_limit {
                    Some(limit) => {
                        extent.start_ordinal == extent.end_ordinal && block.max_row_bytes > limit
                    }
                    None => false,
                };
                if oversized {
                    let kind = self.open_block_kind(block)?;
                    if visit(extent.start_ordinal, ScannedRow::Oversized { kind })?.is_break() {
                        return Ok(());
                    }
                    expected = extent.end_ordinal + 1;
                } else {
                    for (offset, row) in self.open_block_rows(block)?.into_iter().enumerate() {
                        let ordinal = extent.start_ordinal + offset as u64;
                        if ordinal < expected {
                            continue;
                        }
                        if ordinal > through {
                            return Ok(());
                        }
                        let row = match payload_limit {
                            Some(limit) if row.payload_json.len() as u64 > limit => {
                                ScannedRow::Oversized { kind: row.kind }
                            }
                            _ => ScannedRow::Full(row),
                        };
                        if visit(ordinal, row)?.is_break() {
                            return Ok(());
                        }
                        expected = ordinal + 1;
                    }
                }
                if expected > through {
                    return Ok(());
                }
            }
        }
        let mut statement = self
            .db
            .prepare_cached(TAIL_LIMITED_ASCENDING_SQL)
            .map_err(as_error)?;
        let mut rows = statement
            .query(params![
                payload_limit.map_or(i64::MAX, |limit| limit.min(i64::MAX as u64) as i64),
                self.seq.bounded_id(first),
                self.seq.bounded_id(through)
            ])
            .map_err(as_error)?;
        while let Some(row) = rows.next().map_err(as_error)? {
            let ordinal = ordinal_of_id(row.get(0).map_err(as_error)?);
            if ordinal != expected {
                return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
            }
            let scanned = match row.get::<_, Option<String>>(4).map_err(as_error)? {
                Some(payload_json) => ScannedRow::Full(BlockRow {
                    kind: row.get(1).map_err(as_error)?,
                    at: row.get(2).map_err(as_error)?,
                    client_message_id: row.get(3).map_err(as_error)?,
                    payload_json,
                }),
                None => ScannedRow::Oversized {
                    kind: row.get(1).map_err(as_error)?,
                },
            };
            if visit(ordinal, scanned)?.is_break() {
                return Ok(());
            }
            expected = ordinal + 1;
        }
        if expected <= through && expected <= self.last_ordinal()? {
            return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
        }
        Ok(())
    }

    pub(crate) fn descending(
        &self,
        before: u64,
        visit: &mut dyn FnMut(StoredLedgerRow) -> LedgerResult<ControlFlow<()>>,
    ) -> LedgerResult<()> {
        let Some(last) = before.checked_sub(1).filter(|&last| last >= 1) else {
            return Ok(());
        };
        let top = last.min(MAX_V4_ORDINAL).min(self.last_ordinal()?);
        let Some(mut expected) = Some(top).filter(|&top| top >= 1) else {
            return Ok(());
        };
        let mut emitted = false;
        {
            let mut statement = self
                .db
                .prepare_cached(TAIL_DESCENDING_SQL)
                .map_err(as_error)?;
            let mut rows = statement
                .query(params![self.seq.first_id(), self.seq.bounded_id(top)])
                .map_err(as_error)?;
            while let Some(row) = rows.next().map_err(as_error)? {
                let ordinal = ordinal_of_id(row.get(0).map_err(as_error)?);
                if ordinal != expected {
                    return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
                }
                if visit(self.stored(tail_row(row).map_err(as_error)?, ordinal))?.is_break() {
                    return Ok(());
                }
                emitted = true;
                expected -= 1;
                if expected == 0 {
                    return Ok(());
                }
            }
        }
        let mut statement = self
            .db
            .prepare_cached(BLOCK_DESCENDING_SQL)
            .map_err(as_error)?;
        let mut blocks = statement
            .query(params![self.seq.first_id(), self.seq.bounded_id(top)])
            .map_err(as_error)?;
        while let Some(block) = blocks.next().map_err(as_error)? {
            let block = block_meta(block)?;
            let extent = block.extent;
            let continues = if emitted {
                extent.end_ordinal == expected
            } else {
                extent.end_ordinal >= expected
            };
            if !continues || extent.start_ordinal > expected {
                return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
            }
            for (offset, row) in self.open_block_rows(block)?.into_iter().enumerate().rev() {
                let ordinal = extent.start_ordinal + offset as u64;
                if ordinal > expected {
                    continue;
                }
                if visit(self.stored(row, ordinal))?.is_break() {
                    return Ok(());
                }
                emitted = true;
                expected -= 1;
                if expected == 0 {
                    return Ok(());
                }
            }
        }
        Err(corrupt_storage(NONCONTIGUOUS_ROWS))
    }

    fn open_block_rows(&self, block: BlockMeta) -> LedgerResult<Vec<BlockRow>> {
        let payload: Vec<u8> = self
            .db
            .prepare_cached(BLOCK_PAYLOAD_SQL)
            .and_then(|mut statement| statement.query_row([block.id], |row| row.get(0)))
            .map_err(as_error)?;
        open_block(block.extent, &payload).map_err(undecodable)
    }

    fn open_block_kind(&self, block: BlockMeta) -> LedgerResult<String> {
        let payload = self
            .db
            .blob_open("main", "transcript_blocks", "payload_zstd", block.id, true)
            .map_err(as_error)?;
        let payload = BlockPayload {
            payload,
            view_id: self.view_id,
        };
        open_block_kind_from(block.extent, payload).map_err(|error| match error {
            BlockError::Read(error) => block_read_error(error),
            error => undecodable(error),
        })
    }

    fn stored(&self, row: BlockRow, ordinal: u64) -> StoredLedgerRow {
        StoredLedgerRow {
            view_id: self.view_id.into(),
            ordinal: Number(ordinal as f64),
            kind: row.kind,
            at: row.at,
            client_message_id: row.client_message_id,
            payload_json: row.payload_json,
        }
    }
}

struct BlockPayload<'a> {
    payload: Blob<'a>,
    view_id: &'a str,
}

impl io::Read for BlockPayload<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if test_fault::reach_blocking(fault_points::BLOCK_BLOB_READ, self.view_id) == Reached::Fail
        {
            return Err(io::Error::other(rusqlite::Error::SqliteFailure(
                ffi::Error::new(ffi::SQLITE_IOERR_READ),
                None,
            )));
        }
        io::Read::read(&mut self.payload, bytes)
    }
}

fn tail_row(row: &Row<'_>) -> rusqlite::Result<BlockRow> {
    Ok(BlockRow {
        kind: row.get(1)?,
        at: row.get(2)?,
        client_message_id: row.get(3)?,
        payload_json: row.get(4)?,
    })
}

fn block_meta(row: &Row<'_>) -> LedgerResult<BlockMeta> {
    let id: i64 = row.get(0).map_err(as_error)?;
    Ok(BlockMeta {
        id,
        extent: BlockExtent {
            start_ordinal: ordinal_of_id(id),
            end_ordinal: non_negative_integer(row.get(1).map_err(as_error)?, 1)
                .map_err(as_error)?,
            raw_bytes: non_negative_integer(row.get(2).map_err(as_error)?, 2).map_err(as_error)?,
        },
        max_row_bytes: non_negative_integer(row.get(3).map_err(as_error)?, 3).map_err(as_error)?,
    })
}

fn undecodable(cause: BlockError) -> Box<dyn std::error::Error> {
    Box::new(UndecodableLedgerRowError {
        cause: LedgerCodecError::Block(cause),
    })
}

fn block_read_error(error: io::Error) -> Box<dyn std::error::Error> {
    let error = if error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<rusqlite::Error>())
        .is_some_and(is_structural_sqlite_error)
    {
        match error.downcast::<rusqlite::Error>() {
            Ok(sqlite) => return as_error(sqlite),
            Err(error) => error,
        }
    } else {
        error
    };
    Box::new(BlockReadFailure(Arc::new(error)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        blocking_store::OpenFailure,
        errors::transcript_failure_metadata,
        migration::{FailureKind, MigrationFailure},
        sqlite_operations::{SqliteError, sqlite_code_name},
    };

    #[test]
    fn block_read_failures_keep_sqlites_structural_operational_and_low_disk_distinctions() {
        for (code, kind) in [
            (ffi::SQLITE_CORRUPT, FailureKind::SourceCorrupt),
            (ffi::SQLITE_CORRUPT_INDEX, FailureKind::SourceCorrupt),
            (ffi::SQLITE_NOTADB, FailureKind::SourceCorrupt),
            (ffi::SQLITE_IOERR_READ, FailureKind::Transient),
            (ffi::SQLITE_BUSY, FailureKind::Transient),
            (ffi::SQLITE_FULL, FailureKind::LowDisk),
        ] {
            let cause = block_read_error(io::Error::other(rusqlite::Error::SqliteFailure(
                ffi::Error::new(code),
                None,
            )));
            let structural = kind == FailureKind::SourceCorrupt;
            assert_eq!(cause.is::<SqliteError>(), structural, "{code}");
            assert_eq!(cause.is::<BlockReadFailure>(), !structural, "{code}");
            assert_eq!(MigrationFailure::from_source(cause.as_ref()).kind, kind);
            let metadata = transcript_failure_metadata(cause.as_ref());
            assert_eq!(metadata.name, "SQLiteError");
            assert_eq!(metadata.code, sqlite_code_name(code));
            let captured = OpenFailure::capture(cause).to_error();
            assert!(captured.is::<SqliteError>());
            let metadata = transcript_failure_metadata(captured.as_ref());
            assert_eq!(metadata.name, "SQLiteError");
            assert_eq!(metadata.code, sqlite_code_name(code));
        }
    }

    #[test]
    fn block_read_failures_keep_io_diagnostics_without_a_sqlite_error() {
        let cause = block_read_error(io::ErrorKind::TimedOut.into());
        assert_eq!(
            transcript_failure_metadata(cause.as_ref()).code,
            Some("ETIMEDOUT")
        );
        let captured = OpenFailure::capture(cause).to_error();
        assert_eq!(
            transcript_failure_metadata(captured.as_ref()).code,
            Some("ETIMEDOUT")
        );
        assert_eq!(
            captured.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::TimedOut
        );
    }
}
