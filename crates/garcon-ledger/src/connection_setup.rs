use std::{
    collections::HashSet,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::LazyLock,
    time::Instant,
};

use garcon_base::{
    event_loop_stalls::STALL_REPORT_THRESHOLD_MS,
    log::{Logger, ScopedLogger, create_logger},
    private_file,
};
use indexmap::IndexMap;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, config::DbConfig, params};
use serde::Serialize;

use crate::{
    connection_entry::{
        ConnectionCloseAttempt, ConnectionEntry, ConnectionMemory, LedgerDatabase, ViewRecord,
    },
    contracts::{TranscriptView, TranscriptViewId, TranscriptViewStatus, transcript_view_id},
    directories::{
        LedgerFormat, SQLITE_SIDECAR_SUFFIXES, ensure_ledger_chat_directory,
        existing_ledger_chat_directory, prepare_v4_file, repair_sqlite_sidecars,
        resolve_ledger_file,
    },
    errors::LedgerError,
    input_composition::ResendCache,
    ledger_v4,
    session_query::SESSION_INDEX_SQL,
    sqlite_operations::{
        LedgerResult, SqliteError, StorageError, as_error, next_ordinal, non_negative_integer,
        run_query, run_transaction,
    },
    ticket_outcome_query::TICKET_OUTCOME_INDEX_SQL,
};

pub(crate) const LEGACY_LEDGER_SCHEMA_VERSION: i64 = 3;
static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger:open"));

const CREATE_SCHEMA_SQL: &str = "
      CREATE TABLE transcript_views (
        view_id               TEXT PRIMARY KEY,
        status                TEXT NOT NULL CHECK (status IN ('current', 'staging')),
        created_at            TEXT NOT NULL,
        content_start_ordinal INTEGER NOT NULL
      ) STRICT;

      CREATE UNIQUE INDEX transcript_one_current
        ON transcript_views(status)
        WHERE status = 'current';

      CREATE TABLE transcript_rows (
        view_id           TEXT NOT NULL
                          REFERENCES transcript_views(view_id) ON DELETE CASCADE,
        ordinal           INTEGER NOT NULL,
        kind              TEXT NOT NULL,
        at                TEXT NOT NULL,
        client_message_id TEXT,
        payload_json      TEXT NOT NULL,
        PRIMARY KEY (view_id, ordinal)
      ) WITHOUT ROWID, STRICT;

      CREATE UNIQUE INDEX transcript_submission
        ON transcript_rows(view_id, client_message_id)
        WHERE client_message_id IS NOT NULL;
    ";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LedgerSynchronous {
    #[default]
    Normal,
    Full,
}

pub fn open_connection(
    root_directory: &str,
    chat_id: &str,
    synchronous: LedgerSynchronous,
    retained_staging_views: &HashSet<String>,
) -> LedgerResult<ConnectionEntry> {
    open_connection_with_resend(
        root_directory,
        chat_id,
        synchronous,
        retained_staging_views,
        &mut ShippingObserver::default(),
        false,
    )
}

pub(crate) trait OpenObserver {
    fn around_open_io(
        &mut self,
        db: &Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()>;
    fn slow_open(&mut self, line: &str);
}

#[derive(Default)]
pub(crate) struct ShippingObserver {
    #[cfg(feature = "test-support")]
    database: Option<std::path::PathBuf>,
}

impl OpenObserver for ShippingObserver {
    fn around_open_io(
        &mut self,
        db: &Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        #[cfg(feature = "test-support")]
        let operation = {
            self.database = db.path().map(std::path::PathBuf::from);
            crate::storage_gate::enter_db_io(crate::storage_gate::IoKind::ColdOpen, db)
        };
        #[cfg(not(feature = "test-support"))]
        let _ = db;
        let result = run();
        #[cfg(feature = "test-support")]
        operation.finish(result.is_ok());
        result
    }

    fn slow_open(&mut self, line: &str) {
        #[cfg(feature = "test-support")]
        if let Some(database) = &self.database {
            crate::storage_gate::slow_open(line, database);
        }
        LOGGER.warn(line);
    }
}

pub(crate) fn open_connection_observed(
    root_directory: &str,
    chat_id: &str,
    synchronous: LedgerSynchronous,
    retained_staging_views: &HashSet<String>,
    observer: &mut impl OpenObserver,
) -> LedgerResult<ConnectionEntry> {
    open_connection_with_resend(
        root_directory,
        chat_id,
        synchronous,
        retained_staging_views,
        observer,
        true,
    )
}

fn open_connection_with_resend(
    root_directory: &str,
    chat_id: &str,
    synchronous: LedgerSynchronous,
    retained_staging_views: &HashSet<String>,
    observer: &mut impl OpenObserver,
    managed: bool,
) -> LedgerResult<ConnectionEntry> {
    measure_open(&Instant::now, observer, |timings, observer| {
        let mut entry = open_connection_timed(
            root_directory,
            chat_id,
            synchronous,
            retained_staging_views,
            observer,
            timings,
        )?;
        if managed
            && let Some(view) = &entry.current
            && let Ok(cache) = timings.measure("resendTail", || {
                ResendCache::load(entry.database(), &view.view_id, entry.next_ordinal - 1)
            })
        {
            *entry.memory.resend.get_mut() = cache;
        }
        if managed {
            timings
                .measure("warmWriter", || configure_warm_writer(&entry.db))
                .map_err(as_error)?;
        }
        Ok(entry)
    })
}

fn open_connection_timed(
    root_directory: &str,
    chat_id: &str,
    synchronous: LedgerSynchronous,
    retained_staging_views: &HashSet<String>,
    observer: &mut impl OpenObserver,
    timings: &mut OpenTimings<'_>,
) -> LedgerResult<ConnectionEntry> {
    let (directory, file) = timings.measure("directoryAndMetadata", || {
        if let Some(directory) = existing_ledger_chat_directory(root_directory, chat_id)? {
            let file = resolve_ledger_file(&directory)?;
            if file.format == LedgerFormat::Legacy {
                return Ok((directory, file));
            }
        }
        let directory = ensure_ledger_chat_directory(root_directory, chat_id)?;
        let file = resolve_ledger_file(&directory)?;
        Ok::<_, Box<dyn std::error::Error>>((directory, file))
    })?;
    let file = if file.format == LedgerFormat::V4 {
        timings.measure("permissions", || {
            prepare_v4_file(&file.path, !file.existed)?;
            resolve_ledger_file(&directory)
        })?
    } else {
        file
    };
    let database_path = &file.path;
    let flags = match file.format {
        LedgerFormat::Legacy => OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        LedgerFormat::V4 => OpenFlags::default(),
    };
    let mut db = timings.measure("sqliteOpen", || open_tracked_database(database_path, flags))?;
    match (file.format, file.existed) {
        (LedgerFormat::Legacy, _) => {
            timings
                .measure("busyTimeout", || {
                    observer.around_open_io(&db, || configure_preserving_wal(&db))
                })
                .map_err(as_error)?;
            let needs_writer = match timings.measure("schema", || check_legacy_schema(&db)) {
                Ok(version) => version < LEGACY_LEDGER_SCHEMA_VERSION,
                Err(StorageError::Sqlite(error)) if error.needs_rollback() => true,
                Err(error) => return Err(error.into()),
            };
            if needs_writer {
                timings.measure("legacyProbeClose", || {
                    close_tracked_database(db).map_err(|failure| as_error(failure.1))
                })?;
                timings.measure("indexMigration", || {
                    recover_and_upgrade_legacy(database_path)
                })?;
                db = timings
                    .measure("sqliteOpen", || open_tracked_database(database_path, flags))?;
                timings
                    .measure("busyTimeout", || configure_preserving_wal(&db))
                    .map_err(as_error)?;
                if timings.measure("schema", || check_legacy_schema(&db))?
                    != LEGACY_LEDGER_SCHEMA_VERSION
                {
                    return Err(LedgerError::Schema(
                        "Legacy transcript ledger index upgrade did not persist".into(),
                    )
                    .into());
                }
            }
        }
        (LedgerFormat::V4, true) => {
            configure_connection(&db, synchronous, observer, timings)?;
            timings.measure("schema", || ledger_v4::schema::check_schema(&db))?;
        }
        (LedgerFormat::V4, false) => {
            timings.measure("autoVacuum", || prepare_empty_ledger(&mut db))?;
            configure_connection(&db, synchronous, observer, timings)?;
            timings.measure("schema", || ledger_v4::schema::create_schema(&db))?;
        }
    }
    let (views, current) = timings.measure("currentView", || {
        let views = load_views(&db)?;
        let current = validated_current_view(&views)?;
        Ok::<_, Box<dyn std::error::Error>>((views, current))
    })?;
    let mut memory = Box::<ConnectionMemory>::default();
    let database = LedgerDatabase::new(&db, file.format, &memory.decoder);
    let ordinal = match &current {
        Some(view) => timings.measure("nextOrdinal", || match file.format {
            LedgerFormat::V4 => run_query(&db, |_| -> Result<u64, StorageError> {
                let layout = database
                    .view_rows(view.view_id.as_str())?
                    .ok_or_else(|| LedgerError::Schema("Transcript view is missing".into()))?
                    .validated_layout()?;
                memory.maintenance.tail_rows = layout.tail_rows;
                memory.maintenance.tail_bytes = layout.tail_bytes;
                Ok(layout.head + 1)
            })
            .map_err(Into::into),
            LedgerFormat::Legacy => next_ordinal(database, view.view_id.as_str()),
        })?,
        None => 1,
    };
    if file.format == LedgerFormat::V4 {
        crate::migration::validate_pending_migration(
            &db,
            Path::new(&directory),
            current.as_ref(),
            ordinal - 1,
        )?;
        timings.measure("stagingCleanup", || {
            clean_staging_views(&db, views, retained_staging_views)
        })?;
        memory.maintenance.freelist_pages = timings.measure("maintenance", || {
            if !ledger_v4::reclaims_free_pages(&db)? {
                LOGGER.warn(&format!(
                    "Transcript ledger for {chat_id} is not in incremental auto-vacuum mode; idle maintenance cannot reclaim its free pages"
                ));
            }
            ledger_v4::freelist_pages(&db)
        })?;
    }
    Ok(ConnectionEntry {
        chat_id: chat_id.into(),
        directory,
        db,
        format: file.format,
        current,
        next_ordinal: ordinal,
        memory,
    })
}

fn open_tracked_database(path: &Path, flags: OpenFlags) -> Result<Connection, StorageError> {
    #[cfg(feature = "test-support")]
    {
        crate::storage_gate::sqlite_open_started();
        crate::storage_gate::sqlite_entry("open", path);
    }
    let db = Connection::open_with_flags(path, flags).map_err(StorageError::sqlite)?;
    #[cfg(feature = "test-support")]
    let db = {
        let mut db = db;
        crate::storage_gate::track_handle(&mut db);
        db
    };
    Ok(db)
}

pub(crate) const OFF_LOOP_BUSY_TIMEOUT: std::time::Duration =
    std::time::Duration::from_millis(5_000);

pub(crate) fn configure_warm_writer(db: &Connection) -> rusqlite::Result<()> {
    db.busy_timeout(std::time::Duration::ZERO)?;
    db.pragma_update(None, "wal_autocheckpoint", 0)
}

pub(crate) fn restore_checked_out_writer(
    db: &Connection,
) -> Result<(), crate::blocking_store::OpenFailure> {
    use crate::blocking_store::OpenFailure;
    match garcon_base::panic_containment::contain_sync("ledger.restore_warm_writer", || {
        run_query(db, configure_warm_writer).map_err(|error| OpenFailure::capture(error.into()))
    }) {
        Ok(result) => result,
        Err(report) => {
            report.log(&*LOGGER, "Ledger warm writer restoration panicked");
            Err(OpenFailure::capture(
                LedgerError::Ledger("Transcript warm writer restoration panicked".into()).into(),
            ))
        }
    }
}

fn prepare_empty_ledger(db: &mut Connection) -> Result<(), StorageError> {
    let transaction = db.transaction().map_err(StorageError::sqlite)?;
    ledger_v4::schema::prepare_new_file(&transaction).map_err(StorageError::sqlite)?;
    transaction.rollback().map_err(StorageError::sqlite)?;
    if !ledger_v4::reclaims_free_pages(db)? {
        ledger_v4::schema::prepare_new_file(db).map_err(StorageError::sqlite)?;
    }
    Ok(())
}

fn configure_connection(
    db: &Connection,
    synchronous: LedgerSynchronous,
    observer: &mut impl OpenObserver,
    timings: &mut OpenTimings<'_>,
) -> Result<(), StorageError> {
    timings
        .measure("busyTimeout", || {
            db.execute_batch("PRAGMA busy_timeout = 5000")
        })
        .map_err(StorageError::sqlite)?;
    timings
        .measure("journalMode", || {
            observer.around_open_io(db, || db.execute_batch("PRAGMA journal_mode = WAL"))
        })
        .map_err(StorageError::sqlite)?;
    timings
        .measure("synchronous", || {
            db.execute_batch(match synchronous {
                LedgerSynchronous::Normal => "PRAGMA synchronous = NORMAL",
                LedgerSynchronous::Full => "PRAGMA synchronous = FULL",
            })
        })
        .map_err(StorageError::sqlite)?;
    timings
        .measure("foreignKeys", || {
            db.execute_batch("PRAGMA foreign_keys = ON")
        })
        .map_err(StorageError::sqlite)
}

pub fn create_legacy_schema(db: &Connection) -> Result<(), StorageError> {
    run_transaction(db, || {
        db.execute_batch(CREATE_SCHEMA_SQL)
            .map_err(StorageError::sqlite)?;
        db.execute_batch(TICKET_OUTCOME_INDEX_SQL)
            .map_err(StorageError::sqlite)?;
        db.execute_batch(SESSION_INDEX_SQL)
            .map_err(StorageError::sqlite)?;
        db.execute_batch("PRAGMA user_version = 3")
            .map_err(StorageError::sqlite)
    })
    .map_err(Into::into)
}

pub(crate) fn check_legacy_schema(db: &Connection) -> Result<i64, StorageError> {
    check_schema_tables(
        db,
        1..=LEGACY_LEDGER_SCHEMA_VERSION,
        ["transcript_views", "transcript_rows"],
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name IN ('transcript_views', 'transcript_rows')",
    )
}

pub(crate) fn check_schema_tables<const N: usize>(
    db: &Connection,
    supported: std::ops::RangeInclusive<i64>,
    tables: [&str; N],
    sql: &str,
) -> Result<i64, StorageError> {
    let version = db
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .optional()
        .map_err(StorageError::sqlite)?
        .unwrap_or(0);
    if !supported.contains(&version) {
        return Err(LedgerError::Schema(format!(
            "Unsupported transcript ledger schema version {version}"
        ))
        .into());
    }
    let mut required = HashSet::from(tables);
    let mut statement = db.prepare_cached(sql).map_err(StorageError::sqlite)?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(StorageError::sqlite)?;
    for name in names {
        required.remove(name.map_err(StorageError::sqlite)?.as_str());
    }
    if !required.is_empty() {
        return Err(LedgerError::Schema("Transcript ledger schema is incomplete".into()).into());
    }
    Ok(version)
}

pub(crate) fn open_read_only(path: &std::path::Path) -> Result<Connection, StorageError> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(StorageError::sqlite)?;
    if let Err(error) = configure_preserving_wal(&db) {
        let _ = db.close();
        return Err(StorageError::sqlite(error));
    }
    Ok(db)
}

fn configure_preserving_wal(db: &Connection) -> rusqlite::Result<()> {
    db.busy_timeout(OFF_LOOP_BUSY_TIMEOUT)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map(|_| ())
}

pub(crate) fn open_legacy_writer(path: &Path) -> Result<Connection, StorageError> {
    private_file::repair_read_only(path)?;
    repair_sqlite_sidecars(path, &SQLITE_SIDECAR_SUFFIXES)?;
    open_tracked_database(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

fn recover_and_upgrade_legacy(path: &Path) -> Result<(), StorageError> {
    let db = open_legacy_writer(path)?;
    let upgraded = (|| {
        configure_preserving_wal(&db).map_err(StorageError::sqlite)?;
        let version = check_legacy_schema(&db)?;
        if version < LEGACY_LEDGER_SCHEMA_VERSION {
            migrate_schema(&db, version)?;
        }
        Ok(())
    })();
    let closed = close_tracked_database(db).map_err(|failure| StorageError::sqlite(failure.1));
    upgraded.and(closed)
}

pub(crate) fn migrate_schema(db: &Connection, version: i64) -> Result<(), StorageError> {
    run_transaction(db, || {
        if version < 2 {
            db.execute_batch(TICKET_OUTCOME_INDEX_SQL)
                .map_err(StorageError::sqlite)?;
        }
        db.execute_batch(SESSION_INDEX_SQL)
            .map_err(StorageError::sqlite)?;
        db.execute_batch("PRAGMA user_version = 3")
            .map_err(StorageError::sqlite)
    })
    .map_err(Into::into)
}

fn clean_staging_views(
    db: &Connection,
    views: Vec<ViewRecord>,
    retained_staging_views: &HashSet<String>,
) -> Result<(), StorageError> {
    for view in views {
        if view.status != "staging" || retained_staging_views.contains(&view.view_id) {
            continue;
        }
        let seq = ledger_v4::require_view_seq(db, &view.view_id)?;
        while !run_transaction(db, || ledger_v4::delete_view_storage_batch(db, seq))? {}
        db.prepare_cached("DELETE FROM transcript_views WHERE status = 'staging' AND view_id = ?")
            .and_then(|mut statement| statement.execute([view.view_id]))
            .map_err(StorageError::sqlite)?;
    }
    Ok(())
}

struct OpenTimings<'a> {
    now: &'a dyn Fn() -> Instant,
    phases_ms: IndexMap<&'static str, f64>,
}

impl OpenTimings<'_> {
    fn measure<T>(&mut self, phase: &'static str, work: impl FnOnce() -> T) -> T {
        let started = (self.now)();
        let result = work();
        let elapsed = (self.now)() - started;
        *self.phases_ms.entry(phase).or_default() += elapsed.as_secs_f64() * 1000.0;
        result
    }
}

fn measure_open<T, O: OpenObserver>(
    now: &dyn Fn() -> Instant,
    observer: &mut O,
    work: impl FnOnce(&mut OpenTimings<'_>, &mut O) -> LedgerResult<T>,
) -> LedgerResult<T> {
    let started = now();
    let mut timings = OpenTimings {
        now,
        phases_ms: IndexMap::new(),
    };
    let result = work(&mut timings, observer);
    let wall_ms = (now() - started).as_secs_f64() * 1000.0;
    if wall_ms >= STALL_REPORT_THRESHOLD_MS {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct SlowOpen<'a> {
            wall_ms: f64,
            phases_ms: &'a IndexMap<&'static str, f64>,
            succeeded: bool,
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Ok(payload) = serde_json::to_string(&SlowOpen {
                wall_ms,
                phases_ms: &timings.phases_ms,
                succeeded: result.is_ok(),
            }) {
                observer.slow_open(&format!("Slow ledger open {payload}"));
            }
        }));
    }
    result
}

#[cfg(test)]
mod tests;

pub fn load_views(db: &Connection) -> Result<Vec<ViewRecord>, StorageError> {
    run_query(db, |db| {
        let mut statement = db.prepare_cached(
            "
      SELECT view_id, status, created_at, content_start_ordinal
      FROM transcript_views
    ",
        )?;
        statement
            .query_map([], view_from_row)?
            .collect::<rusqlite::Result<_>>()
    })
    .map_err(Into::into)
}

pub fn validated_current_view(
    views: &[ViewRecord],
) -> Result<Option<TranscriptView>, StorageError> {
    let mut current = views.iter().filter(|view| view.status == "current");
    let first = current.next();
    if current.next().is_some() {
        return Err(LedgerError::Schema(
            "Established transcript ledger must have exactly one current view".into(),
        )
        .into());
    }
    first.map(to_view).transpose()
}

pub fn rehydrate_connection(entry: &mut ConnectionEntry) -> LedgerResult<()> {
    let current = validated_current_view(&load_views(&entry.db)?)?;
    let ordinal = match &current {
        Some(view) => next_ordinal(entry.database(), view.view_id.as_str())?,
        None => 1,
    };
    if entry.next_ordinal != ordinal
        || entry.current.as_ref().map(|view| &view.view_id)
            != current.as_ref().map(|view| &view.view_id)
    {
        *entry.memory.resend.get_mut() = ResendCache::default();
    }
    entry.current = current;
    entry.next_ordinal = ordinal;
    Ok(())
}

pub(crate) fn rehydrate_checked_out_connection(entry: &mut ConnectionEntry) -> LedgerResult<()> {
    rehydrate_connection(entry)?;
    if let Some(view) = &entry.current
        && !entry
            .memory
            .resend
            .get_mut()
            .covers_tip(&view.view_id, entry.next_ordinal - 1)
        && let Ok(resend) =
            ResendCache::load(entry.database(), &view.view_id, entry.next_ordinal - 1)
    {
        *entry.memory.resend.get_mut() = resend;
    }
    Ok(())
}

pub fn view_record(
    db: &Connection,
    view_id: &TranscriptViewId,
    status: &str,
) -> Result<Option<ViewRecord>, StorageError> {
    run_query(db, |db| {
        db.prepare_cached(
            "
      SELECT view_id, status, created_at, content_start_ordinal
      FROM transcript_views WHERE view_id = ? AND status = ?
    ",
        )?
        .query_row(params![view_id.as_str(), status], view_from_row)
        .optional()
    })
    .map_err(Into::into)
}

fn view_from_row(row: &Row<'_>) -> rusqlite::Result<ViewRecord> {
    Ok(ViewRecord {
        view_id: row.get(0)?,
        status: row.get(1)?,
        created_at: row.get(2)?,
        content_start_ordinal: non_negative_integer(row.get(3)?, 3)?,
    })
}

pub fn to_view(record: &ViewRecord) -> Result<TranscriptView, StorageError> {
    let view_id = transcript_view_id(&record.view_id)?;
    let status = match record.status.as_str() {
        "current" => TranscriptViewStatus::Current,
        "staging" => TranscriptViewStatus::Staging,
        unknown => {
            return Err(
                LedgerError::Schema(format!("Invalid transcript view status {unknown}")).into(),
            );
        }
    };
    Ok(TranscriptView {
        view_id,
        status,
        created_at: record.created_at.clone(),
        content_start_ordinal: record.content_start_ordinal,
    })
}

#[derive(Clone, Copy)]
pub(crate) enum CloseStaging {
    Preserve,
    DiscardAbandoned,
    EvictIdle,
}

impl CloseStaging {
    pub(crate) fn for_retained(had_retained: bool) -> Self {
        if had_retained {
            Self::DiscardAbandoned
        } else {
            Self::Preserve
        }
    }
}

pub fn close_connection(entry: ConnectionEntry) -> ConnectionCloseAttempt {
    close_connection_with_staging(entry, CloseStaging::Preserve)
}

pub(crate) fn close_connection_with_staging(
    entry: ConnectionEntry,
    staging: CloseStaging,
) -> ConnectionCloseAttempt {
    let writable = entry.format == LedgerFormat::V4;
    if writable
        && matches!(staging, CloseStaging::DiscardAbandoned)
        && let Err(error) = load_views(&entry.db)
            .and_then(|views| clean_staging_views(&entry.db, views, &HashSet::new()))
            .map_err(Box::<dyn std::error::Error>::from)
    {
        LOGGER.warn(&format!(
            "Abandoned transcript view cleanup before close failed: {error}"
        ));
    }
    let checkpoint_failure = if writable {
        match staging {
            CloseStaging::EvictIdle => try_truncate_wal(&entry.db).err(),
            CloseStaging::Preserve | CloseStaging::DiscardAbandoned => {
                #[cfg(feature = "test-support")]
                crate::storage_gate::sqlite_db_entry("passiveCheckpoint", &entry.db);
                entry
                    .db
                    .execute_batch("PRAGMA wal_checkpoint(PASSIVE)")
                    .err()
            }
        }
    } else {
        None
    }
    .map(as_error);
    match close_tracked_database(entry.db).map_err(|failure| *failure) {
        Ok(()) => ConnectionCloseAttempt::Closed { checkpoint_failure },
        Err((db, failure)) => ConnectionCloseAttempt::Failed {
            entry: Box::new(ConnectionEntry { db, ..entry }),
            failure: SqliteError::new(failure),
        },
    }
}

pub(crate) fn truncate_checkpoint_frames(db: &Connection) -> Result<(i64, i64, i64), StorageError> {
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .map_err(StorageError::sqlite)
}

pub(crate) fn try_truncate_wal(db: &Connection) -> rusqlite::Result<bool> {
    db.busy_timeout(std::time::Duration::ZERO)?;
    #[cfg(feature = "test-support")]
    crate::storage_gate::sqlite_db_entry("truncateCheckpoint", db);
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|busy| busy == 0)
}

pub(crate) fn close_tracked_database(
    db: Connection,
) -> Result<(), Box<(Connection, rusqlite::Error)>> {
    #[cfg(feature = "test-support")]
    {
        crate::storage_gate::sqlite_close_started();
        crate::storage_gate::close_handle(db)
    }
    #[cfg(not(feature = "test-support"))]
    db.close().map_err(Box::new)
}
