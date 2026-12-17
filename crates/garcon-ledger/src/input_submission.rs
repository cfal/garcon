use garcon_contract::{agent_execution::AgentAttachment, chat_types::UserMessage};
use rusqlite::{OptionalExtension, params};

use crate::{
    codec::{decode_stored_ledger_row, submission_fingerprint},
    connection_entry::LedgerDatabase,
    contracts::{LedgerRow, LedgerRowData, LedgerUserInputDetail, TranscriptViewId},
    directories::LedgerFormat,
    errors::LedgerError,
    ledger_v4::{corrupt_storage, lookup_row, submission_ordinal},
    sqlite_operations::{StorageError, read_stored_row, run_query},
};

pub fn input_detail(
    message: UserMessage,
    attachments: Vec<AgentAttachment>,
    client_message_id: Option<String>,
    steer: bool,
) -> LedgerUserInputDetail {
    LedgerUserInputDetail {
        client_message_id,
        message,
        attachments,
        steer,
        preamble_boundary: None,
        preamble_prefix_receipt: None,
    }
}

pub fn read_submission(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    client_message_id: &str,
) -> Result<Option<LedgerRow>, StorageError> {
    run_query(database.db, |db| -> Result<_, StorageError> {
        let stored = if database.format == LedgerFormat::V4 {
            lookup_row(database, view_id.as_str(), |seq| {
                submission_ordinal(db, seq, client_message_id)
            })?
        } else {
            db.prepare_cached(
                "
      SELECT view_id, ordinal, kind, at, client_message_id, payload_json
      FROM transcript_rows
      WHERE view_id = ? AND client_message_id = ?
    ",
            )
            .map_err(StorageError::sqlite)?
            .query_row(
                params![view_id.as_str(), client_message_id],
                read_stored_row,
            )
            .optional()
            .map_err(StorageError::sqlite)?
        };
        if let Some(row) = &stored
            && row.client_message_id.as_deref() != Some(client_message_id)
        {
            return Err(corrupt_storage(
                "Transcript submission lookup names a different client message",
            ));
        }
        Ok(stored.as_ref().map(decode_stored_ledger_row).transpose()?)
    })
    .map_err(Into::into)
}

pub fn matching_input_submission(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    detail: &LedgerUserInputDetail,
) -> Result<Option<LedgerRow>, StorageError> {
    let Some(id) = detail
        .client_message_id
        .as_deref()
        .filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    let Some(existing) = read_submission(database, view_id, id)? else {
        return Ok(None);
    };
    if let LedgerRowData::UserInput {
        detail: existing_detail,
    } = &existing.data
        && submission_fingerprint(existing_detail)? == submission_fingerprint(detail)?
    {
        Ok(Some(existing))
    } else {
        Err(LedgerError::SubmissionConflict {
            client_message_id: id.into(),
        }
        .into())
    }
}
