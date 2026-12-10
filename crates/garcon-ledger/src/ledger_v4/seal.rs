use std::{path::Path, time::Duration};

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    blocks::{BlockEncoder, BlockRow, BlockRowRef, plan_blocks},
    errors::LedgerError,
    sqlite_operations::{LedgerResult, as_error, non_negative_integer},
};

use super::{ViewSeq, WAL_TRUNCATE_BYTES, corrupt_storage, ordinal_of_id};

const DELETE_TAIL_ROWS: i64 = 2000;
const DELETE_BLOCKS: i64 = 32;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SealSummary {
    pub blocks: usize,
    pub rows: usize,
}

pub(crate) fn seal_complete_blocks(
    db: &Connection,
    seq: ViewSeq,
    encoder: &mut BlockEncoder,
    max_blocks: usize,
) -> LedgerResult<SealSummary> {
    let tail = db
        .prepare_cached(
            "SELECT id, payload_bytes FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id",
        )
        .and_then(|mut statement| {
            statement
                .query_map(params![seq.first_id(), seq.last_id()], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        non_negative_integer(row.get(1)?, 1)? as usize,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(as_error)?;
    if tail.is_empty() {
        return Ok(SealSummary::default());
    }
    let sealed_through = db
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
        .map_err(as_error)?
        .unwrap_or(0);
    for (index, (id, _)) in tail.iter().enumerate() {
        if ordinal_of_id(*id) != sealed_through + 1 + index as u64 {
            return Err(corrupt_storage(
                "Transcript tail rows do not continue the sealed blocks",
            ));
        }
    }
    let sizes: Vec<usize> = tail.iter().map(|(_, bytes)| *bytes).collect();
    let plan = plan_blocks(&sizes);
    let mut summary = SealSummary::default();
    let mut start = 0;
    for rows in plan.block_rows.into_iter().take(max_blocks) {
        let (Some(&(first_id, _)), Some(&(last_id, _))) =
            (tail.get(start), tail.get(start + rows - 1))
        else {
            break;
        };
        let group = db
            .prepare_cached(
                "SELECT kind, at, client_message_id, payload_json
                 FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![first_id, last_id], |row| {
                        Ok(BlockRow {
                            kind: row.get(0)?,
                            at: row.get(1)?,
                            client_message_id: row.get(2)?,
                            payload_json: row.get(3)?,
                        })
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(as_error)?;
        if group.len() != rows {
            return Err(corrupt_storage(
                "Transcript tail rows changed while sealing",
            ));
        }
        let borrowed: Vec<BlockRowRef<'_>> = group.iter().map(BlockRow::borrowed).collect();
        let sealed = encoder
            .seal(ordinal_of_id(first_id), &borrowed)
            .map_err(|error| {
                LedgerError::Ledger(format!("Transcript block was not sealed: {error}"))
            })?;
        db.prepare_cached(
            "INSERT INTO transcript_blocks(id, end_ordinal, raw_bytes, max_row_bytes, payload_zstd)
             VALUES (?, ?, ?, ?, ?)",
        )
        .and_then(|mut statement| {
            statement.execute(params![
                first_id,
                sealed.extent.end_ordinal as i64,
                sealed.extent.raw_bytes as i64,
                sealed.max_row_bytes as i64,
                sealed.payload_zstd,
            ])
        })
        .map_err(as_error)?;
        db.prepare_cached("DELETE FROM transcript_rows WHERE id BETWEEN ? AND ?")
            .and_then(|mut statement| statement.execute(params![first_id, last_id]))
            .map_err(as_error)?;
        summary.blocks += 1;
        summary.rows += rows;
        start += rows;
    }
    Ok(summary)
}

pub(crate) fn delete_view_storage_batch(db: &Connection, seq: ViewSeq) -> LedgerResult<bool> {
    let rows = db
        .prepare_cached(
            "DELETE FROM transcript_rows WHERE id IN (
               SELECT id FROM transcript_rows WHERE id BETWEEN ? AND ? ORDER BY id LIMIT ?
             )",
        )
        .and_then(|mut statement| {
            statement.execute(params![seq.first_id(), seq.last_id(), DELETE_TAIL_ROWS])
        })
        .map_err(as_error)?;
    let blocks = db
        .prepare_cached(
            "DELETE FROM transcript_blocks WHERE id IN (
               SELECT id FROM transcript_blocks WHERE id BETWEEN ? AND ? ORDER BY id LIMIT ?
             )",
        )
        .and_then(|mut statement| {
            statement.execute(params![seq.first_id(), seq.last_id(), DELETE_BLOCKS])
        })
        .map_err(as_error)?;
    Ok((rows as i64) < DELETE_TAIL_ROWS && (blocks as i64) < DELETE_BLOCKS)
}

pub(crate) fn tail_stats(db: &Connection, seq: ViewSeq) -> LedgerResult<(u64, u64)> {
    db.prepare_cached(
        "SELECT count(*), coalesce(sum(payload_bytes), 0) FROM transcript_rows
         WHERE id BETWEEN ? AND ?",
    )
    .and_then(|mut statement| {
        statement.query_row(params![seq.first_id(), seq.last_id()], |row| {
            Ok((
                non_negative_integer(row.get(0)?, 0)?,
                non_negative_integer(row.get(1)?, 1)?,
            ))
        })
    })
    .map_err(as_error)
}

pub(crate) fn freelist_pages(db: &Connection) -> LedgerResult<u64> {
    db.query_row("PRAGMA freelist_count", [], |row| {
        non_negative_integer(row.get(0)?, 0)
    })
    .map_err(as_error)
}

pub(crate) fn truncate_large_wal(db: &Connection, ledger: &Path) -> LedgerResult<bool> {
    let mut wal = ledger.as_os_str().to_owned();
    wal.push("-wal");
    if std::fs::metadata(&wal).map_or(0, |metadata| metadata.len()) <= WAL_TRUNCATE_BYTES {
        return Ok(false);
    }
    db.busy_timeout(Duration::ZERO).map_err(as_error)?;
    let busy: i64 = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
        .map_err(as_error)?;
    Ok(busy == 0)
}

pub(crate) fn incremental_vacuum(db: &Connection, pages: u64) -> LedgerResult<()> {
    let mut statement = db
        .prepare(&format!("PRAGMA incremental_vacuum({pages})"))
        .map_err(as_error)?;
    let mut freed = statement.query([]).map_err(as_error)?;
    while freed.next().map_err(as_error)?.is_some() {}
    Ok(())
}
