use std::{error::Error, fmt, rc::Rc};

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_js::Number;
use rusqlite::{Connection, Row, ffi};

use crate::{
    codec::StoredLedgerRow,
    connection_entry::LedgerDatabase,
    directories::LedgerFormat,
    ledger_v4::ViewRows,
    write_timings::{LedgerWriteTimings, WritePhase},
};

mod result_code_names;
pub(crate) use result_code_names::sqlite_code_name;

pub type LedgerResult<T> = Result<T, Box<dyn Error>>;

pub fn bind_ordinal(ordinal: u64) -> rusqlite::types::Value {
    use rusqlite::types::Value;
    if ordinal < (1 << 51) {
        Value::Integer(ordinal as i64)
    } else {
        Value::Real(ordinal as f64)
    }
}

pub fn next_ordinal(database: LedgerDatabase<'_>, view_id: &str) -> LedgerResult<u64> {
    if database.format == LedgerFormat::V4 {
        let last = run_query(database.db, |db| -> LedgerResult<u64> {
            match ViewRows::open(db, view_id)? {
                Some(rows) => rows.last_ordinal(),
                None => Ok(0),
            }
        })?;
        return Ok(last + 1);
    }
    run_query(database.db, |db| {
        db.prepare_cached(
            "
      SELECT max(ordinal) AS maximum FROM transcript_rows WHERE view_id = ?
    ",
        )?
        .query_row([view_id], |row| {
            row.get::<_, Option<i64>>(0)?
                .map(|value| non_negative_integer(value, 0))
                .transpose()
        })
    })
    .map(|maximum| maximum.unwrap_or(0) + 1)
}

pub(crate) fn non_negative_integer(value: i64, column: usize) -> rusqlite::Result<u64> {
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

pub fn read_stored_row(row: &Row<'_>) -> rusqlite::Result<StoredLedgerRow> {
    use rusqlite::types::ValueRef;
    let ordinal = match row.get_ref(1)? {
        ValueRef::Integer(value) => value as f64,
        ValueRef::Real(value) => value,
        _ => f64::NAN,
    };
    Ok(StoredLedgerRow {
        view_id: row.get(0)?,
        ordinal: Number(ordinal),
        kind: row.get(2)?,
        at: row.get(3)?,
        client_message_id: row.get(4)?,
        payload_json: row.get(5)?,
    })
}

pub fn run_transaction<T>(
    db: &Connection,
    work: impl FnOnce() -> LedgerResult<T>,
) -> LedgerResult<T> {
    run_transaction_with_timings(db, work, None)
}

pub(crate) fn run_timed_transaction<T>(
    db: &Connection,
    work: impl FnOnce() -> LedgerResult<T>,
    timings: &mut LedgerWriteTimings<'_>,
) -> LedgerResult<T> {
    run_transaction_with_timings(db, work, Some(timings))
}

pub(crate) fn with_warm_writer_io<T>(
    entry: &crate::connection_entry::ConnectionEntry,
    work: impl FnOnce() -> LedgerResult<T>,
) -> LedgerResult<T> {
    #[cfg(not(feature = "test-support"))]
    let _ = entry;
    #[cfg(feature = "test-support")]
    if entry.memory.checkpoint_key.is_some() {
        let operation =
            crate::storage_gate::enter_db_io(crate::storage_gate::IoKind::WarmWriter, &entry.db);
        let result = work();
        operation.finish(result.is_ok());
        return result;
    }
    work()
}

fn run_transaction_with_timings<T>(
    db: &Connection,
    work: impl FnOnce() -> LedgerResult<T>,
    mut timings: Option<&mut LedgerWriteTimings<'_>>,
) -> LedgerResult<T> {
    let mut phase = |phase| {
        if let Some(timings) = &mut timings {
            timings.phase(phase);
        }
    };
    let result: LedgerResult<T> = (|| {
        phase(WritePhase::Begin);
        #[cfg(feature = "test-support")]
        crate::storage_gate::sqlite_db_entry("beginTransaction", db);
        db.execute_batch("BEGIN IMMEDIATE").map_err(as_error)?;
        phase(WritePhase::Statements);
        let result = work().map_err(as_error)?;
        phase(WritePhase::Commit);
        #[cfg(all(unix, feature = "test-support"))]
        if let Some(path) = db.path() {
            garcon_base::process_test_gate::hold_at(path.as_ref(), "before-commit");
        }
        db.execute_batch("COMMIT").map_err(as_error)?;
        #[cfg(feature = "test-support")]
        crate::storage_gate::committed(db);
        Ok(result)
    })();
    let result: LedgerResult<T> = match result {
        Err(cause) if !db.is_autocommit() => {
            phase(WritePhase::Rollback);
            if let Err(failure) = db.execute_batch("ROLLBACK") {
                Err(Box::new(TransactionFailure {
                    cause,
                    rollback_failure: as_error(failure),
                }))
            } else {
                Err(cause)
            }
        }
        result => result,
    };
    phase(WritePhase::Complete);
    result
}

#[derive(Debug, thiserror::Error)]
#[error("{cause}")]
pub struct TransactionFailure {
    #[source]
    pub cause: Box<dyn Error>,
    pub rollback_failure: Box<dyn Error>,
}

pub fn get_transaction_rollback_failure<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a (dyn Error + 'static)> {
    error
        .downcast_ref::<TransactionFailure>()
        .map(|error| error.rollback_failure.as_ref())
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct QueryFailure(#[source] pub Box<dyn Error>);

pub fn run_query<T, E: Into<Box<dyn Error>>>(
    db: &Connection,
    work: impl FnOnce(&Connection) -> Result<T, E>,
) -> LedgerResult<T> {
    #[cfg(feature = "test-support")]
    crate::storage_gate::sqlite_db_entry("query", db);
    work(db).map_err(|error| Box::new(QueryFailure(as_error(error))) as Box<dyn Error>)
}

pub(crate) fn is_query_failure(error: &(dyn Error + 'static)) -> bool {
    error.is::<QueryFailure>()
        || error
            .downcast_ref::<TransactionFailure>()
            .is_some_and(|error| is_query_failure(error.cause.as_ref()))
}

pub fn as_error(error: impl Into<Box<dyn Error>>) -> Box<dyn Error> {
    match error.into().downcast::<rusqlite::Error>() {
        Ok(error) => Box::new(SqliteError::new(*error)),
        Err(error) => error,
    }
}

pub(crate) fn is_structural_sqlite_error(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

#[derive(Debug, Clone)]
pub struct SqliteError(Rc<rusqlite::Error>);

impl SqliteError {
    pub fn new(error: rusqlite::Error) -> Self {
        Self(Rc::new(error))
    }

    pub(crate) fn needs_rollback(&self) -> bool {
        self.0
            .sqlite_error()
            .is_some_and(|error| error.extended_code == ffi::SQLITE_READONLY_ROLLBACK)
    }
}

impl fmt::Display for SqliteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.as_ref() {
            rusqlite::Error::SqlInputError { msg, .. } => formatter.write_str(msg),
            rusqlite::Error::SqliteFailure(error, Some(msg))
                if error.extended_code & 0xff == ffi::SQLITE_CANTOPEN
                    && msg.starts_with("unable to open database file: ") =>
            {
                formatter.write_str("unable to open database file")
            }
            _ => self.0.fmt(formatter),
        }
    }
}

impl Error for SqliteError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref())
    }
}

impl DiagnosticError for SqliteError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        sqlite_error_metadata(&self.0)
    }
}

pub(crate) fn sqlite_error_metadata(error: &rusqlite::Error) -> ErrorMetadata<'static> {
    match error {
        rusqlite::Error::SqlInputError { error, .. } | rusqlite::Error::SqliteFailure(error, _) => {
            ErrorMetadata {
                name: "SQLiteError",
                code: sqlite_code_name(error.extended_code),
            }
        }
        _ => ErrorMetadata {
            name: "Error",
            code: None,
        },
    }
}
