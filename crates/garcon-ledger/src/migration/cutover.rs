use std::{io, path::Path};

use garcon_base::log::Logger;
use rusqlite::Connection;

use crate::{
    connection_setup::{load_views, validated_current_view},
    contracts::TranscriptView,
    ledger_v4::{ViewRows, schema::check_schema},
    sqlite_operations::{LedgerResult, as_error},
};

use super::{
    LOGGER,
    builder::ReceiptRecord,
    control::BuildControl,
    failure::{FailureKind, MigrationFailure},
    files::{
        ChatFiles, FileIdentity, Publication, SourceGeneration, directory_barrier, fingerprint,
        non_empty_size, publish, remove_database, remove_if_exists, sha256_file_unpaced,
        sqlite_sidecars,
    },
    prepare::{FinalName, claim_final_name},
    verifier::{open_read_only, read_receipt},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutoverOutcome {
    Migrated { legacy_retired: bool },
    DestinationExists,
}

pub(crate) struct CutoverInput<'a> {
    pub files: &'a ChatFiles,
    pub sync_directory: &'a super::DirectorySync,
    pub temporary: &'a Path,
    pub temporary_sha256: &'a str,
    pub source: &'a SourceGeneration,
    pub receipt: &'a ReceiptRecord,
    pub control: &'a BuildControl,
}

pub(crate) fn cut_over(input: CutoverInput<'_>) -> Result<CutoverOutcome, MigrationFailure> {
    let result = publish_verified(&input);
    if !matches!(result, Ok(CutoverOutcome::Migrated { .. })) {
        discard(input.temporary);
    }
    result
}

fn publish_verified(input: &CutoverInput<'_>) -> Result<CutoverOutcome, MigrationFailure> {
    let io = |error: io::Error| MigrationFailure::from_io(&error);
    let files = input.files;
    if sha256_file_unpaced(input.temporary, input.control)? != input.temporary_sha256 {
        return Err(MigrationFailure::new(
            FailureKind::Transient,
            "LEDGER_MIGRATION_TARGET_CHANGED",
            "The verified temporary ledger changed before cutover",
        ));
    }
    if !files.source_stable(input.source).map_err(io)? {
        return Err(MigrationFailure::source_changed(
            "Legacy ledger changed before cutover",
        ));
    }
    match claim_final_name(files).map_err(io)? {
        FinalName::Free => {}
        FinalName::Published => return Ok(CutoverOutcome::DestinationExists),
        FinalName::Occupied(reason) => return Err(MigrationFailure::destination_conflict(reason)),
    }
    let published = fingerprint(input.temporary)
        .map_err(io)?
        .ok_or_else(|| {
            MigrationFailure::new(
                FailureKind::Transient,
                "LEDGER_MIGRATION_TARGET_CHANGED",
                "The verified temporary ledger disappeared before cutover",
            )
        })?
        .identity;
    let target = files.v4();
    input.control.check()?;
    if publish(input.temporary, &target).map_err(io)? == Publication::DestinationExists {
        return Ok(CutoverOutcome::DestinationExists);
    }
    if let Err(error) = directory_barrier(input.sync_directory, &files.directory) {
        withdraw(input, &target, published, Withdrawal::BeforeReadBack);
        return Err(io(error));
    }
    if let Err(error) = remove_if_exists(input.temporary) {
        LOGGER.warn(&format!(
            "Ledger migration published {} but kept its temporary name: {error}",
            target.display()
        ));
    }
    if let Err(failure) = confirm_published(&target, input.receipt) {
        withdraw(input, &target, published, Withdrawal::AfterReadBack);
        return Err(failure);
    }
    retire_legacy(input, &target, published)
}

fn confirm_published(target: &Path, receipt: &ReceiptRecord) -> Result<(), MigrationFailure> {
    confirm_published_with(target, receipt, read_published)
}

struct PublishedLedger {
    receipt: Option<ReceiptRecord>,
    current: Option<TranscriptView>,
    rows: u64,
}

fn read_published(db: &Connection) -> LedgerResult<PublishedLedger> {
    check_schema(db)?;
    let current = validated_current_view(&load_views(db)?)?;
    let rows = match &current {
        Some(view) => match ViewRows::open(db, view.view_id.as_str())? {
            Some(rows) => rows.last_ordinal()?,
            None => 0,
        },
        None => 0,
    };
    Ok(PublishedLedger {
        receipt: read_receipt(db)?,
        current,
        rows,
    })
}

fn confirm_published_with(
    target: &Path,
    receipt: &ReceiptRecord,
    read_back: impl FnOnce(&Connection) -> LedgerResult<PublishedLedger>,
) -> Result<(), MigrationFailure> {
    let unreadable = |error: Box<dyn std::error::Error>| {
        let failure = MigrationFailure::from_source(error.as_ref());
        if failure.kind == FailureKind::SourceCorrupt {
            return MigrationFailure::destination_conflict(
                "The published ledger does not open as the verified ledger",
            );
        }
        MigrationFailure::new(
            failure.kind,
            failure.code,
            "The published ledger could not be read back",
        )
    };
    let db = open_read_only(target).map_err(unreadable)?;
    let read = read_back(&db);
    let closed = db.close().map_err(|(_, error)| unreadable(as_error(error)));
    let found = read.map_err(unreadable)?;
    closed?;
    let view_matches = match &found.current {
        Some(view) => {
            view.view_id.as_str() == receipt.view_id
                && view.content_start_ordinal == receipt.content_start_ordinal
        }
        None => receipt.view_id.is_empty(),
    };
    if found.receipt.as_ref() == Some(receipt) && view_matches && found.rows == receipt.row_count {
        Ok(())
    } else {
        Err(MigrationFailure::destination_conflict(
            "The published ledger does not open as the verified ledger",
        ))
    }
}

fn retire_legacy(
    input: &CutoverInput<'_>,
    target: &Path,
    published: FileIdentity,
) -> Result<CutoverOutcome, MigrationFailure> {
    let io = |error: io::Error| MigrationFailure::from_io(&error);
    let files = input.files;
    if !is_published(target, published).map_err(io)? {
        return Err(MigrationFailure::destination_conflict(
            "The published ledger was replaced before the legacy ledger was retired",
        ));
    }
    if !files.source_stable(input.source).map_err(io)? {
        withdraw(input, target, published, Withdrawal::AfterReadBack);
        return Err(MigrationFailure::source_changed(
            "Legacy ledger changed after publication",
        ));
    }
    if let Err(error) = remove_database(&files.legacy()) {
        LOGGER.warn(&format!(
            "Ledger migration could not remove {}; recovery retries it later: {error}",
            files.legacy().display()
        ));
        return Ok(CutoverOutcome::Migrated {
            legacy_retired: false,
        });
    }
    if let Err(error) = directory_barrier(input.sync_directory, &files.directory) {
        LOGGER.warn(&format!(
            "Ledger migration removed {} but could not sync its directory: {error}",
            files.legacy().display()
        ));
    }
    Ok(CutoverOutcome::Migrated {
        legacy_retired: true,
    })
}

fn is_published(target: &Path, published: FileIdentity) -> io::Result<bool> {
    Ok(fingerprint(target)?.is_some_and(|found| found.identity == published && found.size > 0))
}

#[derive(PartialEq, Eq)]
enum Withdrawal {
    BeforeReadBack,
    AfterReadBack,
}

fn withdraw(input: &CutoverInput<'_>, target: &Path, published: FileIdentity, phase: Withdrawal) {
    match is_published(target, published) {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            LOGGER.error(&format!(
                "Ledger migration could not inspect its unconfirmed publication of {}: {error}",
                target.display()
            ));
            return;
        }
    }
    let withdrawn = withdraw_names(input, target, phase);
    if let Err(error) = withdrawn {
        LOGGER.error(&format!(
            "Ledger migration could not withdraw an unconfirmed publication of {}: {error}",
            target.display()
        ));
    }
}

fn withdraw_names(input: &CutoverInput<'_>, target: &Path, phase: Withdrawal) -> io::Result<()> {
    let [wal, shm, journal] = sqlite_sidecars(target);
    if non_empty_size(&wal)? != 0 || non_empty_size(&journal)? != 0 {
        return Err(io::Error::other(
            "The published ledger has non-empty sidecars",
        ));
    }
    let mut removed_sidecars = false;
    for sidecar in [&wal, &shm, &journal] {
        removed_sidecars |= remove_if_exists(sidecar)?;
    }
    if removed_sidecars || phase == Withdrawal::AfterReadBack {
        directory_barrier(input.sync_directory, &input.files.directory)?;
    }
    remove_if_exists(target)?;
    directory_barrier(input.sync_directory, &input.files.directory)
}

fn discard(temporary: &Path) {
    if let Err(error) = remove_database(temporary) {
        LOGGER.warn(&format!(
            "Ledger migration could not remove its temporary ledger {}: {error}",
            temporary.display()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_back_preserves_busy_and_disk_full_as_operational_errors() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("ledger-v4.sqlite");
        let locked = Connection::open(&target).unwrap();
        locked
            .execute_batch("CREATE TABLE synthetic(id INTEGER); BEGIN EXCLUSIVE;")
            .unwrap();
        let receipt = ReceiptRecord {
            view_id: String::new(),
            content_start_ordinal: 0,
            row_count: 0,
            rows_sha256: String::new(),
            migrated_at: String::new(),
        };
        let busy = confirm_published_with(&target, &receipt, |db| {
            db.busy_timeout(std::time::Duration::ZERO)
                .map_err(as_error)?;
            read_published(db)
        })
        .unwrap_err();
        assert_eq!(busy.kind, FailureKind::Transient);
        assert_eq!(busy.code, "SQLITE_BUSY");
        locked.execute_batch("ROLLBACK").unwrap();

        let full = confirm_published_with(&target, &receipt, |_| {
            Err(as_error(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
                None,
            )))
        })
        .unwrap_err();
        assert_eq!(full.kind, FailureKind::LowDisk);
    }
}
