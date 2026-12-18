use rusqlite::{OptionalExtension, params};

use crate::{
    codec::decode_stored_ledger_row,
    connection_entry::LedgerDatabase,
    contracts::{LedgerRow, TranscriptView},
    directories::LedgerFormat,
    ledger_v4::{corrupt_storage, current_session_ordinal, lookup_row},
    sqlite_operations::{StorageError, bind_ordinal, read_stored_row},
};

pub(crate) const SESSION_INDEX_SQL: &str = "
  CREATE INDEX transcript_session_rows ON transcript_rows (view_id, ordinal)
  WHERE kind = 'session'
";

pub(crate) const CURRENT_SESSION_QUERY_SQL: &str = "
  SELECT view_id, ordinal, kind, at, client_message_id, payload_json
  FROM transcript_rows INDEXED BY transcript_session_rows
  WHERE view_id = ? AND ordinal >= ? AND kind = 'session'
  ORDER BY ordinal DESC LIMIT 1
";

pub(crate) fn find_current_session(
    database: LedgerDatabase<'_>,
    view: &TranscriptView,
) -> Result<Option<LedgerRow>, StorageError> {
    let db = database.db;
    let row = if database.format == LedgerFormat::V4 {
        lookup_row(database, view.view_id.as_str(), |seq| {
            current_session_ordinal(db, seq, view.content_start_ordinal)
        })?
    } else {
        find_legacy_session(database, view)?
    };
    if row.as_ref().is_some_and(|row| row.kind != "session") {
        return Err(corrupt_storage(
            "Transcript session lookup names a non-session row",
        ));
    }
    row.as_ref()
        .map(decode_stored_ledger_row)
        .transpose()
        .map_err(StorageError::Undecodable)
}

fn find_legacy_session(
    database: LedgerDatabase<'_>,
    view: &TranscriptView,
) -> Result<Option<crate::codec::StoredLedgerRow>, StorageError> {
    database
        .db
        .prepare_cached(CURRENT_SESSION_QUERY_SQL)
        .map_err(StorageError::sqlite)?
        .query_row(
            params![
                view.view_id.as_str(),
                bind_ordinal(view.content_start_ordinal)
            ],
            read_stored_row,
        )
        .optional()
        .map_err(StorageError::sqlite)
}
