use std::{error::Error, io};

use garcon_base::errors::{DiagnosticError, ErrorInput, diagnostic_error_code};

use crate::{
    errors::{BlockReadFailure, LedgerError, UNDECODABLE_LEDGER_ROW, UndecodableLedgerRowError},
    sqlite_operations::{SqliteError, sqlite_code_name},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    SourceCorrupt,
    ParityMismatch,
    LowDisk,
    Cancelled,
    SourceChanged,
    Transient,
    DestinationConflict,
}

impl FailureKind {
    pub(super) fn retryable(self) -> bool {
        match self {
            Self::LowDisk | Self::Cancelled | Self::SourceChanged | Self::Transient => true,
            Self::SourceCorrupt | Self::ParityMismatch | Self::DestinationConflict => false,
        }
    }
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
const TARGET_INTEGRITY: &str = "LEDGER_MIGRATION_TARGET_INTEGRITY";
const LEDGER_SCHEMA: &str = "LEDGER_SCHEMA";
const DESTINATION_CONFLICT: &str = "LEDGER_MIGRATION_DESTINATION_CONFLICT";
pub(crate) const TEMPORARY_NOT_CREATED: &str = "LEDGER_MIGRATION_TEMPORARY_NOT_CREATED";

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

    pub fn destination_conflict(message: impl Into<String>) -> Self {
        Self::new(
            FailureKind::DestinationConflict,
            DESTINATION_CONFLICT,
            message,
        )
    }

    pub fn temporary_not_created(error: &io::Error) -> Self {
        let failure = Self::from_io(error);
        Self::new(failure.kind, TEMPORARY_NOT_CREATED, failure.message)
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

    pub fn target_integrity(findings: usize) -> Self {
        Self::new(
            FailureKind::Transient,
            TARGET_INTEGRITY,
            format!("Migrated ledger failed integrity_check with {findings} findings"),
        )
    }

    pub fn storage_alert(&self, chat_id: &str) -> Option<String> {
        (self.code == TARGET_INTEGRITY).then(|| {
            format!(
                "Storage fault suspected: the ledger built for chat {chat_id} failed integrity_check ({}); the legacy ledger stays authoritative",
                self.message
            )
        })
    }

    pub fn from_source(error: &(dyn Error + 'static)) -> Self {
        let diagnosis = Diagnosis::of(error);
        let kind = if diagnosis.corrupt {
            FailureKind::SourceCorrupt
        } else if diagnosis.disk_full {
            FailureKind::LowDisk
        } else {
            FailureKind::Transient
        };
        Self::new(kind, diagnosis.code, error.to_string())
    }

    pub fn from_target(error: &(dyn Error + 'static)) -> Self {
        let diagnosis = Diagnosis::of(error);
        let kind = if diagnosis.disk_full {
            FailureKind::LowDisk
        } else {
            FailureKind::Transient
        };
        Self::new(kind, diagnosis.code, error.to_string())
    }

    pub fn from_verification(error: &(dyn Error + 'static)) -> Self {
        let diagnosis = Diagnosis::of(error);
        if diagnosis.unreadable_row {
            return Self::parity("Migrated rows could not be read back as written");
        }
        let kind = if diagnosis.disk_full {
            FailureKind::LowDisk
        } else {
            FailureKind::Transient
        };
        Self::new(
            kind,
            diagnosis.code,
            format!("Migrated ledger failed verification: {error}"),
        )
    }

    pub fn from_io(error: &io::Error) -> Self {
        let kind = if is_disk_full_io(error) {
            FailureKind::LowDisk
        } else {
            FailureKind::Transient
        };
        Self::new(
            kind,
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
    unreadable_row: bool,
    disk_full: bool,
}

impl Diagnosis {
    fn of(error: &(dyn Error + 'static)) -> Self {
        let mut first_code = None;
        let mut disk_full = false;
        let mut block_read = false;
        let mut cause = Some(error);
        while let Some(current) = cause {
            block_read |= current.is::<BlockReadFailure>();
            if current.is::<UndecodableLedgerRowError>() {
                return Self {
                    code: UNDECODABLE_LEDGER_ROW.into(),
                    corrupt: true,
                    unreadable_row: true,
                    disk_full: false,
                };
            }
            if matches!(
                current.downcast_ref::<LedgerError>(),
                Some(LedgerError::Schema(_))
            ) || matches!(
                current.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::IntegralValueOutOfRange(..))
            ) {
                return Self {
                    code: LEDGER_SCHEMA.into(),
                    corrupt: true,
                    unreadable_row: false,
                    disk_full: false,
                };
            }
            if let Some(sqlite) = current.downcast_ref::<SqliteError>()
                && let Some(code) = sqlite.diagnostic_metadata().code
            {
                if !block_read && is_corrupt_sqlite_code(code) {
                    return Self {
                        code: code.into(),
                        corrupt: true,
                        unreadable_row: false,
                        disk_full: false,
                    };
                }
                disk_full |= code == "SQLITE_FULL";
                first_code.get_or_insert_with(|| code.to_owned());
            }
            if let Some(sqlite) = current.downcast_ref::<rusqlite::Error>()
                && let Some(code) = sqlite.sqlite_error_code()
            {
                let name = sqlite
                    .sqlite_extended_error_code()
                    .and_then(sqlite_code_name);
                let code_name = || name.map_or_else(|| format!("{code:?}"), str::to_owned);
                if !block_read
                    && matches!(
                        code,
                        rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
                    )
                {
                    return Self {
                        code: code_name(),
                        corrupt: true,
                        unreadable_row: false,
                        disk_full: false,
                    };
                }
                disk_full |= code == rusqlite::ErrorCode::DiskFull;
                first_code.get_or_insert_with(code_name);
            }
            if let Some(io) = current.downcast_ref::<io::Error>() {
                disk_full |= is_disk_full_io(io);
                first_code
                    .get_or_insert_with(|| diagnostic_error_code(ErrorInput::Error(io)).into());
            }
            cause = current.source();
        }
        Self {
            code: first_code.unwrap_or_else(|| "UNKNOWN".into()),
            corrupt: false,
            unreadable_row: false,
            disk_full,
        }
    }
}

fn is_corrupt_sqlite_code(code: &str) -> bool {
    code.starts_with("SQLITE_CORRUPT") || code == "SQLITE_NOTADB"
}

fn is_disk_full_io(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::StorageFull
        || diagnostic_error_code(ErrorInput::Error(error)) == "ENOSPC"
}
