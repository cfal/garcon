use std::{io, time::Duration};

use rusqlite::{Connection, OpenFlags};

use crate::{
    connection_setup::{check_legacy_schema, migrate_schema},
    errors::LedgerError,
    sqlite_operations::as_error,
};

use super::{
    control::BuildControl,
    failure::MigrationFailure,
    files::{ChatFiles, SourceGeneration, non_empty_size, remove_database, wal},
};

const PREPARE_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);
const LEGACY_SCHEMA_VERSION: i64 = 3;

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
) -> Result<PreparedSource, MigrationFailure> {
    let io = |error: io::Error| MigrationFailure::from_io(&error);
    if files.directory_identity().map_err(io)?.is_none() {
        return Ok(PreparedSource::Absent);
    }
    files.sweep_temporary_files().map_err(io)?;
    let legacy = files.legacy();
    let legacy_bytes = non_empty_size(&legacy).map_err(io)?;
    if legacy_bytes == 0 {
        return Ok(PreparedSource::Absent);
    }
    if non_empty_size(&files.v4()).map_err(io)? > 0 || !remove_placeholder(files).map_err(io)? {
        return Ok(PreparedSource::DualFile);
    }
    let source_bytes = legacy_bytes + non_empty_size(&wal(&legacy)).map_err(io)?;
    let db = Connection::open_with_flags(
        &legacy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| MigrationFailure::from_source(as_error(error).as_ref()))?;
    let recovered = control
        .watch(&db)
        .and_then(|()| recover_source(&db))
        .map_err(|failure| control.interrupted(failure));
    let closed = db
        .close()
        .map_err(|(_, error)| MigrationFailure::from_source(as_error(error).as_ref()));
    recovered?;
    closed?;
    let generation = files
        .source_generation()
        .map_err(io)?
        .ok_or_else(|| MigrationFailure::source_changed("Legacy ledger disappeared"))?;
    if !files.source_stable(&generation).map_err(io)? {
        return Err(MigrationFailure::source_changed(
            "Legacy ledger still holds WAL or journal content after recovery",
        ));
    }
    Ok(PreparedSource::Ready {
        generation,
        source_bytes,
    })
}

pub fn remove_placeholder(files: &ChatFiles) -> io::Result<bool> {
    let target = files.v4();
    if !std::fs::exists(&target)? {
        return Ok(true);
    }
    if non_empty_size(&target)? > 0 || non_empty_size(&wal(&target))? > 0 {
        return Ok(false);
    }
    remove_database(&target)?;
    Ok(true)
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
