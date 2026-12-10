use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::directories::{LedgerFormat, ledger_file_path, resolve_ledger_file};

pub fn ledger_path(chat_directory: &Path) -> PathBuf {
    let directory = chat_directory.to_string_lossy();
    resolve_ledger_file(&directory)
        .map(|file| file.path)
        .unwrap_or_else(|_| ledger_file_path(&directory, LedgerFormat::V4))
        .into()
}

pub fn attach_tail_rows(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TEMP VIEW IF NOT EXISTS ledger_rows AS
         SELECT views.view_id AS view_id,
                tail.id & 4294967295 AS ordinal,
                tail.kind AS kind,
                tail.at AS at,
                tail.client_message_id AS client_message_id,
                tail.payload_json AS payload_json
         FROM main.transcript_rows AS tail
         JOIN main.transcript_views AS views ON views.view_seq = (tail.id >> 32)",
    )
}

pub fn row_count(db: &Connection, view_id: &str) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT
           (SELECT count(*) FROM transcript_rows WHERE (id >> 32) = views.view_seq)
           + (SELECT coalesce(sum(blocks.end_ordinal - (blocks.id & 4294967295) + 1), 0)
              FROM transcript_blocks AS blocks WHERE (blocks.id >> 32) = views.view_seq)
         FROM transcript_views AS views WHERE views.view_id = ?",
        [view_id],
        |row| row.get(0),
    )
}

pub fn tail_row_id(db: &Connection, view_id: &str, ordinal: u64) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT (view_seq << 32) | ? FROM transcript_views WHERE view_id = ?",
        rusqlite::params![ordinal as i64, view_id],
        |row| row.get(0),
    )
}
