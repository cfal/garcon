use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension};

use crate::{
    errors::LedgerError,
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
