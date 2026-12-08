use std::{
    collections::HashSet,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::LazyLock,
    time::Instant,
};

use garcon_base::{
    event_loop_stalls::STALL_REPORT_THRESHOLD_MS,
    log::{Logger, ScopedLogger, create_logger},
};
use garcon_js::path::native;
use indexmap::IndexMap;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::{
    connection_entry::{ConnectionCloseAttempt, ConnectionEntry, ViewRecord},
    contracts::{TranscriptView, TranscriptViewId, TranscriptViewStatus, transcript_view_id},
    directories::{chmod, ensure_ledger_chat_directory},
    errors::LedgerError,
    file_stat::stat_size_if_exists,
    input_composition::ResendCache,
    session_query::SESSION_INDEX_SQL,
    sqlite_operations::{
        LedgerResult, SqliteError, as_error, next_ordinal, non_negative_integer, run_query,
        run_transaction,
    },
    ticket_outcome_query::TICKET_OUTCOME_INDEX_SQL,
};

const LEDGER_SCHEMA_VERSION: i64 = 3;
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
        &mut ShippingObserver,
        false,
    )
}

/// Observes one ledger open: it wraps the journal-mode pragma, inside that
/// phase's measurement, and receives the open's slow-open diagnostic.
pub(crate) trait OpenObserver {
    fn around_journal_mode(
        &mut self,
        db: &Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()>;
    fn slow_open(&mut self, line: &str);
}

/// Runs the pragma and logs the diagnostic, as every shipping open does. With
/// `test-support`, both also feed the storage decision gate's receipts.
pub(crate) struct ShippingObserver;

impl OpenObserver for ShippingObserver {
    fn around_journal_mode(
        &mut self,
        db: &Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        #[cfg(feature = "test-support")]
        let timing = crate::storage_gate::enter_io(crate::storage_gate::IoKind::ColdOpen, db);
        #[cfg(not(feature = "test-support"))]
        let _ = db;
        let result = run();
        #[cfg(feature = "test-support")]
        if let Some(timing) = timing {
            timing.finish(result.is_ok());
        }
        result
    }

    fn slow_open(&mut self, line: &str) {
        #[cfg(feature = "test-support")]
        crate::storage_gate::slow_open(line);
        LOGGER.warn(line);
    }
}

/// Runs [`open_connection`] under `observer`.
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
        if managed && let Some(view) = &entry.current {
            // Only the serving read/write boundary may fence a corrupt row.
            if let Ok(cache) = timings.measure("resendTail", || {
                ResendCache::load(&entry.db, &view.view_id, entry.next_ordinal - 1)
            }) {
                *entry.memory.resend.get_mut() = cache;
            }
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
    let (directory, database_path, existed) = timings.measure("directoryAndMetadata", || {
        let directory = ensure_ledger_chat_directory(root_directory, chat_id)?;
        let database_path = native::join(&[&directory, "ledger.sqlite"]);
        let existed = stat_size_if_exists(&database_path)?.unwrap_or(0) > 0;
        Ok::<_, Box<dyn std::error::Error>>((directory, database_path, existed))
    })?;
    let db = timings
        .measure("sqliteOpen", || {
            #[cfg(feature = "test-support")]
            {
                crate::storage_gate::sqlite_open_started();
                crate::storage_gate::sqlite_entry("open");
            }
            Connection::open(&database_path)
        })
        .map_err(as_error)?;
    #[cfg(feature = "test-support")]
    let db = {
        let mut db = db;
        crate::storage_gate::track_handle(&mut db);
        db
    };
    configure_connection(&db, synchronous, observer, timings)?;
    if existed {
        let version = timings.measure("schema", || check_schema(&db))?;
        if version < LEDGER_SCHEMA_VERSION {
            timings.measure("indexMigration", || migrate_schema(&db, version))?;
        }
    } else {
        timings.measure("schema", || create_schema(&db))?;
    }
    let (views, current) = timings.measure("currentView", || {
        let views = load_views(&db)?;
        let current = validated_current_view(&views)?;
        Ok::<_, Box<dyn std::error::Error>>((views, current))
    })?;
    timings.measure("stagingCleanup", || {
        clean_staging_views(&db, views, retained_staging_views)
    })?;
    timings.measure("permissions", || chmod(&database_path, 0o600))?;
    let ordinal = match &current {
        Some(view) => {
            timings.measure("nextOrdinal", || next_ordinal(&db, view.view_id.as_str()))?
        }
        None => 1,
    };
    Ok(ConnectionEntry {
        chat_id: chat_id.into(),
        directory,
        db,
        current,
        next_ordinal: ordinal,
        memory: Default::default(),
    })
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
        run_query(|| configure_warm_writer(db)).map_err(OpenFailure::capture)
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

fn configure_connection(
    db: &Connection,
    synchronous: LedgerSynchronous,
    observer: &mut impl OpenObserver,
    timings: &mut OpenTimings<'_>,
) -> LedgerResult<()> {
    // Setting the timeout before the journal mode lets setup wait for a
    // connection that holds the database exclusively; the original sets it
    // last and fails at once.
    timings
        .measure("busyTimeout", || {
            db.execute_batch("PRAGMA busy_timeout = 5000")
        })
        .map_err(as_error)?;
    timings
        .measure("journalMode", || {
            observer.around_journal_mode(db, || db.execute_batch("PRAGMA journal_mode = WAL"))
        })
        .map_err(as_error)?;
    timings
        .measure("synchronous", || {
            db.execute_batch(match synchronous {
                LedgerSynchronous::Normal => "PRAGMA synchronous = NORMAL",
                LedgerSynchronous::Full => "PRAGMA synchronous = FULL",
            })
        })
        .map_err(as_error)?;
    timings
        .measure("foreignKeys", || {
            db.execute_batch("PRAGMA foreign_keys = ON")
        })
        .map_err(as_error)
}

pub fn create_schema(db: &Connection) -> LedgerResult<()> {
    run_transaction(db, || {
        db.execute_batch(CREATE_SCHEMA_SQL).map_err(as_error)?;
        db.execute_batch(TICKET_OUTCOME_INDEX_SQL)
            .map_err(as_error)?;
        db.execute_batch(SESSION_INDEX_SQL).map_err(as_error)?;
        db.execute_batch("PRAGMA user_version = 3")
            .map_err(as_error)
    })
}

fn check_schema(db: &Connection) -> LedgerResult<i64> {
    let version = db
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .optional()
        .map_err(as_error)?
        .unwrap_or(0);
    if !(1..=LEDGER_SCHEMA_VERSION).contains(&version) {
        return Err(LedgerError::Schema(format!(
            "Unsupported transcript ledger schema version {version}"
        ))
        .into());
    }
    let mut required = HashSet::from(["transcript_views", "transcript_rows"]);
    let mut statement = db
        .prepare_cached(
            "
    SELECT name FROM sqlite_master
    WHERE type = 'table' AND name IN ('transcript_views', 'transcript_rows')
  ",
        )
        .map_err(as_error)?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(as_error)?;
    for name in names {
        required.remove(name.map_err(as_error)?.as_str());
    }
    if !required.is_empty() {
        return Err(LedgerError::Schema("Transcript ledger schema is incomplete".into()).into());
    }
    Ok(version)
}

fn migrate_schema(db: &Connection, version: i64) -> LedgerResult<()> {
    run_transaction(db, || {
        if version < 2 {
            db.execute_batch(TICKET_OUTCOME_INDEX_SQL)
                .map_err(as_error)?;
        }
        db.execute_batch(SESSION_INDEX_SQL).map_err(as_error)?;
        db.execute_batch("PRAGMA user_version = 3")
            .map_err(as_error)
    })
}

fn clean_staging_views(
    db: &Connection,
    views: Vec<ViewRecord>,
    retained_staging_views: &HashSet<String>,
) -> LedgerResult<()> {
    for view in views {
        if view.status != "staging" || retained_staging_views.contains(&view.view_id) {
            continue;
        }
        db.prepare_cached("DELETE FROM transcript_views WHERE status = 'staging' AND view_id = ?")
            .and_then(|mut statement| statement.execute([view.view_id]))
            .map_err(as_error)?;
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
        self.phases_ms.insert(phase, elapsed.as_secs_f64() * 1000.0);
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
        // A diagnostic failure cannot replace the storage result.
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

pub fn load_views(db: &Connection) -> LedgerResult<Vec<ViewRecord>> {
    run_query(|| {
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
}

pub fn validated_current_view(views: &[ViewRecord]) -> LedgerResult<Option<TranscriptView>> {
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
        Some(view) => next_ordinal(&entry.db, view.view_id.as_str())?,
        None => 1,
    };
    // A rolled-back warm write leaves the committed view and cache intact.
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
        && let Ok(resend) = ResendCache::load(&entry.db, &view.view_id, entry.next_ordinal - 1)
    {
        *entry.memory.resend.get_mut() = resend;
    }
    Ok(())
}

pub fn view_record(
    db: &Connection,
    view_id: &TranscriptViewId,
    status: &str,
) -> LedgerResult<Option<ViewRecord>> {
    run_query(|| {
        db.prepare_cached(
            "
      SELECT view_id, status, created_at, content_start_ordinal
      FROM transcript_views WHERE view_id = ? AND status = ?
    ",
        )?
        .query_row(params![view_id.as_str(), status], view_from_row)
        .optional()
    })
}

fn view_from_row(row: &Row<'_>) -> rusqlite::Result<ViewRecord> {
    Ok(ViewRecord {
        view_id: row.get(0)?,
        status: row.get(1)?,
        created_at: row.get(2)?,
        content_start_ordinal: non_negative_integer(row.get(3)?, 3)?,
    })
}

pub fn to_view(record: &ViewRecord) -> LedgerResult<TranscriptView> {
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
    #[cfg(feature = "test-support")]
    crate::storage_gate::sqlite_close_started();
    if matches!(staging, CloseStaging::DiscardAbandoned)
        && let Err(error) = load_views(&entry.db)
            .and_then(|views| clean_staging_views(&entry.db, views, &HashSet::new()))
    {
        LOGGER.warn(&format!(
            "Abandoned transcript view cleanup before close failed: {error}"
        ));
    }
    #[cfg(feature = "test-support")]
    crate::storage_gate::sqlite_entry("passiveCheckpoint");
    let checkpoint_failure = entry
        .db
        .execute_batch("PRAGMA wal_checkpoint(PASSIVE)")
        .err()
        .map(as_error);
    #[cfg(feature = "test-support")]
    let closed = (if crate::storage_gate::force_physical_close_inline(&entry.db) {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let db = entry.db;
        tokio::spawn(async move {
            let _ = send.send(close_sqlite_handle(db));
        });
        receive
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("physical close plant did not settle")
    } else {
        close_sqlite_handle(entry.db)
    })
    .map_err(|failure| *failure);
    #[cfg(not(feature = "test-support"))]
    let closed = entry.db.close();
    match closed {
        Ok(()) => ConnectionCloseAttempt::Closed { checkpoint_failure },
        Err((db, failure)) => ConnectionCloseAttempt::Failed {
            entry: Box::new(ConnectionEntry { db, ..entry }),
            failure: SqliteError::new(failure),
        },
    }
}

#[cfg(feature = "test-support")]
fn close_sqlite_handle(db: Connection) -> Result<(), Box<(Connection, rusqlite::Error)>> {
    let receipt = crate::storage_gate::enter_io(crate::storage_gate::IoKind::PhysicalClose, &db);
    crate::storage_gate::sqlite_entry("closeHandle");
    let result = db.close();
    if let Some(receipt) = receipt {
        receipt.finish(result.is_ok());
    }
    result.map_err(Box::new)
}
