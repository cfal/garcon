use std::{io, path::Path};

use garcon_base::log::Logger;

use crate::{
    connection_setup::{load_views, validated_current_view},
    ledger_v4::{ViewRows, schema::check_schema},
    sqlite_operations::as_error,
};

use super::{
    LOGGER,
    builder::ReceiptRecord,
    failure::{FailureKind, MigrationFailure},
    files::{
        ChatFiles, FileIdentity, Publication, SourceGeneration, directory_barrier, fingerprint,
        non_empty_size, publish, remove_database, remove_if_exists, sha256_file, sqlite_sidecars,
        wal,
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
    if sha256_file(input.temporary)? != input.temporary_sha256 {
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
    if publish(input.temporary, &target).map_err(io)? == Publication::DestinationExists {
        return Ok(CutoverOutcome::DestinationExists);
    }
    if let Err(error) = directory_barrier(input.sync_directory, &files.directory) {
        withdraw(&target, published);
        return Err(io(error));
    }
    if let Err(error) = remove_if_exists(input.temporary) {
        LOGGER.warn(&format!(
            "Ledger migration published {} but kept its temporary name: {error}",
            target.display()
        ));
    }
    if let Err(failure) = confirm_published(&target, input.receipt) {
        withdraw(&target, published);
        return Err(failure);
    }
    retire_legacy(input, &target, published)
}

fn confirm_published(target: &Path, receipt: &ReceiptRecord) -> Result<(), MigrationFailure> {
    let unreadable = |error: Box<dyn std::error::Error>| {
        let failure = MigrationFailure::from_target(error.as_ref());
        MigrationFailure::new(
            failure.kind,
            failure.code,
            "The published ledger could not be read back",
        )
    };
    let db = open_read_only(target).map_err(unreadable)?;
    let read = (|| {
        check_schema(&db)?;
        let current = validated_current_view(&load_views(&db)?)?;
        let rows = match &current {
            Some(view) => match ViewRows::open(&db, view.view_id.as_str())? {
                Some(rows) => rows.last_ordinal()?,
                None => 0,
            },
            None => 0,
        };
        Ok::<_, Box<dyn std::error::Error>>((read_receipt(&db)?, current, rows))
    })();
    let closed = db.close().map_err(|(_, error)| unreadable(as_error(error)));
    let (found, current, rows) = match read {
        Ok(read) => read,
        Err(_) => {
            return Err(MigrationFailure::destination_conflict(
                "The published ledger does not open as the verified ledger",
            ));
        }
    };
    closed?;
    let view_matches = match &current {
        Some(view) => {
            view.view_id.as_str() == receipt.view_id
                && view.content_start_ordinal == receipt.content_start_ordinal
        }
        None => receipt.view_id.is_empty(),
    };
    if found.as_ref() == Some(receipt) && view_matches && rows == receipt.row_count {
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
        withdraw(target, published);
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

fn withdraw(target: &Path, published: FileIdentity) {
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
    let withdrawn = remove_if_exists(target).and_then(|_| {
        let [_, shm, journal] = sqlite_sidecars(target);
        if non_empty_size(&wal(target))? == 0 {
            remove_if_exists(&wal(target))?;
        }
        remove_if_exists(&shm)?;
        if non_empty_size(&journal)? == 0 {
            remove_if_exists(&journal)?;
        }
        Ok(())
    });
    if let Err(error) = withdrawn {
        LOGGER.error(&format!(
            "Ledger migration could not withdraw an unconfirmed publication of {}: {error}",
            target.display()
        ));
    }
}

fn discard(temporary: &Path) {
    if let Err(error) = remove_database(temporary) {
        LOGGER.warn(&format!(
            "Ledger migration could not remove its temporary ledger {}: {error}",
            temporary.display()
        ));
    }
}
