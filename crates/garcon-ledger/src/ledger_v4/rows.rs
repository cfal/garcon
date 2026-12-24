use std::{io, ops::ControlFlow};

use garcon_base::panic_containment::test_fault::{self, Reached};
use garcon_js::Number;
use rusqlite::{Connection, OptionalExtension, Row, blob::Blob, ffi, params};

use crate::{
    blocks::{BlockDecoder, BlockError, BlockExtent, BlockRow, open_block_kind_from},
    codec::StoredLedgerRow,
    errors::{LedgerCodecError, UndecodableLedgerRowError},
    fault_points,
    sqlite_operations::{StorageError, is_structural_sqlite_error, non_negative_integer},
};

use super::{MAX_V4_ORDINAL, ViewSeq, corrupt_storage, ordinal_of_id, view_seq};

const TAIL_ROW_SQL: &str = "SELECT id, kind, at, client_message_id, payload_json
     FROM transcript_rows WHERE id = ?";
const TAIL_LIMITED_ASCENDING_SQL: &str = "SELECT id, kind, at, client_message_id,
       CASE WHEN payload_bytes <= ? THEN payload_json END
     FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id";
const TAIL_KIND_ASCENDING_SQL: &str = "SELECT id, kind, at, client_message_id,
       CASE WHEN kind = ? THEN payload_json END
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
const KIND_PEEK_BYTES: u64 = 8 * 1024;

pub(crate) enum EdgeRow {
    Stored(StoredLedgerRow),
    Oversized { ordinal: u64, kind: String },
}

enum AscendingPayload<'a> {
    All,
    Preview(u64),
    Kind(&'a str),
}

#[derive(Clone, Copy)]
struct BlockMeta {
    id: i64,
    extent: BlockExtent,
    max_row_bytes: u64,
}

pub(super) fn sealed_through(db: &Connection, seq: ViewSeq) -> Result<u64, StorageError> {
    let end = db
        .prepare_cached(
            "SELECT end_ordinal FROM transcript_blocks
             WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1",
        )
        .and_then(|mut statement| {
            statement
                .query_row(params![seq.first_id(), seq.last_id()], |row| {
                    non_negative_integer(row.get(0)?, 0)
                })
                .optional()
        })
        .map_err(StorageError::sqlite)?;
    Ok(end.unwrap_or(0))
}

pub(crate) struct ViewRows<'a> {
    db: &'a Connection,
    view_id: &'a str,
    seq: ViewSeq,
    decoder: &'a BlockDecoder,
}

pub(crate) struct ValidatedLayout {
    pub head: u64,
    pub tail_rows: u64,
    pub tail_bytes: u64,
}

impl<'a> ViewRows<'a> {
    pub(crate) fn open(
        db: &'a Connection,
        view_id: &'a str,
        decoder: &'a BlockDecoder,
    ) -> Result<Option<Self>, StorageError> {
        Ok(view_seq(db, view_id)?.map(|seq| Self {
            db,
            view_id,
            seq,
            decoder,
        }))
    }

    pub(crate) fn seq(&self) -> ViewSeq {
        self.seq
    }

    pub(crate) fn last_ordinal(&self) -> Result<u64, StorageError> {
        self.last_ordinal_after(self.sealed_through()?)
    }

    pub(crate) fn validated_last_ordinal(&self) -> Result<u64, StorageError> {
        Ok(self.validated_layout()?.head)
    }

    pub(crate) fn validated_layout(&self) -> Result<ValidatedLayout, StorageError> {
        let mut sealed = 0;
        let mut last_block = None;
        {
            let mut statement = self
                .db
                .prepare_cached(BLOCK_ASCENDING_SQL)
                .map_err(StorageError::sqlite)?;
            let mut blocks = statement
                .query(params![self.seq.first_id(), self.seq.last_id()])
                .map_err(StorageError::sqlite)?;
            while let Some(block) = blocks.next().map_err(StorageError::sqlite)? {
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
        let head = self.last_ordinal_after(sealed)?;
        let (tail_rows, tail_bytes) = super::tail_stats(self.db, self.seq)?;
        if head.checked_sub(sealed) != Some(tail_rows) {
            return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
        }
        Ok(ValidatedLayout {
            head,
            tail_rows,
            tail_bytes,
        })
    }

    fn last_ordinal_after(&self, sealed: u64) -> Result<u64, StorageError> {
        let Some(first) = self.tail_edge(TAIL_FIRST_SQL)? else {
            return Ok(sealed);
        };
        if ordinal_of_id(first) != sealed + 1 {
            return Err(corrupt_storage(NONCONTIGUOUS_ROWS));
        }
        Ok(self.tail_edge(TAIL_LAST_SQL)?.map_or(sealed, ordinal_of_id))
    }

    fn tail_edge(&self, sql: &str) -> Result<Option<i64>, StorageError> {
        self.db
            .prepare_cached(sql)
            .and_then(|mut statement| {
                statement
                    .query_row(params![self.seq.first_id(), self.seq.last_id()], |row| {
                        row.get::<_, i64>(0)
                    })
                    .optional()
            })
            .map_err(StorageError::sqlite)
    }

    pub(crate) fn sealed_through(&self) -> Result<u64, StorageError> {
        sealed_through(self.db, self.seq)
    }

    pub(crate) fn row(&self, ordinal: u64) -> Result<Option<StoredLedgerRow>, StorageError> {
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
            .map_err(StorageError::sqlite)?;
        if let Some(row) = tail {
            return Ok(Some(self.stored(row, ordinal)));
        }
        let mut statement = self
            .db
            .prepare_cached(BLOCK_AT_OR_BEFORE_SQL)
            .map_err(StorageError::sqlite)?;
        let mut blocks = statement
            .query(params![self.seq.first_id(), self.seq.bounded_id(ordinal)])
            .map_err(StorageError::sqlite)?;
        let Some(block) = blocks.next().map_err(StorageError::sqlite)? else {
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

    pub(crate) fn ascending<E: From<StorageError>>(
        &self,
        after: u64,
        through: u64,
        visit: &mut dyn FnMut(StoredLedgerRow) -> Result<ControlFlow<()>, E>,
    ) -> Result<(), E> {
        self.ascending_page_rows(after, through, &mut |row| {
            visit(row).map(|flow| flow.map_continue(|()| None))
        })
        .map(|_| ())
    }

    pub(crate) fn ascending_page_rows<E: From<StorageError>>(
        &self,
        after: u64,
        through: u64,
        visit: &mut dyn FnMut(StoredLedgerRow) -> Result<ControlFlow<(), Option<usize>>, E>,
    ) -> Result<bool, E> {
        self.scan_ascending(
            after,
            through,
            AscendingPayload::All,
            &mut |row| match row {
                EdgeRow::Stored(row) => visit(row),
                EdgeRow::Oversized { .. } => Ok(ControlFlow::Continue(None)),
            },
        )
    }

    pub(crate) fn ascending_kind<E: From<StorageError>>(
        &self,
        after: u64,
        through: u64,
        kind: &str,
        visit: &mut dyn FnMut(StoredLedgerRow) -> Result<(), E>,
    ) -> Result<(), E> {
        self.scan_ascending::<E>(after, through, AscendingPayload::Kind(kind), &mut |row| {
            if let EdgeRow::Stored(row) = row
                && row.kind == kind
            {
                visit(row)?;
            }
            Ok(ControlFlow::Continue(None))
        })
        .map(|_| ())
    }

    pub(crate) fn edge_rows<E: From<StorageError>>(
        &self,
        after: u64,
        through: u64,
        payload_limit: u64,
        visit: &mut dyn FnMut(EdgeRow) -> Result<(), E>,
    ) -> Result<(), E> {
        self.scan_ascending::<E>(
            after,
            through,
            AscendingPayload::Preview(payload_limit),
            &mut |row| {
                visit(row)?;
                Ok(ControlFlow::Continue(None))
            },
        )
        .map(|_| ())
    }

    fn scan_ascending<E: From<StorageError>>(
        &self,
        after: u64,
        through: u64,
        payload: AscendingPayload<'_>,
        visit: &mut dyn FnMut(EdgeRow) -> Result<ControlFlow<(), Option<usize>>, E>,
    ) -> Result<bool, E> {
        let (payload_limit, kind_filter) = match payload {
            AscendingPayload::All => (None, None),
            AscendingPayload::Preview(limit) => (Some(limit), None),
            AscendingPayload::Kind(kind) => (None, Some(kind)),
        };
        let peek_limit = payload_limit.or(kind_filter.map(|_| KIND_PEEK_BYTES));
        let through = through.min(MAX_V4_ORDINAL);
        let Some(first) = after.checked_add(1).filter(|&first| first <= through) else {
            return Ok(true);
        };
        let mut expected = first;
        let mut remaining_bytes = None;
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
            .map_err(StorageError::sqlite)?
            .unwrap_or_else(|| self.seq.bounded_id(first));
        {
            let mut statement = self
                .db
                .prepare_cached(BLOCK_ASCENDING_SQL)
                .map_err(StorageError::sqlite)?;
            let mut blocks = statement
                .query(params![start_id, self.seq.bounded_id(through)])
                .map_err(StorageError::sqlite)?;
            while let Some(block) = blocks.next().map_err(StorageError::sqlite)? {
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
                    return Err(corrupt_storage(NONCONTIGUOUS_ROWS).into());
                }
                if extent.start_ordinal == extent.end_ordinal
                    && remaining_bytes.is_some_and(|bytes| block.max_row_bytes > bytes as u64)
                {
                    return Ok(false);
                }
                let omitted_kind = if extent.start_ordinal == extent.end_ordinal
                    && peek_limit.is_some_and(|limit| block.max_row_bytes > limit)
                {
                    let kind = self.open_block_kind(block)?;
                    kind_filter
                        .is_none_or(|wanted| kind != wanted)
                        .then_some(kind)
                } else {
                    None
                };
                if let Some(kind) = omitted_kind {
                    if visit(EdgeRow::Oversized {
                        ordinal: extent.start_ordinal,
                        kind,
                    })?
                    .is_break()
                    {
                        return Ok(false);
                    }
                    expected = extent.end_ordinal + 1;
                } else {
                    for (offset, row) in self.open_block_rows(block)?.into_iter().enumerate() {
                        let ordinal = extent.start_ordinal + offset as u64;
                        if ordinal < expected {
                            continue;
                        }
                        if ordinal > through {
                            return Ok(true);
                        }
                        let row = match payload_limit {
                            Some(limit) if row.payload_json.len() as u64 > limit => {
                                EdgeRow::Oversized {
                                    ordinal,
                                    kind: row.kind,
                                }
                            }
                            _ => EdgeRow::Stored(self.stored(row, ordinal)),
                        };
                        let ControlFlow::Continue(remaining) = visit(row)? else {
                            return Ok(false);
                        };
                        remaining_bytes = remaining;
                        expected = ordinal + 1;
                    }
                }
                if expected > through {
                    return Ok(true);
                }
            }
        }
        let mut statement = self
            .db
            .prepare_cached(if kind_filter.is_some() {
                TAIL_KIND_ASCENDING_SQL
            } else {
                TAIL_LIMITED_ASCENDING_SQL
            })
            .map_err(StorageError::sqlite)?;
        let first_id = self.seq.bounded_id(first);
        let last_id = self.seq.bounded_id(through);
        let mut rows = match kind_filter {
            Some(kind) => statement.query(params![kind, first_id, last_id]),
            None => statement.query(params![
                payload_limit.map_or(i64::MAX, |limit| limit.min(i64::MAX as u64) as i64),
                first_id,
                last_id
            ]),
        }
        .map_err(StorageError::sqlite)?;
        while let Some(row) = rows.next().map_err(StorageError::sqlite)? {
            let ordinal = ordinal_of_id(row.get(0).map_err(StorageError::sqlite)?);
            if ordinal != expected {
                return Err(corrupt_storage(NONCONTIGUOUS_ROWS).into());
            }
            let scanned = match row
                .get::<_, Option<String>>(4)
                .map_err(StorageError::sqlite)?
            {
                Some(payload_json) => EdgeRow::Stored(self.stored(
                    BlockRow {
                        kind: row.get(1).map_err(StorageError::sqlite)?,
                        at: row.get(2).map_err(StorageError::sqlite)?,
                        client_message_id: row.get(3).map_err(StorageError::sqlite)?,
                        payload_json,
                    },
                    ordinal,
                )),
                None => EdgeRow::Oversized {
                    ordinal,
                    kind: row.get(1).map_err(StorageError::sqlite)?,
                },
            };
            if visit(scanned)?.is_break() {
                return Ok(false);
            }
            expected = ordinal + 1;
        }
        if expected <= through && expected <= self.last_ordinal()? {
            return Err(corrupt_storage(NONCONTIGUOUS_ROWS).into());
        }
        Ok(true)
    }

    pub(crate) fn descending<E: From<StorageError>>(
        &self,
        before: u64,
        visit: &mut dyn FnMut(StoredLedgerRow) -> Result<ControlFlow<()>, E>,
    ) -> Result<(), E> {
        let Some(last) = before.checked_sub(1).filter(|&last| last >= 1) else {
            return Ok(());
        };
        let top = last.min(MAX_V4_ORDINAL).min(self.last_ordinal()?);
        if top == 0 {
            return Ok(());
        }
        let mut expected = top;
        {
            let mut statement = self
                .db
                .prepare_cached(TAIL_DESCENDING_SQL)
                .map_err(StorageError::sqlite)?;
            let mut rows = statement
                .query(params![self.seq.first_id(), self.seq.bounded_id(top)])
                .map_err(StorageError::sqlite)?;
            while let Some(row) = rows.next().map_err(StorageError::sqlite)? {
                let ordinal = ordinal_of_id(row.get(0).map_err(StorageError::sqlite)?);
                if ordinal != expected {
                    return Err(corrupt_storage(NONCONTIGUOUS_ROWS).into());
                }
                if visit(self.stored(tail_row(row).map_err(StorageError::sqlite)?, ordinal))?
                    .is_break()
                {
                    return Ok(());
                }
                expected -= 1;
                if expected == 0 {
                    return Ok(());
                }
            }
        }
        let mut statement = self
            .db
            .prepare_cached(BLOCK_DESCENDING_SQL)
            .map_err(StorageError::sqlite)?;
        let mut blocks = statement
            .query(params![self.seq.first_id(), self.seq.bounded_id(top)])
            .map_err(StorageError::sqlite)?;
        while let Some(block) = blocks.next().map_err(StorageError::sqlite)? {
            let block = block_meta(block)?;
            let extent = block.extent;
            let continues = if expected != top {
                extent.end_ordinal == expected
            } else {
                extent.end_ordinal >= expected
            };
            if !continues || extent.start_ordinal > expected {
                return Err(corrupt_storage(NONCONTIGUOUS_ROWS).into());
            }
            for (offset, row) in self.open_block_rows(block)?.into_iter().enumerate().rev() {
                let ordinal = extent.start_ordinal + offset as u64;
                if ordinal > expected {
                    continue;
                }
                if visit(self.stored(row, ordinal))?.is_break() {
                    return Ok(());
                }
                expected -= 1;
                if expected == 0 {
                    return Ok(());
                }
            }
        }
        Err(corrupt_storage(NONCONTIGUOUS_ROWS).into())
    }

    fn open_block_rows(&self, block: BlockMeta) -> Result<Vec<BlockRow>, StorageError> {
        let payload: Vec<u8> = self
            .db
            .prepare_cached(BLOCK_PAYLOAD_SQL)
            .and_then(|mut statement| statement.query_row([block.id], |row| row.get(0)))
            .map_err(StorageError::sqlite)?;
        self.decoder
            .open(block.extent, &payload)
            .map_err(undecodable)
    }

    fn open_block_kind(&self, block: BlockMeta) -> Result<String, StorageError> {
        let payload = self
            .db
            .blob_open("main", "transcript_blocks", "payload_zstd", block.id, true)
            .map_err(StorageError::sqlite)?;
        let payload = BlockPayload {
            payload,
            db: self.db,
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
    db: &'a Connection,
}

impl io::Read for BlockPayload<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if test_fault::reach_blocking_with(fault_points::BLOCK_BLOB_READ, || {
            self.db.path().unwrap_or_default()
        }) == Reached::Fail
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

fn block_meta(row: &Row<'_>) -> Result<BlockMeta, StorageError> {
    let id: i64 = row.get(0).map_err(StorageError::sqlite)?;
    Ok(BlockMeta {
        id,
        extent: BlockExtent {
            start_ordinal: ordinal_of_id(id),
            end_ordinal: non_negative_integer(row.get(1).map_err(StorageError::sqlite)?, 1)
                .map_err(StorageError::sqlite)?,
            raw_bytes: non_negative_integer(row.get(2).map_err(StorageError::sqlite)?, 2)
                .map_err(StorageError::sqlite)?,
        },
        max_row_bytes: non_negative_integer(row.get(3).map_err(StorageError::sqlite)?, 3)
            .map_err(StorageError::sqlite)?,
    })
}

fn undecodable(cause: BlockError) -> StorageError {
    StorageError::Undecodable(UndecodableLedgerRowError {
        cause: LedgerCodecError::Block(cause),
    })
}

fn block_read_error(error: io::Error) -> StorageError {
    let error = if error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<rusqlite::Error>())
        .is_some_and(is_structural_sqlite_error)
    {
        match error.downcast::<rusqlite::Error>() {
            Ok(sqlite) => return StorageError::sqlite(sqlite),
            Err(error) => error,
        }
    } else {
        error
    };
    StorageError::BlockRead(error)
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::{
        blocking_store::OpenFailure,
        errors::{BlockReadFailure, transcript_failure_metadata},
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
            let cause: Box<dyn Error> = block_read_error(io::Error::other(
                rusqlite::Error::SqliteFailure(ffi::Error::new(code), None),
            ))
            .into();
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
        let cause: Box<dyn Error> = block_read_error(io::ErrorKind::TimedOut.into()).into();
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
