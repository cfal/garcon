use std::{error::Error, io};

use garcon_base::errors::{DiagnosticError, ErrorInput, diagnostic_error_code};

use crate::{
    errors::{LedgerError, UNDECODABLE_LEDGER_ROW, UndecodableLedgerRowError},
    sqlite_operations::SqliteError,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    SourceCorrupt,
    Unmigratable,
    ParityMismatch,
    LowDisk,
    Cancelled,
    SourceChanged,
    Transient,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct MigrationFailure {
    pub kind: FailureKind,
    pub code: String,
    pub message: String,
}

pub const PARITY_MISMATCH: &str = "LEDGER_MIGRATION_PARITY_MISMATCH";
const SOURCE_CHANGED: &str = "LEDGER_MIGRATION_SOURCE_CHANGED";
const CANCELLED: &str = "LEDGER_MIGRATION_CANCELLED";
const LOW_DISK: &str = "LEDGER_MIGRATION_LOW_DISK";
const LEDGER_SCHEMA: &str = "LEDGER_SCHEMA";

impl MigrationFailure {
    pub fn new(kind: FailureKind, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn parity(message: impl Into<String>) -> Self {
        Self::new(FailureKind::ParityMismatch, PARITY_MISMATCH, message)
    }

    pub fn source_changed(message: impl Into<String>) -> Self {
        Self::new(FailureKind::SourceChanged, SOURCE_CHANGED, message)
    }

    pub fn cancelled() -> Self {
        Self::new(
            FailureKind::Cancelled,
            CANCELLED,
            "Ledger migration was cancelled",
        )
    }

    pub fn low_disk(available: u64, required: u64) -> Self {
        Self::new(
            FailureKind::LowDisk,
            LOW_DISK,
            format!("Ledger migration needs {required} free bytes but {available} are available"),
        )
    }

    pub fn unmigratable(message: impl Into<String>) -> Self {
        Self::new(
            FailureKind::Unmigratable,
            "LEDGER_MIGRATION_NO_CURRENT_VIEW",
            message,
        )
    }

    pub fn from_source(error: &(dyn Error + 'static)) -> Self {
        let diagnosis = Diagnosis::of(error);
        let kind = if diagnosis.corrupt {
            FailureKind::SourceCorrupt
        } else {
            FailureKind::Transient
        };
        Self::new(kind, diagnosis.code, error.to_string())
    }

    pub fn from_target(error: &(dyn Error + 'static)) -> Self {
        Self::new(
            FailureKind::Transient,
            Diagnosis::of(error).code,
            error.to_string(),
        )
    }

    pub fn from_io(error: &io::Error) -> Self {
        Self::new(
            FailureKind::Transient,
            diagnostic_error_code(ErrorInput::Error(error)),
            error.to_string(),
        )
    }

    pub fn from_panic(message: impl Into<String>) -> Self {
        Self::new(FailureKind::Transient, "LEDGER_MIGRATION_PANIC", message)
    }
}

struct Diagnosis {
    code: String,
    corrupt: bool,
}

impl Diagnosis {
    fn of(error: &(dyn Error + 'static)) -> Self {
        let mut first_code = None;
        let mut cause = Some(error);
        while let Some(current) = cause {
            if current.is::<UndecodableLedgerRowError>() {
                return Self {
                    code: UNDECODABLE_LEDGER_ROW.into(),
                    corrupt: true,
                };
            }
            if let Some(LedgerError::Schema(_)) = current.downcast_ref::<LedgerError>() {
                return Self {
                    code: LEDGER_SCHEMA.into(),
                    corrupt: true,
                };
            }
            if let Some(sqlite) = current.downcast_ref::<SqliteError>()
                && let Some(code) = sqlite.diagnostic_metadata().code
            {
                if is_corrupt_sqlite_code(code) {
                    return Self {
                        code: code.into(),
                        corrupt: true,
                    };
                }
                first_code.get_or_insert_with(|| code.to_owned());
            }
            if let Some(sqlite) = current.downcast_ref::<rusqlite::Error>()
                && let Some(code) = sqlite.sqlite_error_code()
            {
                if matches!(
                    code,
                    rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
                ) {
                    return Self {
                        code: format!("{code:?}"),
                        corrupt: true,
                    };
                }
                first_code.get_or_insert_with(|| format!("{code:?}"));
            }
            if let Some(io) = current.downcast_ref::<io::Error>() {
                first_code
                    .get_or_insert_with(|| diagnostic_error_code(ErrorInput::Error(io)).into());
            }
            cause = current.source();
        }
        Self {
            code: first_code.unwrap_or_else(|| "UNKNOWN".into()),
            corrupt: false,
        }
    }
}

fn is_corrupt_sqlite_code(code: &str) -> bool {
    code.starts_with("SQLITE_CORRUPT") || code == "SQLITE_NOTADB"
}
