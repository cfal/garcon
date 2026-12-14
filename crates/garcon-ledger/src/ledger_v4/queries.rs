use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    contracts::NativeActivityProviderWatermark,
    sqlite_operations::{StorageError, non_negative_integer, run_query},
};

use super::{MAX_V4_ORDINAL, PreambleBoundaryKey, ViewSeq, corrupt_storage};

pub(crate) fn current_session_ordinal(
    db: &Connection,
    seq: ViewSeq,
    content_start_ordinal: u64,
) -> Result<Option<u64>, StorageError> {
    optional_ordinal(
        db,
        "SELECT ordinal FROM transcript_sessions
         WHERE view_seq = ? AND ordinal >= ? ORDER BY ordinal DESC LIMIT 1",
        params![
            seq.value(),
            content_start_ordinal.min(i64::MAX as u64) as i64
        ],
    )
}

pub(crate) fn submission_ordinal(
    db: &Connection,
    seq: ViewSeq,
    client_message_id: &str,
) -> Result<Option<u64>, StorageError> {
    optional_ordinal(
        db,
        "SELECT ordinal FROM transcript_submissions
         WHERE view_seq = ? AND client_message_id = ?",
        params![seq.value(), client_message_id],
    )
}

pub const CURRENT_VIEW_HEAD_SQL: &str = "SELECT views.view_id, views.content_start_ordinal, max(
       COALESCE((SELECT tail.id & 4294967295 FROM transcript_rows AS tail
         WHERE tail.id BETWEEN (views.view_seq << 32) + 1 AND ((views.view_seq << 32) | 4294967295)
         ORDER BY tail.id DESC LIMIT 1), 0),
       COALESCE((SELECT blocks.end_ordinal FROM transcript_blocks AS blocks
         WHERE blocks.id BETWEEN (views.view_seq << 32) + 1 AND ((views.view_seq << 32) | 4294967295)
         ORDER BY blocks.id DESC LIMIT 1), 0))
     FROM transcript_views AS views WHERE views.status = 'current'";

pub const TICKET_OUTCOME_LOOKUP_SQL: &str = "SELECT ordinal FROM transcript_ticket_outcomes
     WHERE view_seq = ? AND request_view_id = ? AND request_ordinal = ?
     ORDER BY ordinal ASC LIMIT 1";

pub(crate) fn ticket_outcome_ordinal(
    db: &Connection,
    seq: ViewSeq,
    request_view_id: &str,
    request_ordinal: u64,
) -> Result<Option<u64>, StorageError> {
    let Ok(request_ordinal) = i64::try_from(request_ordinal) else {
        return Ok(None);
    };
    optional_ordinal(
        db,
        TICKET_OUTCOME_LOOKUP_SQL,
        params![seq.value(), request_view_id, request_ordinal],
    )
}

pub(crate) fn preamble_boundary_ordinal(
    db: &Connection,
    seq: ViewSeq,
    key: PreambleBoundaryKey<'_>,
) -> Result<Option<u64>, StorageError> {
    match key.selection_revision {
        Some(revision) => {
            let Ok(revision) = i64::try_from(revision) else {
                return Ok(None);
            };
            optional_ordinal(
                db,
                "SELECT ordinal FROM transcript_preamble_boundaries
                 WHERE view_seq = ? AND boundary_kind = ? AND ownership_epoch = ?
                   AND selection_revision = ?
                 LIMIT 1",
                params![seq.value(), key.kind, key.ownership_epoch, revision],
            )
        }
        None => optional_ordinal(
            db,
            "SELECT ordinal FROM transcript_preamble_boundaries
             WHERE view_seq = ? AND boundary_kind = ? AND ownership_epoch = ?
             LIMIT 1",
            params![seq.value(), key.kind, key.ownership_epoch],
        ),
    }
}

pub(crate) fn provider_activity_watermark(
    db: &Connection,
    seq: ViewSeq,
    content_start_ordinal: u64,
) -> Result<Option<NativeActivityProviderWatermark>, StorageError> {
    let watermark = run_query(db, |db| {
        db.prepare_cached(
            "SELECT last_provider_activity_ordinal, last_provider_activity_at
             FROM transcript_views WHERE view_seq = ?",
        )?
        .query_row([seq.value()], |row| {
            Ok((
                row.get::<_, Option<i64>>(0)?,
                row.get::<_, Option<String>>(1)?,
            ))
        })
        .optional()
    })?;
    match watermark {
        None | Some((None, None)) => Ok(None),
        Some((Some(ordinal), Some(at))) if (1..=MAX_V4_ORDINAL as i64).contains(&ordinal) => {
            let ordinal = ordinal as u64;
            Ok((ordinal >= content_start_ordinal)
                .then_some(NativeActivityProviderWatermark { ordinal, at }))
        }
        _ => Err(corrupt_storage("Invalid provider activity watermark")),
    }
}

fn optional_ordinal(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<Option<u64>, StorageError> {
    run_query(db, |db| {
        db.prepare_cached(sql)?
            .query_row(args, |row| non_negative_integer(row.get(0)?, 0))
            .optional()
    })
    .map_err(Into::into)
}
