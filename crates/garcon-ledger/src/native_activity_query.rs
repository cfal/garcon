use rusqlite::{OptionalExtension, params};

use crate::{
    connection_entry::LedgerDatabase,
    contracts::{NativeActivityProviderWatermark, TranscriptViewId},
    directories::LedgerFormat,
    ledger_v4::{provider_activity_watermark, view_seq},
    sqlite_operations::{LedgerResult, bind_ordinal, non_negative_integer, run_query},
};

pub(crate) fn read_provider_activity_watermark(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    content_start_ordinal: u64,
) -> LedgerResult<Option<NativeActivityProviderWatermark>> {
    let db = database.db;
    if database.format == LedgerFormat::V4 {
        return match view_seq(db, view_id.as_str())? {
            Some(seq) => {
                provider_activity_watermark(db, seq, content_start_ordinal).map_err(Into::into)
            }
            None => Ok(None),
        };
    }
    run_query(db, |db| {
        db.prepare_cached(
            "
    SELECT ordinal, at
    FROM transcript_rows
    WHERE view_id = ? AND ordinal >= ? AND (
      kind IN (
        'provider-row',
        'session',
        'permission-requested',
        'permission-cancelled',
        'permission-expired'
      )
      OR (
        kind = 'run-ended'
        AND json_extract(payload_json, '$.value.origin') = 'provider'
      )
      OR (
        kind = 'user-input'
        AND client_message_id IS NULL
      )
      OR (
        kind = 'notice'
        AND (
          json_extract(payload_json, '$.value.detail.type') IN (
            'chat-id-request',
            'script-request',
            'chat-id-disclosure',
            'inter-agent-send-request',
            'agent-start-request',
            'agent-resume-request',
            'agent-stop-request',
            'agent-schedule-request',
            'ticket-command-request',
            'garcon-command-rejection-input',
            'inter-agent-message-received'
          )
          OR (
            json_extract(payload_json, '$.value.detail.type') IN (
              'agent-start-outcome', 'agent-resume-outcome', 'agent-schedule-outcome',
              'ticket-command-outcome', 'script-outcome', 'script-update'
            )
            AND json_type(payload_json, '$.value.detail.nativeResultInput') = 'true'
          )
          OR (
            json_extract(payload_json, '$.value.detail.type') = 'chat-id-discovery-failure'
            AND json_extract(payload_json, '$.value.detail.reason') = 'disabled'
          )
        )
      )
    )
    ORDER BY ordinal DESC LIMIT 1
  ",
        )?
        .query_row(
            params![view_id.as_str(), bind_ordinal(content_start_ordinal)],
            |row| {
                Ok(NativeActivityProviderWatermark {
                    ordinal: non_negative_integer(row.get(0)?, 0)?,
                    at: row.get(1)?,
                })
            },
        )
        .optional()
    })
    .map_err(Into::into)
}
