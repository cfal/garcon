use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension};

use crate::{
    errors::LedgerError,
    sqlite_operations::{LedgerResult, as_error, run_transaction},
};

pub const LEDGER_V4_SCHEMA_VERSION: i64 = 4;

const CREATE_SCHEMA_SQL: &str = "
      CREATE TABLE transcript_views (
        view_seq                       INTEGER PRIMARY KEY AUTOINCREMENT,
        view_id                        TEXT NOT NULL UNIQUE,
        status                         TEXT NOT NULL CHECK (status IN ('current', 'staging')),
        created_at                     TEXT NOT NULL,
        content_start_ordinal          INTEGER NOT NULL,
        last_provider_activity_ordinal INTEGER,
        last_provider_activity_at      TEXT
      ) STRICT;

      CREATE UNIQUE INDEX transcript_one_current
        ON transcript_views(status)
        WHERE status = 'current';

      CREATE TABLE transcript_rows (
        id                INTEGER PRIMARY KEY,
        kind              TEXT NOT NULL,
        at                TEXT NOT NULL,
        client_message_id TEXT,
        payload_bytes     INTEGER NOT NULL,
        payload_json      TEXT NOT NULL
      ) STRICT;

      CREATE TABLE transcript_blocks (
        id            INTEGER PRIMARY KEY,
        end_ordinal   INTEGER NOT NULL,
        raw_bytes     INTEGER NOT NULL,
        max_row_bytes INTEGER NOT NULL,
        payload_zstd  BLOB NOT NULL
      ) STRICT;

      CREATE TABLE transcript_submissions (
        view_seq          INTEGER NOT NULL
                          REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
        ordinal           INTEGER NOT NULL,
        client_message_id TEXT NOT NULL,
        PRIMARY KEY (view_seq, ordinal)
      ) WITHOUT ROWID, STRICT;

      CREATE UNIQUE INDEX transcript_submission
        ON transcript_submissions(view_seq, client_message_id);

      CREATE TABLE transcript_sessions (
        view_seq INTEGER NOT NULL
                 REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
        ordinal  INTEGER NOT NULL,
        PRIMARY KEY (view_seq, ordinal)
      ) WITHOUT ROWID, STRICT;

      CREATE TABLE transcript_ticket_outcomes (
        view_seq        INTEGER NOT NULL
                        REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
        request_view_id TEXT NOT NULL,
        request_ordinal INTEGER NOT NULL,
        ordinal         INTEGER NOT NULL,
        PRIMARY KEY (view_seq, request_view_id, request_ordinal, ordinal)
      ) WITHOUT ROWID, STRICT;

      CREATE TABLE transcript_preamble_boundaries (
        view_seq           INTEGER NOT NULL
                           REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
        boundary_kind      TEXT NOT NULL,
        ownership_epoch    TEXT NOT NULL,
        ordinal            INTEGER NOT NULL,
        selection_revision INTEGER,
        PRIMARY KEY (view_seq, boundary_kind, ownership_epoch, ordinal)
      ) WITHOUT ROWID, STRICT;

      CREATE TABLE transcript_activity_markers (
        view_seq INTEGER NOT NULL
                 REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
        ordinal  INTEGER NOT NULL,
        outcome  TEXT CHECK (outcome IN ('finished', 'failed', 'interrupted')),
        PRIMARY KEY (view_seq, ordinal)
      ) WITHOUT ROWID, STRICT;

      CREATE TABLE ledger_migration_receipt (
        singleton             INTEGER PRIMARY KEY CHECK (singleton = 1),
        view_id               TEXT NOT NULL,
        content_start_ordinal INTEGER NOT NULL,
        row_count             INTEGER NOT NULL,
        rows_sha256           TEXT NOT NULL,
        migrated_at           TEXT NOT NULL
      ) STRICT;

      CREATE TRIGGER transcript_view_storage_cleanup
        AFTER DELETE ON transcript_views
      BEGIN
        DELETE FROM transcript_rows
          WHERE id BETWEEN (old.view_seq << 32) AND ((old.view_seq << 32) | 4294967295);
        DELETE FROM transcript_blocks
          WHERE id BETWEEN (old.view_seq << 32) AND ((old.view_seq << 32) | 4294967295);
      END;
    ";

const REQUIRED_TABLES: [&str; 8] = [
    "transcript_views",
    "transcript_rows",
    "transcript_blocks",
    "transcript_submissions",
    "transcript_sessions",
    "transcript_ticket_outcomes",
    "transcript_preamble_boundaries",
    "transcript_activity_markers",
];

pub fn prepare_new_file(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("PRAGMA page_size = 4096; PRAGMA auto_vacuum = INCREMENTAL")
}

pub fn create_schema(db: &Connection) -> LedgerResult<()> {
    run_transaction(db, || {
        db.execute_batch(CREATE_SCHEMA_SQL).map_err(as_error)?;
        db.execute_batch("PRAGMA user_version = 4")
            .map_err(as_error)
    })
}

pub fn check_schema(db: &Connection) -> LedgerResult<()> {
    let version = db
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .optional()
        .map_err(as_error)?
        .unwrap_or(0);
    if version != LEDGER_V4_SCHEMA_VERSION {
        return Err(LedgerError::Schema(format!(
            "Unsupported transcript ledger schema version {version}"
        ))
        .into());
    }
    let mut required: HashSet<&str> = REQUIRED_TABLES.into_iter().collect();
    let mut statement = db
        .prepare_cached("SELECT name FROM sqlite_master WHERE type = 'table'")
        .map_err(as_error)?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(as_error)?;
    for name in names {
        required.remove(name.map_err(as_error)?.as_str());
    }
    if !required.is_empty() {
        return Err(LedgerError::Schema("Transcript ledger schema is incomplete".into()).into());
    }
    Ok(())
}
