use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::{
    connection_setup::{check_legacy_schema, load_views, migrate_schema, validated_current_view},
    errors::LedgerError,
    sqlite_operations::as_error,
};

use super::{
    control::BuildControl,
    failure::MigrationFailure,
    files::{ChatFiles, SourceFingerprint, non_empty_size, sidecar},
};

const PREPARE_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);
const LEGACY_SCHEMA_VERSION: i64 = 3;
const REMOVABLE_EMPTY_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparedSource {
    Absent,
    DualFile,
    Empty {
        fingerprint: SourceFingerprint,
        removable: bool,
    },
    Ready {
        fingerprint: SourceFingerprint,
        source_bytes: u64,
    },
}

pub fn prepare_source(
    files: &ChatFiles,
    control: &BuildControl,
) -> Result<PreparedSource, MigrationFailure> {
    let io = |error: std::io::Error| MigrationFailure::from_io(&error);
    if files.directory_identity().map_err(io)?.is_none() {
        return Ok(PreparedSource::Absent);
    }
    files.sweep_temporary_files().map_err(io)?;
    let legacy = files.legacy();
    let legacy_bytes = non_empty_size(&legacy).map_err(io)?;
    if legacy_bytes == 0 {
        return Ok(PreparedSource::Absent);
    }
    if non_empty_size(&files.v4()).map_err(io)? > 0 {
        return Ok(PreparedSource::DualFile);
    }
    let source_bytes = legacy_bytes + non_empty_size(&sidecar(&legacy, "-wal")).map_err(io)?;
    let db = Connection::open_with_flags(
        &legacy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| MigrationFailure::from_source(as_error(error).as_ref()))?;
    let summary = control
        .watch(&db)
        .and_then(|()| recover_source(&db))
        .map_err(|failure| control.interrupted(failure));
    let closed = db
        .close()
        .map_err(|(_, error)| MigrationFailure::from_source(as_error(error).as_ref()));
    let summary = summary?;
    closed?;
    let fingerprint = files
        .source_fingerprint()
        .map_err(io)?
        .ok_or_else(|| MigrationFailure::source_changed("Legacy ledger disappeared"))?;
    if !files.source_unchanged(&fingerprint).map_err(io)? {
        return Err(MigrationFailure::source_changed(
            "Legacy ledger WAL still holds frames after recovery",
        ));
    }
    Ok(match summary {
        SourceSummary::Current => PreparedSource::Ready {
            fingerprint,
            source_bytes,
        },
        SourceSummary::Empty { views, rows } => PreparedSource::Empty {
            fingerprint,
            removable: views == 0 && rows == 0 && fingerprint.legacy.size <= REMOVABLE_EMPTY_BYTES,
        },
    })
}

enum SourceSummary {
    Current,
    Empty { views: i64, rows: i64 },
}

fn recover_source(db: &Connection) -> Result<SourceSummary, MigrationFailure> {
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
    let views = load_views(db).map_err(source)?;
    if validated_current_view(&views).map_err(source)?.is_some() {
        return Ok(SourceSummary::Current);
    }
    let rows = db
        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .map_err(|error| source(as_error(error)))?;
    Ok(SourceSummary::Empty {
        views: views.len() as i64,
        rows,
    })
}
