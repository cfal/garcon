use std::ops::ControlFlow;

use garcon_js::Number;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    blocks::{BlockExtent, BlockRow, open_block},
    codec::StoredLedgerRow,
    errors::{LedgerCodecError, UndecodableLedgerRowError},
    sqlite_operations::{LedgerResult, as_error, non_negative_integer},
};

use super::{MAX_V4_ORDINAL, ViewSeq, corrupt_storage, ordinal_of_id, view_seq};

const TAIL_ROW_SQL: &str = "SELECT id, kind, at, client_message_id, payload_json
     FROM transcript_rows WHERE id = ?";
const TAIL_ASCENDING_SQL: &str = "SELECT id, kind, at, client_message_id, payload_json
     FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id";
const TAIL_DESCENDING_SQL: &str = "SELECT id, kind, at, client_message_id, payload_json
     FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id DESC";
const BLOCK_AT_OR_BEFORE_SQL: &str = "SELECT id, end_ordinal, raw_bytes, payload_zstd
     FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1";
const BLOCK_ASCENDING_SQL: &str = "SELECT id, end_ordinal, raw_bytes, payload_zstd
     FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id";
const BLOCK_DESCENDING_SQL: &str = "SELECT id, end_ordinal, raw_bytes, payload_zstd
     FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id DESC";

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
        let tail = self
            .db
            .prepare_cached(
                "SELECT id FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1",
            )
            .and_then(|mut statement| {
                statement
                    .query_row(params![self.seq.first_id(), self.seq.last_id()], |row| {
                        row.get::<_, i64>(0)
                    })
                    .optional()
            })
            .map_err(as_error)?;
        if let Some(id) = tail {
            return Ok(ordinal_of_id(id));
        }
        self.sealed_through()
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
        let extent = block_extent(block)?;
        if extent.end_ordinal < ordinal {
            return Ok(None);
        }
        let row = open_block_row(block, extent)?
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
        let through = through.min(MAX_V4_ORDINAL);
        let Some(mut next) = after.checked_add(1).filter(|&first| first <= through) else {
            return Ok(());
        };
        let start_id = self
            .db
            .prepare_cached(
                "SELECT id FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id DESC LIMIT 1",
            )
            .and_then(|mut statement| {
                statement
                    .query_row(params![self.seq.first_id(), self.seq.bounded_id(next)], |row| {
                        row.get::<_, i64>(0)
                    })
                    .optional()
            })
            .map_err(as_error)?
            .unwrap_or_else(|| self.seq.bounded_id(next));
        {
            let mut statement = self
                .db
                .prepare_cached(BLOCK_ASCENDING_SQL)
                .map_err(as_error)?;
            let mut blocks = statement
                .query(params![start_id, self.seq.bounded_id(through)])
                .map_err(as_error)?;
            while let Some(block) = blocks.next().map_err(as_error)? {
                let extent = block_extent(block)?;
                if extent.end_ordinal < next {
                    continue;
                }
                if extent.start_ordinal > next {
                    return Err(corrupt_storage(
                        "Transcript blocks do not cover a contiguous ordinal range",
                    ));
                }
                for (offset, row) in open_block_row(block, extent)?.into_iter().enumerate() {
                    let ordinal = extent.start_ordinal + offset as u64;
                    if ordinal < next {
                        continue;
                    }
                    if ordinal > through {
                        return Ok(());
                    }
                    if visit(self.stored(row, ordinal))?.is_break() {
                        return Ok(());
                    }
                    next = ordinal + 1;
                }
                if next > through {
                    return Ok(());
                }
            }
        }
        let mut statement = self
            .db
            .prepare_cached(TAIL_ASCENDING_SQL)
            .map_err(as_error)?;
        let mut rows = statement
            .query(params![
                self.seq.bounded_id(next),
                self.seq.bounded_id(through)
            ])
            .map_err(as_error)?;
        while let Some(row) = rows.next().map_err(as_error)? {
            let ordinal = ordinal_of_id(row.get(0).map_err(as_error)?);
            if visit(self.stored(tail_row(row).map_err(as_error)?, ordinal))?.is_break() {
                return Ok(());
            }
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
        let last_id = self.seq.bounded_id(last);
        {
            let mut statement = self
                .db
                .prepare_cached(TAIL_DESCENDING_SQL)
                .map_err(as_error)?;
            let mut rows = statement
                .query(params![self.seq.first_id(), last_id])
                .map_err(as_error)?;
            while let Some(row) = rows.next().map_err(as_error)? {
                let ordinal = ordinal_of_id(row.get(0).map_err(as_error)?);
                if visit(self.stored(tail_row(row).map_err(as_error)?, ordinal))?.is_break() {
                    return Ok(());
                }
            }
        }
        let mut statement = self
            .db
            .prepare_cached(BLOCK_DESCENDING_SQL)
            .map_err(as_error)?;
        let mut blocks = statement
            .query(params![self.seq.first_id(), last_id])
            .map_err(as_error)?;
        while let Some(block) = blocks.next().map_err(as_error)? {
            let extent = block_extent(block)?;
            for (offset, row) in open_block_row(block, extent)?.into_iter().enumerate().rev() {
                let ordinal = extent.start_ordinal + offset as u64;
                if ordinal > last {
                    continue;
                }
                if visit(self.stored(row, ordinal))?.is_break() {
                    return Ok(());
                }
            }
        }
        Ok(())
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

fn tail_row(row: &Row<'_>) -> rusqlite::Result<BlockRow> {
    Ok(BlockRow {
        kind: row.get(1)?,
        at: row.get(2)?,
        client_message_id: row.get(3)?,
        payload_json: row.get(4)?,
    })
}

fn block_extent(row: &Row<'_>) -> LedgerResult<BlockExtent> {
    let id: i64 = row.get(0).map_err(as_error)?;
    Ok(BlockExtent {
        start_ordinal: ordinal_of_id(id),
        end_ordinal: non_negative_integer(row.get(1).map_err(as_error)?, 1).map_err(as_error)?,
        raw_bytes: non_negative_integer(row.get(2).map_err(as_error)?, 2).map_err(as_error)?,
    })
}

fn open_block_row(row: &Row<'_>, extent: BlockExtent) -> LedgerResult<Vec<BlockRow>> {
    let payload = row
        .get_ref(3)
        .map_err(as_error)?
        .as_blob()
        .map_err(as_error)?;
    open_block(extent, payload).map_err(|cause| {
        Box::new(UndecodableLedgerRowError {
            cause: LedgerCodecError::Block(cause),
        }) as Box<dyn std::error::Error>
    })
}
