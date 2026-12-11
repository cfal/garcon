use std::{collections::HashSet, error::Error, fmt, io, sync::Arc, sync::LazyLock};

use garcon_base::{
    errors::NamedError,
    log::{Logger, ScopedLogger, create_logger},
    panic_containment::{PanicReport, contain_sync},
};
use garcon_js::path::native;
use rusqlite::ffi;

use super::{CloseOutcome, OpenOutcome};
use crate::{
    connection_entry::{ConnectionCloseAttempt, ConnectionEntry},
    connection_setup::{
        CloseStaging, LedgerSynchronous, close_connection_with_staging, open_connection_observed,
    },
    directories::resolve_ledger_file,
    errors::{BlockReadFailure, LedgerError, io_or_sqlite_cause, safe_fence_diagnostic},
    sqlite_operations::{QueryFailure, SqliteError, TransactionFailure},
};

static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger:open"));

pub(super) struct OpenRequest {
    pub(super) root_directory: String,
    pub(super) chat_id: String,
    pub(super) synchronous: LedgerSynchronous,
    pub(super) create: bool,
    pub(super) retained_staging: HashSet<String>,
    #[cfg(test)]
    pub(super) probes: super::tests::OpenProbes,
}

#[derive(Debug, Clone)]
pub struct ProbeFailure(Arc<io::Error>);

#[derive(Debug, Clone)]
pub(crate) struct OpenFailure(Arc<OpenCause>);

#[derive(Debug)]
enum OpenCause {
    Io {
        kind: io::ErrorKind,
        os_code: Option<i32>,
        message: String,
    },
    Sqlite(SqliteCause),
    Schema(String),
    Query(Box<OpenCause>),
    Transaction {
        cause: Box<OpenCause>,
        rollback: Box<OpenCause>,
    },
    Named {
        name: String,
        code: Option<String>,
        message: String,
    },
}

#[derive(Debug)]
enum SqliteCause {
    Failure {
        extended_code: i32,
        message: Option<String>,
    },
    Input {
        extended_code: i32,
        message: String,
        sql: String,
        offset: i32,
    },
    Other(String),
}

impl OpenRequest {
    pub(super) fn run(self) -> OpenOutcome {
        match contain_sync("ledger.open", move || self.open()) {
            Ok(opened) => opened,
            Err(report) => {
                report.log(&*LOGGER, "Ledger open panicked");
                OpenOutcome::Failed(OpenFailure::panicked(&report))
            }
        }
    }

    fn open(self) -> OpenOutcome {
        if !self.create {
            let directory = native::join(&[&self.root_directory, &self.chat_id]);
            match resolve_ledger_file(&directory) {
                Ok(file) if !file.existed => return OpenOutcome::Missing,
                Ok(_) => {}
                Err(error) => return OpenOutcome::ProbeFailed(ProbeFailure(Arc::new(error))),
            }
        }
        #[cfg(test)]
        let mut observer = self.probes;
        #[cfg(not(test))]
        let mut observer = crate::connection_setup::ShippingObserver::default();
        match open_connection_observed(
            &self.root_directory,
            &self.chat_id,
            self.synchronous,
            &self.retained_staging,
            &mut observer,
        ) {
            Ok(entry) => OpenOutcome::Opened(entry),
            Err(error) => classify_open_failure(error),
        }
    }
}

fn classify_open_failure(error: Box<dyn Error>) -> OpenOutcome {
    let block_read = std::iter::successors(Some(error.as_ref()), |&cause| cause.source())
        .find_map(|cause| cause.downcast_ref::<BlockReadFailure>());
    match block_read {
        Some(read) => OpenOutcome::ProbeFailed(ProbeFailure(read.0.clone())),
        None => OpenOutcome::Failed(OpenFailure::capture(error)),
    }
}

impl OpenOutcome {
    pub(super) fn lost(error: tokio::task::JoinError) -> Self {
        Self::Failed(OpenFailure(Arc::new(OpenCause::Named {
            name: "Error".into(),
            code: None,
            message: format!("Ledger open did not complete: {error}"),
        })))
    }
}

pub(super) fn close(entry: ConnectionEntry, staging: CloseStaging) -> CloseOutcome {
    match close_connection_with_staging(entry, staging) {
        ConnectionCloseAttempt::Closed {
            checkpoint_failure: None,
        } => CloseOutcome::Closed,
        ConnectionCloseAttempt::Closed {
            checkpoint_failure: Some(failure),
        } => {
            LOGGER.warn(&format!("Ledger checkpoint before close failed: {failure}"));
            CloseOutcome::ClosedCheckpointFailed(OpenFailure::capture(failure))
        }
        ConnectionCloseAttempt::Failed { entry, failure } => {
            LOGGER.error(&format!("Ledger connection close failed: {failure}"));
            CloseOutcome::CloseFailed {
                entry: *entry,
                failure: OpenFailure::capture(Box::new(failure)),
            }
        }
    }
}

pub(super) fn close_at_shutdown(entry: ConnectionEntry) -> Option<OpenFailure> {
    match close(entry, CloseStaging::Preserve) {
        CloseOutcome::CloseFailed { entry, failure } => {
            LOGGER.error(&format!(
                "Ledger connection left open at shutdown after a failed close: {failure}"
            ));
            std::mem::forget(entry);
            Some(failure)
        }
        _ => None,
    }
}

pub(super) fn leak_undrained(entry: ConnectionEntry) {
    LOGGER.error("Ledger connection left open: its opener was dropped before draining");
    std::mem::forget(entry);
}

pub(super) fn lost_close(error: &tokio::task::JoinError) -> OpenFailure {
    LOGGER.error(&format!(
        "Ledger connection close did not complete: {error}"
    ));
    OpenFailure(Arc::new(OpenCause::Named {
        name: "Error".into(),
        code: None,
        message: format!("Ledger close did not complete: {error}"),
    }))
}

impl ProbeFailure {
    pub fn kind(&self) -> io::ErrorKind {
        self.0.kind()
    }

    pub fn to_io_error(&self) -> io::Error {
        self.0.raw_os_error().map_or_else(
            || io::Error::new(self.kind(), self.0.clone()),
            io::Error::from_raw_os_error,
        )
    }
}

impl fmt::Display for ProbeFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Error for ProbeFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(io_or_sqlite_cause(&self.0))
    }
}

impl OpenFailure {
    pub(crate) fn capture(error: Box<dyn Error>) -> Self {
        Self(Arc::new(OpenCause::capture(error)))
    }

    fn panicked(report: &PanicReport) -> Self {
        Self(Arc::new(OpenCause::Named {
            name: "Error".into(),
            code: None,
            message: format!("Ledger open panicked: {}", report.message),
        }))
    }

    pub(crate) fn to_error(&self) -> Box<dyn Error> {
        self.0.to_error()
    }

    pub(crate) fn is_same_failure(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn to_sqlite_error(&self) -> SqliteError {
        match self.0.as_ref() {
            OpenCause::Sqlite(SqliteCause::Failure {
                extended_code,
                message,
            }) => SqliteError::new(rusqlite::Error::SqliteFailure(
                ffi::Error::new(*extended_code),
                message.clone(),
            )),
            OpenCause::Sqlite(SqliteCause::Input {
                extended_code,
                message,
                sql,
                offset,
            }) => SqliteError::new(rusqlite::Error::SqlInputError {
                error: ffi::Error::new(*extended_code),
                msg: message.clone(),
                sql: sql.clone(),
                offset: *offset,
            }),
            _ => SqliteError::new(rusqlite::Error::SqliteFailure(
                ffi::Error::new(ffi::SQLITE_ERROR),
                Some(self.to_string()),
            )),
        }
    }

    pub(super) fn interrupted_close() -> Self {
        Self(Arc::new(OpenCause::Named {
            name: "Error".into(),
            code: None,
            message: "Ledger close was interrupted by a cancelled drain".into(),
        }))
    }

    pub(super) fn lost_delivery() -> Self {
        Self(Arc::new(OpenCause::Named {
            name: "Error".into(),
            code: None,
            message: "Ledger close outcome was not delivered".into(),
        }))
    }
}

impl fmt::Display for OpenFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.to_error().fmt(formatter)
    }
}

impl OpenCause {
    fn capture(error: Box<dyn Error>) -> Self {
        let storage_cause = if error.is::<BlockReadFailure>()
            || error.is::<ProbeFailure>()
            || error.is::<SqliteError>()
        {
            error.source().unwrap_or(error.as_ref())
        } else {
            error.as_ref()
        };
        if let Some(error) = storage_cause.downcast_ref::<io::Error>() {
            return Self::Io {
                kind: error.kind(),
                os_code: error.raw_os_error(),
                message: error.to_string(),
            };
        }
        if let Some(error) = storage_cause.downcast_ref::<rusqlite::Error>() {
            return Self::Sqlite(SqliteCause::capture(error));
        }
        let error = match error.downcast::<QueryFailure>() {
            Ok(failure) => return Self::Query(Box::new(Self::capture(failure.0))),
            Err(error) => error,
        };
        let error = match error.downcast::<TransactionFailure>() {
            Ok(failure) => {
                let TransactionFailure {
                    cause,
                    rollback_failure,
                } = *failure;
                return Self::Transaction {
                    cause: Box::new(Self::capture(cause)),
                    rollback: Box::new(Self::capture(rollback_failure)),
                };
            }
            Err(error) => error,
        };
        if let Some(LedgerError::Schema(message)) = error.downcast_ref() {
            return Self::Schema(message.clone());
        }
        let message = error.to_string();
        let diagnostic = safe_fence_diagnostic(&LedgerError::Fenced {
            chat_id: String::new(),
            cause: error,
        });
        Self::Named {
            name: diagnostic.cause_name,
            code: (diagnostic.cause_code != "UNKNOWN").then_some(diagnostic.cause_code),
            message,
        }
    }

    fn to_error(&self) -> Box<dyn Error> {
        match self {
            Self::Io {
                kind,
                os_code,
                message,
            } => Box::new(os_code.map_or_else(
                || io::Error::new(*kind, message.clone()),
                io::Error::from_raw_os_error,
            )),
            Self::Sqlite(cause) => cause.to_error(),
            Self::Schema(message) => Box::new(LedgerError::Schema(message.clone())),
            Self::Query(cause) => Box::new(QueryFailure(cause.to_error())),
            Self::Transaction { cause, rollback } => Box::new(TransactionFailure {
                cause: cause.to_error(),
                rollback_failure: rollback.to_error(),
            }),
            Self::Named {
                name,
                code,
                message,
            } => Box::new(NamedError {
                name: name.clone(),
                message: message.clone(),
                code: code.clone(),
            }),
        }
    }
}

impl SqliteCause {
    fn capture(error: &rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::SqliteFailure(failure, message) => Self::Failure {
                extended_code: failure.extended_code,
                message: message.clone(),
            },
            rusqlite::Error::SqlInputError {
                error,
                msg,
                sql,
                offset,
            } => Self::Input {
                extended_code: error.extended_code,
                message: msg.clone(),
                sql: sql.clone(),
                offset: *offset,
            },
            _ => Self::Other(error.to_string()),
        }
    }

    fn to_error(&self) -> Box<dyn Error> {
        match self {
            Self::Failure {
                extended_code,
                message,
            } => Box::new(SqliteError::new(rusqlite::Error::SqliteFailure(
                ffi::Error::new(*extended_code),
                message.clone(),
            ))),
            Self::Input {
                extended_code,
                message,
                sql,
                offset,
            } => Box::new(SqliteError::new(rusqlite::Error::SqlInputError {
                error: ffi::Error::new(*extended_code),
                msg: message.clone(),
                sql: sql.clone(),
                offset: *offset,
            })),
            Self::Other(message) => Box::new(NamedError {
                name: "Error".into(),
                message: message.clone(),
                code: None,
            }),
        }
    }
}
