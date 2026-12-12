use std::{io, time::Duration};

use rusqlite::Connection;

use crate::{
    connection_setup::{
        check_legacy_schema, close_tracked_database, migrate_schema, open_legacy_writer,
    },
    errors::LedgerError,
    file_stat::{RegularFileProbe, probe_regular_file},
    sqlite_operations::as_error,
};

use super::{
    DirectorySync,
    control::BuildControl,
    failure::MigrationFailure,
    files::{
        ChatFiles, SourceGeneration, directory_barrier, non_empty_size, remove_if_exists,
        sqlite_sidecars, wal,
    },
};

const PREPARE_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);
const LEGACY_SCHEMA_VERSION: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FinalName {
    Free,
    Published,
    Occupied(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparedSource {
    Absent,
    DualFile,
    Ready {
        generation: SourceGeneration,
        source_bytes: u64,
    },
}

pub fn prepare_source(
    files: &ChatFiles,
    control: &BuildControl,
    sync_directory: &DirectorySync,
) -> Result<PreparedSource, MigrationFailure> {
    if files.directory_identity()?.is_none() {
        return Ok(PreparedSource::Absent);
    }
    files.sweep_temporary_files()?;
    let legacy = files.legacy();
    let legacy_bytes = non_empty_size(&legacy)?;
    if legacy_bytes == 0 {
        return Ok(PreparedSource::Absent);
    }
    match claim_final_name(files, sync_directory)? {
        FinalName::Free => {}
        FinalName::Published => return Ok(PreparedSource::DualFile),
        FinalName::Occupied(reason) => return Err(MigrationFailure::destination_conflict(reason)),
    }
    let source_bytes = legacy_bytes + non_empty_size(&wal(&legacy))?;
    let db = open_legacy_writer(&legacy)
        .map_err(|error| MigrationFailure::from_source(error.as_ref()))?;
    let recovered = control
        .watch(&db)
        .and_then(|()| recover_source(&db))
        .map_err(|failure| control.interrupted(failure));
    let closed = close_tracked_database(db)
        .map_err(|failure| MigrationFailure::from_source(as_error(failure.1).as_ref()));
    recovered?;
    closed?;
    let generation = files
        .source_generation()?
        .ok_or_else(|| MigrationFailure::source_changed("Legacy ledger disappeared"))?;
    if !files.source_stable(&generation)? {
        return Err(MigrationFailure::source_changed(
            "Legacy ledger still holds WAL or journal content after recovery",
        ));
    }
    Ok(PreparedSource::Ready {
        generation,
        source_bytes,
    })
}

pub(crate) fn claim_final_name(
    files: &ChatFiles,
    sync_directory: &DirectorySync,
) -> io::Result<FinalName> {
    let target = files.v4();
    let [wal, shm, journal] = sqlite_sidecars(&target);
    match probe_regular_file(&target)? {
        RegularFileProbe::NotRegular => Ok(FinalName::Occupied(
            "ledger-v4.sqlite is not a regular file",
        )),
        RegularFileProbe::Regular(1..) => Ok(FinalName::Published),
        RegularFileProbe::Regular(0) => {
            if non_empty_size(&wal)? > 0 || non_empty_size(&journal)? > 0 {
                return Ok(FinalName::Occupied(
                    "a zero-byte ledger-v4.sqlite has WAL or rollback journal content",
                ));
            }
            for sidecar in [&wal, &shm, &journal] {
                remove_if_exists(sidecar)?;
            }
            directory_barrier(sync_directory, &files.directory)?;
            remove_if_exists(&target)?;
            directory_barrier(sync_directory, &files.directory)?;
            Ok(FinalName::Free)
        }
        RegularFileProbe::Missing => {
            for sidecar in [&wal, &shm, &journal] {
                if exists(sidecar)? {
                    return Ok(FinalName::Occupied(
                        "ledger-v4.sqlite sidecar files exist without the database",
                    ));
                }
            }
            Ok(FinalName::Free)
        }
    }
}

fn exists(path: &std::path::Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn recover_source(db: &Connection) -> Result<(), MigrationFailure> {
    let source = |error: Box<dyn std::error::Error>| MigrationFailure::from_source(error.as_ref());
    db.busy_timeout(PREPARE_BUSY_TIMEOUT)
        .map_err(|error| source(as_error(error)))?;
    let version = check_legacy_schema(db).map_err(source)?;
    if version < LEGACY_SCHEMA_VERSION {
        migrate_schema(db, version).map_err(source)?;
    }
    let (busy, log, checkpointed) = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|error| source(as_error(error)))?;
    if busy != 0 || (log >= 0 && log != checkpointed) {
        return Err(source(Box::new(LedgerError::IncompleteCheckpoint {
            busy_frames: busy,
            log_frames: log,
            checkpointed_frames: checkpointed,
        })));
    }
    Ok(())
}
