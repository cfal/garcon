use std::{ops::ControlFlow, path::Path};

use garcon_base::log::Logger;
use rusqlite::Connection;

use crate::{
    codec::decode_stored_ledger_row,
    connection_setup::{check_legacy_schema, load_views, open_read_only, validated_current_view},
    contracts::{NativeActivityProviderWatermark, TranscriptView},
    directories::LEGACY_LEDGER_FILENAME,
    errors::LedgerError,
    file_stat::{RegularFileProbe, probe_regular_file},
    ledger_v4::{
        ViewRows, is_provider_activity, provider_activity_watermark, schema::check_schema,
    },
    legacy_reader::read_contiguous_page,
    sqlite_operations::{LedgerResult, as_error},
};

use super::{
    LOGGER,
    builder::{ReceiptRecord, check_legacy_rows},
    control::BuildControl,
    digest::{LookupFacts, RowDigest},
    failure::{FailureKind, MigrationFailure},
    files::{
        ChatFiles, directory_barrier, fingerprint, is_published, non_empty_size, remove_database,
    },
    prepare::{FinalName, claim_final_name},
    verifier::{read_receipt, read_target_facts},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RecoveryOutcome {
    Resolved,
    NotDualFile,
    RemovedLegacy { bytes: u64 },
    Kept(String),
}

enum Inspected<T> {
    Valid(T),
    Invalid(String),
}

pub(crate) fn recover_under_custody(
    files: &ChatFiles,
    control: &BuildControl,
    sync_directory: &super::DirectorySync,
) -> Result<RecoveryOutcome, MigrationFailure> {
    if files.directory_identity()?.is_none() {
        return Ok(RecoveryOutcome::Resolved);
    }
    let legacy_bytes = non_empty_size(&files.legacy())?;
    if legacy_bytes == 0 {
        return Ok(RecoveryOutcome::Resolved);
    }
    match claim_final_name(files, sync_directory)? {
        FinalName::Published => {}
        FinalName::Free => return Ok(RecoveryOutcome::NotDualFile),
        FinalName::Occupied(reason) => return Err(MigrationFailure::destination_conflict(reason)),
    }
    files.sweep_temporary_files()?;
    let Some(generation) = files.source_generation()? else {
        return Ok(RecoveryOutcome::Resolved);
    };
    let Some(published) = fingerprint(&files.v4())? else {
        return Ok(RecoveryOutcome::Resolved);
    };
    directory_barrier(sync_directory, &files.directory)?;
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
            if !files.source_stable(&generation)? {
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
    if !is_published(&files.v4(), published.identity)? {
        return Ok(RecoveryOutcome::Kept(
            "ledger-v4.sqlite changed during recovery".into(),
        ));
    }
    if !files.source_stable(&generation)? {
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
        Err(error) => return classify(error.into()),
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
    let mut digest = RowDigest::new();
    while digest.rows() < through {
        control.check()?;
        for row in &read_contiguous_page(db, &view, digest.rows(), through)? {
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

pub(crate) fn validate_pending_migration(
    db: &Connection,
    directory: &Path,
    current: Option<&TranscriptView>,
    head: u64,
) -> LedgerResult<()> {
    let receipt = if db.table_exists(None, "ledger_migration_receipt")? {
        read_receipt(db)?
    } else {
        None
    };
    let Some(view) = current else {
        if receipt.is_some_and(|receipt| !receipt.view_id.is_empty()) {
            return Err(structural("ledger-v4.sqlite lost its current view"));
        }
        return Ok(());
    };
    let prefix = receipt_for_view(view, head, receipt.as_ref())?;
    if receipt.is_some()
        && matches!(
            probe_regular_file(&directory.join(LEGACY_LEDGER_FILENAME))?,
            RegularFileProbe::Regular(1..)
        )
    {
        let decoder = crate::blocks::BlockDecoder::default();
        let reader = ViewRows::open(db, view.view_id.as_str(), &decoder)?
            .ok_or_else(|| structural("ledger-v4.sqlite lost its current view"))?;
        verify_migrated_view(db, &reader, head, prefix, &BuildControl::new(100))?;
    }
    Ok(())
}

fn verify_target_view(
    db: &Connection,
    view: &TranscriptView,
    receipt: &ReceiptRecord,
    control: &BuildControl,
) -> LedgerResult<()> {
    let decoder = crate::blocks::BlockDecoder::default();
    let reader = ViewRows::open(db, view.view_id.as_str(), &decoder)?
        .ok_or_else(|| structural("ledger-v4.sqlite lost its current view"))?;
    let head = reader.validated_last_ordinal()?;
    let prefix = receipt_for_view(view, head, Some(receipt))?;
    verify_migrated_view(db, &reader, head, prefix, control)
}

fn receipt_for_view<'a>(
    view: &TranscriptView,
    head: u64,
    receipt: Option<&'a ReceiptRecord>,
) -> LedgerResult<Option<&'a ReceiptRecord>> {
    let receipt = receipt.filter(|receipt| view.view_id.as_str() == receipt.view_id);
    let start = view.content_start_ordinal;
    if start == 0
        || start > head + 1
        || receipt.is_some_and(|receipt| start < receipt.content_start_ordinal)
    {
        return Err(structural(
            "ledger-v4.sqlite has an invalid content boundary",
        ));
    }
    if receipt.is_some_and(|receipt| head < receipt.row_count) {
        return Err(structural(
            "ledger-v4.sqlite is shorter than its migration receipt",
        ));
    }
    Ok(receipt)
}

fn verify_migrated_view(
    db: &Connection,
    reader: &ViewRows<'_>,
    head: u64,
    prefix: Option<&ReceiptRecord>,
    control: &BuildControl,
) -> LedgerResult<()> {
    let rows = prefix.map_or(0, |receipt| receipt.row_count);
    let mut digest = RowDigest::new();
    let mut expected = LookupFacts::default();
    let mut watermark = None;
    reader.ascending(0, head, &mut |row| -> LedgerResult<ControlFlow<()>> {
        control.check()?;
        let decoded = if row.ordinal.0 <= rows as f64 {
            digest.add(&row, None)?
        } else {
            decode_stored_ledger_row(&row)?
        };
        expected.observe(&row, &decoded.data);
        if is_provider_activity(&decoded.data, row.client_message_id.as_deref()) {
            watermark = Some(NativeActivityProviderWatermark {
                ordinal: decoded.ordinal,
                at: decoded.at,
            });
        }
        Ok(ControlFlow::Continue(()))
    })?;
    control.check()?;
    if digest.rows() != rows {
        return Err(structural(
            "ledger-v4.sqlite is missing rows covered by its receipt",
        ));
    }
    if prefix.is_some_and(|receipt| digest.finish() != receipt.rows_sha256) {
        return Err(structural(
            "ledger-v4.sqlite rows differ from its migration receipt",
        ));
    }
    let (actual, _) = read_target_facts(db, Some(reader.seq())).map_err(as_error)?;
    control.check()?;
    if actual != expected {
        return Err(structural(
            "Transcript lookup facts differ from the current rows",
        ));
    }
    if provider_activity_watermark(db, reader.seq(), 1)? != watermark {
        return Err(structural(
            "Provider activity watermark differs from the current transcript",
        ));
    }
    Ok(())
}
