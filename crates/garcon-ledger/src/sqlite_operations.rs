use std::{error::Error, fmt, io, rc::Rc, sync::Arc};

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_js::Number;
use rusqlite::{Connection, Row, ffi};

use crate::{
    blocks::BlockError,
    codec::StoredLedgerRow,
    connection_entry::LedgerDatabase,
    directories::LedgerFormat,
    errors::{BlockReadFailure, LedgerCodecError, LedgerError, UndecodableLedgerRowError},
    write_timings::{LedgerWriteTimings, WritePhase},
};

mod result_code_names;
pub(crate) use result_code_names::sqlite_code_name;

pub(crate) type LedgerResult<T> = Result<T, Box<dyn Error>>;

#[derive(Debug)]
pub enum StorageError {
    Sqlite(SqliteError),
    Codec(LedgerCodecError),
    Undecodable(UndecodableLedgerRowError),
    BlockRead(io::Error),
    Block(BlockError),
    Ledger(LedgerError),
    Io(io::Error),
    Query(Box<StorageError>),
    Transaction(Box<TransactionError<StorageError>>),
}

impl StorageError {
    pub(crate) fn sqlite(error: rusqlite::Error) -> Self {
        Self::Sqlite(SqliteError::new(error))
    }
}

impl From<StorageError> for Box<dyn Error> {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::Sqlite(error) => Box::new(error),
            StorageError::Codec(error) => Box::new(error),
            StorageError::Undecodable(error) => Box::new(error),
            StorageError::BlockRead(error) => Box::new(BlockReadFailure(Arc::new(error))),
            StorageError::Block(error) => Box::new(error),
            StorageError::Ledger(error) => Box::new(error),
            StorageError::Io(error) => Box::new(error),
            StorageError::Query(error) => QueryError(*error).into(),
            StorageError::Transaction(error) => (*error).into(),
        }
    }
}

impl From<std::convert::Infallible> for StorageError {
    fn from(error: std::convert::Infallible) -> Self {
        match error {}
    }
}

impl From<SqliteError> for StorageError {
    fn from(error: SqliteError) -> Self {
        Self::Sqlite(error)
    }
}

impl From<LedgerCodecError> for StorageError {
    fn from(error: LedgerCodecError) -> Self {
        Self::Codec(error)
    }
}

impl From<UndecodableLedgerRowError> for StorageError {
    fn from(error: UndecodableLedgerRowError) -> Self {
        Self::Undecodable(error)
    }
}

impl From<BlockError> for StorageError {
    fn from(error: BlockError) -> Self {
        Self::Block(error)
    }
}

impl From<LedgerError> for StorageError {
    fn from(error: LedgerError) -> Self {
        Self::Ledger(error)
    }
}

impl From<io::Error> for StorageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<QueryError<rusqlite::Error>> for StorageError {
    fn from(error: QueryError<rusqlite::Error>) -> Self {
        Self::Query(Box::new(Self::sqlite(error.0)))
    }
}

impl From<QueryError<StorageError>> for StorageError {
    fn from(error: QueryError<StorageError>) -> Self {
        Self::Query(Box::new(error.0))
    }
}

impl From<TransactionError<StorageError>> for StorageError {
    fn from(error: TransactionError<StorageError>) -> Self {
        Self::Transaction(Box::new(error))
    }
}

pub fn bind_ordinal(ordinal: u64) -> rusqlite::types::Value {
    use rusqlite::types::Value;
    if ordinal < (1 << 51) {
        Value::Integer(ordinal as i64)
    } else {
        Value::Real(ordinal as f64)
    }
}

pub fn next_ordinal(database: LedgerDatabase<'_>, view_id: &str) -> Result<u64, StorageError> {
    if database.format == LedgerFormat::V4 {
        let last = run_query(database.db, |_| match database.view_rows(view_id)? {
            Some(rows) => rows.last_ordinal(),
            None => Ok(0),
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
    .map_err(Into::into)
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

pub fn run_transaction<T, E>(
    db: &Connection,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, TransactionError<E>> {
    run_transaction_with_timings(db, work, None)
}

pub(crate) fn run_timed_transaction<T, E>(
    db: &Connection,
    work: impl FnOnce() -> Result<T, E>,
    timings: &mut LedgerWriteTimings<'_>,
) -> Result<T, TransactionError<E>> {
    run_transaction_with_timings(db, work, Some(timings))
}

pub(crate) fn with_warm_writer_io<T, E>(
    entry: &crate::connection_entry::ConnectionEntry,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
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

fn run_transaction_with_timings<T, E>(
    db: &Connection,
    work: impl FnOnce() -> Result<T, E>,
    mut timings: Option<&mut LedgerWriteTimings<'_>>,
) -> Result<T, TransactionError<E>> {
    let mut phase = |phase| {
        if let Some(timings) = &mut timings {
            timings.phase(phase);
        }
    };
    let result: Result<T, TransactionStep<E>> = (|| {
        phase(WritePhase::Begin);
        #[cfg(feature = "test-support")]
        crate::storage_gate::sqlite_db_entry("beginTransaction", db);
        db.execute_batch("BEGIN IMMEDIATE")
            .map_err(|error| TransactionStep::Begin(SqliteError::new(error)))?;
        phase(WritePhase::Statements);
        let result = work().map_err(TransactionStep::Work)?;
        phase(WritePhase::Commit);
        #[cfg(all(unix, feature = "test-support"))]
        if let Some(path) = db.path() {
            garcon_base::process_test_gate::hold_at(path.as_ref(), "before-commit");
        }
        db.execute_batch("COMMIT")
            .map_err(|error| TransactionStep::Commit(SqliteError::new(error)))?;
        #[cfg(feature = "test-support")]
        crate::storage_gate::committed(db);
        Ok(result)
    })();
    let result = match result {
        Err(cause) if !db.is_autocommit() => {
            phase(WritePhase::Rollback);
            Err(TransactionError {
                cause,
                rollback_failure: db.execute_batch("ROLLBACK").err().map(SqliteError::new),
            })
        }
        Err(cause) => Err(TransactionError {
            cause,
            rollback_failure: None,
        }),
        Ok(result) => Ok(result),
    };
    phase(WritePhase::Complete);
    result
}

#[derive(Debug)]
pub enum TransactionStep<E> {
    Begin(SqliteError),
    Work(E),
    Commit(SqliteError),
}

#[derive(Debug)]
pub struct TransactionError<E> {
    pub cause: TransactionStep<E>,
    pub rollback_failure: Option<SqliteError>,
}

impl<E: Into<Box<dyn Error>>> From<TransactionError<E>> for Box<dyn Error> {
    fn from(error: TransactionError<E>) -> Self {
        let cause = match error.cause {
            TransactionStep::Begin(failure) | TransactionStep::Commit(failure) => {
                Box::new(failure) as Box<dyn Error>
            }
            TransactionStep::Work(failure) => as_error(failure),
        };
        match error.rollback_failure {
            Some(rollback_failure) => Box::new(TransactionFailure {
                cause,
                rollback_failure: Box::new(rollback_failure),
            }),
            None => cause,
        }
    }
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

#[derive(Debug)]
pub struct QueryError<E>(pub E);

impl<E: Into<Box<dyn Error>>> From<QueryError<E>> for Box<dyn Error> {
    fn from(error: QueryError<E>) -> Self {
        Box::new(QueryFailure(as_error(error.0)))
    }
}

pub fn run_query<T, E>(
    db: &Connection,
    work: impl FnOnce(&Connection) -> Result<T, E>,
) -> Result<T, QueryError<E>> {
    #[cfg(feature = "test-support")]
    crate::storage_gate::sqlite_db_entry("query", db);
    work(db).map_err(QueryError)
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

#[cfg(test)]
mod storage_error_tests;

#[cfg(test)]
mod tests;
