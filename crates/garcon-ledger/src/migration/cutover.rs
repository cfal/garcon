use std::{io, path::Path};

use garcon_base::log::Logger;

use super::{
    LOGGER,
    failure::{FailureKind, MigrationFailure},
    files::{
        ChatFiles, Publication, SourceGeneration, directory_barrier, fingerprint, non_empty_size,
        publish, remove_database, remove_if_exists, sha256_file,
    },
    prepare::remove_placeholder,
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
    if !files.source_stable(input.source).map_err(io)? {
        return Err(MigrationFailure::source_changed(
            "Legacy ledger changed before cutover",
        ));
    }
    if sha256_file(input.temporary).map_err(io)? != input.temporary_sha256 {
        return Err(MigrationFailure::new(
            FailureKind::Transient,
            "LEDGER_MIGRATION_TARGET_CHANGED",
            "The verified temporary ledger changed before cutover",
        ));
    }
    let target = files.v4();
    if non_empty_size(&target).map_err(io)? > 0 || !remove_placeholder(files).map_err(io)? {
        return Ok(CutoverOutcome::DestinationExists);
    }
    if publish(input.temporary, &target).map_err(io)? == Publication::DestinationExists {
        return Ok(CutoverOutcome::DestinationExists);
    }
    if let Err(error) = directory_barrier(input.sync_directory, &files.directory) {
        withdraw(input.temporary, &target);
        return Err(io(error));
    }
    if let Err(error) = remove_if_exists(input.temporary) {
        LOGGER.warn(&format!(
            "Ledger migration published {} but kept its temporary name: {error}",
            target.display()
        ));
    }
    Ok(CutoverOutcome::Migrated {
        legacy_retired: retire_legacy(files, input.source, input.sync_directory),
    })
}

fn retire_legacy(
    files: &ChatFiles,
    source: &SourceGeneration,
    sync_directory: &super::DirectorySync,
) -> bool {
    match files.source_stable(source) {
        Ok(true) => {}
        Ok(false) => {
            LOGGER.warn(&format!(
                "Ledger migration kept {} because it changed after publication",
                files.legacy().display()
            ));
            return false;
        }
        Err(error) => {
            LOGGER.warn(&format!(
                "Ledger migration kept {} because its state could not be read: {error}",
                files.legacy().display()
            ));
            return false;
        }
    }
    if let Err(error) = remove_database(&files.legacy()) {
        LOGGER.warn(&format!(
            "Ledger migration could not remove {}; recovery retries it later: {error}",
            files.legacy().display()
        ));
        return false;
    }
    if let Err(error) = directory_barrier(sync_directory, &files.directory) {
        LOGGER.warn(&format!(
            "Ledger migration removed {} but could not sync its directory: {error}",
            files.legacy().display()
        ));
    }
    true
}

fn withdraw(temporary: &Path, target: &Path) {
    let ours = match (fingerprint(temporary), fingerprint(target)) {
        (Ok(Some(temporary)), Ok(Some(target))) => temporary.identity == target.identity,
        _ => false,
    };
    if ours && let Err(error) = remove_if_exists(target) {
        LOGGER.error(&format!(
            "Ledger migration could not withdraw an unsynced publication of {}: {error}",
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
