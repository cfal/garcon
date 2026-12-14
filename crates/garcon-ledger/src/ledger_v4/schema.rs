use rusqlite::Connection;

use crate::{
    connection_setup::check_schema_tables,
    sqlite_operations::{LedgerResult, as_error, run_transaction},
};

pub const LEDGER_V4_SCHEMA_VERSION: i64 = 4;

const CREATE_SCHEMA_SQL: &str = include_str!("schema.sql");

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
    .map_err(Into::into)
}

pub fn check_schema(db: &Connection) -> LedgerResult<()> {
    check_schema_tables(
        db,
        LEDGER_V4_SCHEMA_VERSION..=LEDGER_V4_SCHEMA_VERSION,
        REQUIRED_TABLES,
        "SELECT name FROM sqlite_master WHERE type = 'table'",
    )
    .map(drop)
}
