//! The work an open or a close runs on the blocking pool, and the `Send`
//! form its failures take back across that boundary.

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
    connection_setup::{LedgerSynchronous, close_connection, open_connection_observed},
    errors::{LedgerError, SafeFenceDiagnostic, safe_fence_diagnostic},
    file_stat::stat_size_if_exists,
    sqlite_operations::{QueryFailure, SqliteError, TransactionFailure},
};

static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger:open"));

pub(super) struct OpenRequest {
    pub(super) root_directory: String,
    pub(super) chat_id: String,
    pub(super) synchronous: LedgerSynchronous,
    pub(super) create: bool,
    /// Staging views the open's cleanup spares.
    pub(super) retained_staging: HashSet<String>,
    #[cfg(test)]
    pub(super) probes: super::tests::OpenProbes,
}

/// A failure to stat a ledger for a reason other than its absence.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ProbeFailure {
    kind: io::ErrorKind,
    os_code: Option<i32>,
    message: String,
}

/// The cause of a failed open, shared by every requester of that open and
/// by the chat's failure fence.
#[derive(Debug, Clone)]
pub struct OpenFailure(Arc<OpenCause>);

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
            let path = native::join(&[&self.root_directory, &self.chat_id, "ledger.sqlite"]);
            match stat_size_if_exists(path) {
                Ok(None | Some(0)) => return OpenOutcome::Missing,
                Ok(Some(_)) => {}
                Err(error) => return OpenOutcome::ProbeFailed(ProbeFailure::from_io(&error)),
            }
        }
        #[cfg(test)]
        let mut observer = self.probes;
        #[cfg(not(test))]
        let mut observer = crate::connection_setup::ShippingObserver;
        match open_connection_observed(
            &self.root_directory,
            &self.chat_id,
            self.synchronous,
            &self.retained_staging,
            &mut observer,
        ) {
            Ok(entry) => OpenOutcome::Opened(entry),
            Err(error) => OpenOutcome::Failed(OpenFailure::capture(error)),
        }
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

/// Closes `entry` on the calling thread. A refused close returns the entry
/// with its failure, so the caller keeps it rather than dropping a live handle.
pub(super) fn close(
    entry: ConnectionEntry,
    staging: crate::connection_setup::CloseStaging,
) -> CloseOutcome {
    match close_connection(entry, staging) {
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

/// Closes a held entry at shutdown on the calling thread. A handle SQLite
/// still refuses to close is leaked here, for the process to release, and
/// its failure returned; dropping it would only retry the close and lose it.
pub(super) fn close_at_shutdown(entry: ConnectionEntry) -> Option<OpenFailure> {
    match close(entry, crate::connection_setup::CloseStaging::Preserve) {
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

/// Leaks a held entry whose opener is dropped before draining, so that no
/// close runs on the dropping thread.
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
    fn from_io(error: &io::Error) -> Self {
        Self {
            kind: error.kind(),
            os_code: error.raw_os_error(),
            message: error.to_string(),
        }
    }

    pub fn kind(&self) -> io::ErrorKind {
        self.kind
    }

    pub fn to_io_error(&self) -> io::Error {
        self.os_code.map_or_else(
            || io::Error::new(self.kind, self.message.clone()),
            io::Error::from_raw_os_error,
        )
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

    /// Rebuilds the typed cause the open failed with.
    pub fn to_error(&self) -> Box<dyn Error> {
        self.0.to_error()
    }

    pub fn diagnostic(&self) -> SafeFenceDiagnostic {
        safe_fence_diagnostic(&LedgerError::Fenced {
            chat_id: String::new(),
            cause: self.to_error(),
        })
    }

    pub fn is_same_failure(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Rebuilds the SQLite error a refused close carried; any other cause
    /// becomes a generic SQLite error with its message.
    pub fn to_sqlite_error(&self) -> SqliteError {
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
        let error = match error.downcast::<io::Error>() {
            Ok(error) => {
                return Self::Io {
                    kind: error.kind(),
                    os_code: error.raw_os_error(),
                    message: error.to_string(),
                };
            }
            Err(error) => error,
        };
        if let Some(error) = error.downcast_ref::<SqliteError>() {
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
    fn capture(error: &SqliteError) -> Self {
        match error
            .source()
            .and_then(|source| source.downcast_ref::<rusqlite::Error>())
        {
            Some(rusqlite::Error::SqliteFailure(failure, message)) => Self::Failure {
                extended_code: failure.extended_code,
                message: message.clone(),
            },
            Some(rusqlite::Error::SqlInputError {
                error,
                msg,
                sql,
                offset,
            }) => Self::Input {
                extended_code: error.extended_code,
                message: msg.clone(),
                sql: sql.clone(),
                offset: *offset,
            },
            _ => Self::Other(error.to_string()),
        }
    }

    // A variant without an SQLite code reports only a plain error name, so it
    // is rebuilt as one with the same message.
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
