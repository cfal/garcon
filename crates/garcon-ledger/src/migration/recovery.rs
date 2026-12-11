use std::{io, ops::ControlFlow, path::Path};

use garcon_base::log::Logger;
use rusqlite::Connection;

use crate::{
    connection_entry::LedgerDatabase,
    connection_setup::{check_legacy_schema, load_views, validated_current_view},
    contracts::TranscriptView,
    directories::LedgerFormat,
    errors::LedgerError,
    ledger_v4::{ViewRows, schema::check_schema},
    sqlite_operations::{LedgerResult, as_error},
    staging_views::read_bounded_stored_page,
};

use super::{
    LOGGER,
    builder::{ReceiptRecord, check_legacy_rows},
    control::BuildControl,
    digest::RowDigest,
    failure::{FailureKind, MigrationFailure},
    files::{ChatFiles, directory_barrier, fingerprint, non_empty_size, remove_database},
    prepare::{FinalName, claim_final_name},
    verifier::{open_read_only, read_receipt},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Resolved,
    NotDualFile,
    RemovedLegacy { bytes: u64 },
    Kept(String),
}

enum Inspected<T> {
    Valid(T),
    Invalid(String),
}

pub fn recover_under_custody(
    files: &ChatFiles,
    control: &BuildControl,
    sync_directory: &super::DirectorySync,
) -> Result<RecoveryOutcome, MigrationFailure> {
    let io = |error: io::Error| MigrationFailure::from_io(&error);
    if files.directory_identity().map_err(io)?.is_none() {
        return Ok(RecoveryOutcome::Resolved);
    }
    let legacy_bytes = non_empty_size(&files.legacy()).map_err(io)?;
    if legacy_bytes == 0 {
        return Ok(RecoveryOutcome::Resolved);
    }
    match claim_final_name(files, sync_directory).map_err(io)? {
        FinalName::Published => {}
        FinalName::Free => return Ok(RecoveryOutcome::NotDualFile),
        FinalName::Occupied(reason) => return Err(MigrationFailure::destination_conflict(reason)),
    }
    files.sweep_temporary_files().map_err(io)?;
    let Some(generation) = files.source_generation().map_err(io)? else {
        return Ok(RecoveryOutcome::Resolved);
    };
    let Some(published) = fingerprint(&files.v4()).map_err(io)? else {
        return Ok(RecoveryOutcome::Resolved);
    };
    let target = match inspect(&files.v4(), control, inspect_target)? {
        Inspected::Valid(target) => target,
        Inspected::Invalid(reason) => {
            return Ok(RecoveryOutcome::Kept(format!(
                "ledger-v4.sqlite did not validate: {reason}"
            )));
        }
    };
    let Some(receipt) = target.receipt else {
        return Ok(RecoveryOutcome::Kept(
            "ledger-v4.sqlite has no migration receipt".into(),
        ));
    };
    let legacy = match inspect(&files.legacy(), control, |db| legacy_digest(db, control))? {
        Inspected::Valid(legacy) => legacy,
        Inspected::Invalid(reason) => {
            if !files.source_stable(&generation).map_err(io)? {
                return Err(MigrationFailure::source_changed(
                    "The legacy ledger changed while validating its rows",
                ));
            }
            return Err(MigrationFailure::from_source(&LedgerError::Schema(reason)));
        }
    };
    if legacy != receipt_digest(&receipt) {
        return Ok(RecoveryOutcome::Kept(
            "the migration receipt does not match the legacy rows".into(),
        ));
    }
    match target.current {
        None if !receipt.view_id.is_empty() => {
            return Ok(RecoveryOutcome::Kept(
                "ledger-v4.sqlite has a migration receipt for a view but no current view".into(),
            ));
        }
        Some(view) => {
            match inspect(&files.v4(), control, |db| {
                verify_target_view(db, &view, &receipt, control)
            })? {
                Inspected::Valid(()) => {}
                Inspected::Invalid(reason) => {
                    return Ok(RecoveryOutcome::Kept(format!(
                        "ledger-v4.sqlite current view did not validate: {reason}"
                    )));
                }
            }
        }
        None => {}
    }
    directory_barrier(sync_directory, &files.directory).map_err(io)?;
    let unchanged = fingerprint(&files.v4())
        .map_err(io)?
        .is_some_and(|found| found.identity == published.identity && found.size > 0);
    if !unchanged {
        return Ok(RecoveryOutcome::Kept(
            "ledger-v4.sqlite changed during recovery".into(),
        ));
    }
    if !files.source_stable(&generation).map_err(io)? {
        return Err(MigrationFailure::source_changed(
            "The legacy ledger changed during recovery",
        ));
    }
    if let Err(error) = remove_database(&files.legacy()) {
        return Ok(RecoveryOutcome::Kept(format!(
            "the redundant legacy ledger could not be removed: {error}"
        )));
    }
    if let Err(error) = directory_barrier(sync_directory, &files.directory) {
        LOGGER.warn(&format!(
            "Ledger recovery removed a redundant legacy ledger but could not sync its directory: {error}"
        ));
    }
    Ok(RecoveryOutcome::RemovedLegacy {
        bytes: legacy_bytes,
    })
}

struct TargetState {
    receipt: Option<ReceiptRecord>,
    current: Option<TranscriptView>,
}

#[derive(Debug, PartialEq, Eq)]
struct LegacyDigest {
    view: Option<(String, u64)>,
    rows: u64,
    digest: String,
}

fn receipt_digest(receipt: &ReceiptRecord) -> LegacyDigest {
    LegacyDigest {
        view: (!receipt.view_id.is_empty())
            .then(|| (receipt.view_id.clone(), receipt.content_start_ordinal)),
        rows: receipt.row_count,
        digest: receipt.rows_sha256.clone(),
    }
}

fn inspect<T>(
    path: &Path,
    control: &BuildControl,
    read: impl FnOnce(&Connection) -> LedgerResult<T>,
) -> Result<Inspected<T>, MigrationFailure> {
    let classify = |error: Box<dyn std::error::Error>| {
        let failure = control.interrupted(MigrationFailure::from_source(error.as_ref()));
        match failure.kind {
            FailureKind::SourceCorrupt => Ok(Inspected::Invalid(failure.message)),
            _ => Err(failure),
        }
    };
    let db = match open_read_only(path) {
        Ok(db) => db,
        Err(error) => return classify(error),
    };
    let result = match control.watch(&db) {
        Ok(()) => read(&db),
        Err(failure) => {
            let _ = db.close();
            return Err(failure);
        }
    };
    let closed = db.close().map_err(|(_, error)| as_error(error));
    match (result, closed) {
        (Ok(value), Ok(())) => Ok(Inspected::Valid(value)),
        (Err(error), _) | (Ok(_), Err(error)) => classify(error),
    }
}

fn structural(message: &str) -> Box<dyn std::error::Error> {
    Box::new(LedgerError::Schema(message.into()))
}

fn inspect_target(db: &Connection) -> LedgerResult<TargetState> {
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
        return Err(structural("quick_check reported problems"));
    }
    Ok(TargetState {
        receipt: read_receipt(db)?,
        current: validated_current_view(&load_views(db)?)?,
    })
}

fn legacy_digest(db: &Connection, control: &BuildControl) -> LedgerResult<LegacyDigest> {
    check_legacy_schema(db)?;
    let views = load_views(db)?;
    let current = validated_current_view(&views)?;
    let through = check_legacy_rows(db, &views, current.as_ref(), control)?;
    let Some(view) = current else {
        return Ok(LegacyDigest {
            view: None,
            rows: 0,
            digest: RowDigest::new().finish(),
        });
    };
    let legacy = LedgerDatabase {
        db,
        format: LedgerFormat::Legacy,
    };
    let mut digest = RowDigest::new();
    let mut after = 0;
    while after < through {
        control
            .check()
            .map_err(|failure| Box::new(failure) as Box<dyn std::error::Error>)?;
        let page = read_bounded_stored_page(legacy, &view.view_id, after, through)?;
        if page.rows.is_empty() {
            return Err(structural("legacy rows end before their head"));
        }
        for row in &page.rows {
            after += 1;
            if row.ordinal.0 != after as f64 {
                return Err(structural("legacy rows are not contiguous"));
            }
            digest.add(row, None)?;
        }
    }
    if digest.rows() != through {
        return Err(structural("legacy row count differs from its current view"));
    }
    Ok(LegacyDigest {
        view: Some((view.view_id.to_string(), view.content_start_ordinal)),
        rows: digest.rows(),
        digest: digest.finish(),
    })
}

fn verify_target_view(
    db: &Connection,
    view: &TranscriptView,
    receipt: &ReceiptRecord,
    control: &BuildControl,
) -> LedgerResult<()> {
    let reader = ViewRows::open(db, view.view_id.as_str())?
        .ok_or_else(|| structural("ledger-v4.sqlite lost its current view"))?;
    let head = reader.validated_last_ordinal()?;
    let same_view = view.view_id.as_str() == receipt.view_id;
    let start = view.content_start_ordinal;
    if start == 0 || start > head + 1 || (same_view && start < receipt.content_start_ordinal) {
        return Err(structural(
            "ledger-v4.sqlite has an invalid content boundary",
        ));
    }
    if !same_view {
        return Ok(());
    }
    let rows = receipt.row_count;
    let mut digest = RowDigest::new();
    if rows > 0 {
        let mut expected = 1;
        let mut failure = None;
        reader.ascending(0, rows, &mut |row| {
            if control.is_cancelled() || row.ordinal.0 != expected as f64 {
                failure = Some(());
                return Ok(ControlFlow::Break(()));
            }
            digest.add(&row, None)?;
            expected += 1;
            Ok(ControlFlow::Continue(()))
        })?;
        control
            .check()
            .map_err(|failure| Box::new(failure) as Box<dyn std::error::Error>)?;
        if failure.is_some() || digest.rows() != rows {
            return Err(structural(
                "ledger-v4.sqlite is missing rows covered by its receipt",
            ));
        }
    }
    if digest.finish() != receipt.rows_sha256 {
        return Err(structural(
            "ledger-v4.sqlite rows differ from its migration receipt",
        ));
    }
    Ok(())
}
