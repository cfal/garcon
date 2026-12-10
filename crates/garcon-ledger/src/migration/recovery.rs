use rusqlite::Connection;

use crate::{
    connection_entry::LedgerDatabase,
    connection_setup::{check_legacy_schema, load_views, validated_current_view},
    contracts::TranscriptView,
    directories::LedgerFormat,
    ledger_v4::schema::check_schema,
    sqlite_operations::{LedgerResult, as_error, next_ordinal},
};

use super::{
    builder::MigrationReceipt,
    control::BuildControl,
    failure::MigrationFailure,
    files::{ChatFiles, FileFingerprint, FileIdentity, fingerprint, non_empty_size},
    verifier::{open_query_only, read_receipt},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryVerdict {
    Resolved,
    LegacyRedundant { legacy: FileFingerprint },
    TargetBroken { target: FileFingerprint },
    Conflict(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub directory: Option<FileIdentity>,
    pub verdict: RecoveryVerdict,
}

pub fn validate_dual_file(
    files: &ChatFiles,
    control: &BuildControl,
) -> Result<RecoveryPlan, MigrationFailure> {
    let io = |error: std::io::Error| MigrationFailure::from_io(&error);
    let directory = files.directory_identity().map_err(io)?;
    let resolved = RecoveryPlan {
        directory,
        verdict: RecoveryVerdict::Resolved,
    };
    if directory.is_none()
        || non_empty_size(&files.legacy()).map_err(io)? == 0
        || non_empty_size(&files.v4()).map_err(io)? == 0
    {
        return Ok(resolved);
    }
    let target = inspect(&files.v4(), control, inspect_target);
    control.check()?;
    let source = inspect(&files.legacy(), control, inspect_source);
    control.check()?;
    let verdict = match (target, source) {
        (Ok(Some(receipt)), Ok((view, rows)))
            if receipt.view.view_id == view.view_id
                && receipt.view.content_start_ordinal == view.content_start_ordinal
                && receipt.row_count == rows =>
        {
            match fingerprint(&files.legacy()).map_err(io)? {
                Some(legacy) => RecoveryVerdict::LegacyRedundant { legacy },
                None => RecoveryVerdict::Resolved,
            }
        }
        (Ok(Some(_)), Ok(_)) => RecoveryVerdict::Conflict(
            "the migration receipt does not match the legacy ledger".into(),
        ),
        (Ok(None), _) => {
            RecoveryVerdict::Conflict("ledger-v4.sqlite has no migration receipt".into())
        }
        (Ok(_), Err(error)) => {
            RecoveryVerdict::Conflict(format!("the legacy ledger could not be validated: {error}"))
        }
        (Err(_), Ok(_)) => match fingerprint(&files.v4()).map_err(io)? {
            Some(target) => RecoveryVerdict::TargetBroken { target },
            None => RecoveryVerdict::Resolved,
        },
        (Err(target), Err(source)) => {
            RecoveryVerdict::Conflict(format!("neither ledger validated: {target}; {source}"))
        }
    };
    Ok(RecoveryPlan { directory, verdict })
}

fn inspect<T>(
    path: &std::path::Path,
    control: &BuildControl,
    read: impl FnOnce(&Connection) -> LedgerResult<T>,
) -> Result<T, String> {
    let db = open_query_only(path).map_err(|error| error.to_string())?;
    let result = match control.watch(&db) {
        Ok(()) => read(&db).map_err(|error| error.to_string()),
        Err(failure) => Err(failure.to_string()),
    };
    let closed = db.close().map_err(|(_, error)| as_error(error).to_string());
    let value = result?;
    closed?;
    Ok(value)
}

fn inspect_target(db: &Connection) -> LedgerResult<Option<MigrationReceipt>> {
    check_schema(db)?;
    let check: Vec<String> = db
        .prepare("PRAGMA quick_check")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(as_error)?;
    if check != ["ok"] {
        return Err(format!("quick_check failed: {}", check.join("; ")).into());
    }
    if validated_current_view(&load_views(db)?)?.is_none() {
        return Err("ledger-v4.sqlite has no current view".into());
    }
    read_receipt(db)
}

fn inspect_source(db: &Connection) -> LedgerResult<(TranscriptView, u64)> {
    check_legacy_schema(db)?;
    let view =
        validated_current_view(&load_views(db)?)?.ok_or("the legacy ledger has no current view")?;
    let rows = next_ordinal(
        LedgerDatabase {
            db,
            format: LedgerFormat::Legacy,
        },
        view.view_id.as_str(),
    )? - 1;
    Ok((view, rows))
}
