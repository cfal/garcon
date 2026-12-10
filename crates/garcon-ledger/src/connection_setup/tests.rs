use std::{cell::Cell, path::Path, sync::mpsc, thread, time::Duration};

use serde_json::Value;

use super::*;
use crate::directories::ensure_ledger_root_directory;

#[derive(Default)]
struct Reports(Vec<String>);

impl OpenObserver for Reports {
    fn around_journal_mode(
        &mut self,
        _: &Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        run()
    }

    fn slow_open(&mut self, line: &str) {
        self.0.push(line.to_owned());
    }
}

#[test]
fn cold_open_reports_the_phases_of_a_held_wal_pragma() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let chat = "synthetic-chat";
    let directory = crate::directories::ensure_ledger_chat_directory(&root_path, chat).unwrap();
    let ledger_path = Path::new(&directory).join(crate::directories::V4_LEDGER_FILENAME);
    let initial = Connection::open(&ledger_path).unwrap();
    ledger_v4::schema::prepare_new_file(&initial).unwrap();
    initial.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    ledger_v4::schema::create_schema(&initial).unwrap();
    initial
        .execute_batch(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES ('view', 'current', '2030-01-01T00:00:00.000Z', 1);",
        )
        .unwrap();
    initial.close().unwrap();
    let holder = Connection::open(&ledger_path).unwrap();
    holder
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE")
        .unwrap();
    holder
        .query_row("SELECT count(*) FROM transcript_views", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();

    let (started, starting) = mpsc::channel();
    let (finished, finishing) = mpsc::channel();
    let opener = thread::spawn(move || {
        let mut reports = Reports::default();
        started.send(()).unwrap();
        let entry = measure_open(&Instant::now, &mut reports, |timings, observer| {
            open_connection_timed(
                &root_path,
                chat,
                LedgerSynchronous::Normal,
                &HashSet::new(),
                observer,
                timings,
            )
        })
        .unwrap();
        assert_eq!(entry.next_ordinal, 1);
        finished.send(reports.0).unwrap();
    });
    starting.recv().unwrap();
    let held = finishing.recv_timeout(Duration::from_millis(600));
    holder.close().unwrap();
    assert!(matches!(held, Err(mpsc::RecvTimeoutError::Timeout)));
    let lines = finishing.recv().unwrap();
    opener.join().unwrap();

    let [line] = lines.as_slice() else {
        panic!("Expected one slow-open diagnostic: {lines:?}");
    };
    eprintln!("{line}");
    let payload: Value =
        garcon_js::json::from_str(line.strip_prefix("Slow ledger open ").unwrap()).unwrap();
    assert_eq!(payload.as_object().unwrap().len(), 3);
    assert_eq!(payload["succeeded"], true);
    let elapsed = payload["wallMs"].as_f64().unwrap();
    assert!(elapsed >= STALL_REPORT_THRESHOLD_MS);
    let phases = payload["phasesMs"].as_object().unwrap();
    assert_eq!(phases.len(), 13);
    assert!(phases["journalMode"].as_f64().unwrap() >= STALL_REPORT_THRESHOLD_MS);
    for phase in [
        "directoryAndMetadata",
        "sqliteOpen",
        "busyTimeout",
        "journalMode",
        "synchronous",
        "foreignKeys",
        "journalSizeLimit",
        "schema",
        "currentView",
        "stagingCleanup",
        "permissions",
        "nextOrdinal",
        "maintenance",
    ] {
        assert!(
            (0.0..=elapsed).contains(&phases[phase].as_f64().unwrap()),
            "{phase}"
        );
    }
    assert!(!line.contains(chat));
    assert!(!line.contains(root.path().to_str().unwrap()));
}

#[test]
fn cold_open_does_not_log_below_the_stall_threshold() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let started = Instant::now();
    let samples = Cell::new(0);
    let clock = || started + Duration::from_millis(samples.replace(samples.get() + 1));
    let mut reports = Reports::default();
    measure_open(&clock, &mut reports, |timings, observer| {
        open_connection_timed(
            &root_path,
            "synthetic-chat",
            LedgerSynchronous::Normal,
            &HashSet::new(),
            observer,
            timings,
        )
    })
    .unwrap();
    assert!(reports.0.is_empty());
}

fn warm_writer(root_path: &str, chat: &str) -> (ConnectionEntry, std::path::PathBuf) {
    let entry =
        open_connection(root_path, chat, LedgerSynchronous::Normal, &HashSet::new()).unwrap();
    configure_warm_writer(&entry.db).unwrap();
    entry
        .db
        .execute_batch("INSERT INTO transcript_views VALUES ('view', 'current', 'at', 1)")
        .unwrap();
    let database = Path::new(root_path).join(chat).join("ledger.sqlite");
    (entry, database)
}

fn append_rows(db: &Connection, ordinals: std::ops::RangeInclusive<i64>, bytes: usize) {
    let payload = format!("\"{}\"", "x".repeat(bytes));
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    for ordinal in ordinals {
        db.execute(
            "INSERT INTO transcript_rows VALUES ('view', ?, 'provider-row', 'at', NULL, ?)",
            params![ordinal, payload],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

fn wal_bytes(database: &Path) -> u64 {
    std::fs::metadata(database.with_file_name("ledger.sqlite-wal"))
        .map_or(0, |metadata| metadata.len())
}

fn row_count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn journal_size_limit_shrinks_the_wal_on_the_first_commit_after_a_complete_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let limit = u64::try_from(WAL_SIZE_LIMIT_BYTES).unwrap();
    for (chat, bounded) in [("bounded", true), ("unbounded", false)] {
        let (entry, database) = warm_writer(&root_path, chat);
        let configured: i64 = entry
            .db
            .pragma_query_value(None, "journal_size_limit", |row| row.get(0))
            .unwrap();
        assert_eq!(configured, WAL_SIZE_LIMIT_BYTES);
        if !bounded {
            entry
                .db
                .pragma_update(None, "journal_size_limit", -1)
                .unwrap();
        }
        append_rows(&entry.db, 1..=96, 64 * 1024);
        let grown = wal_bytes(&database);
        assert!(grown > limit, "{chat}: {grown}");

        let checkpointer = Connection::open(&database).unwrap();
        checkpointer.busy_timeout(Duration::ZERO).unwrap();
        let (busy, log, copied): (i64, i64, i64) = checkpointer
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!((busy, log), (0, copied), "{chat}");
        assert_eq!(wal_bytes(&database), grown, "{chat}");

        append_rows(&entry.db, 97..=97, 64);
        let committed = wal_bytes(&database);
        if bounded {
            assert!(committed <= limit, "{chat}: {committed}");
        } else {
            assert_eq!(committed, grown, "{chat}");
        }
        assert_eq!(row_count(&checkpointer), 97, "{chat}");
        drop(checkpointer);
        assert!(matches!(
            close_connection(entry),
            ConnectionCloseAttempt::Closed {
                checkpoint_failure: None,
            }
        ));
    }
}

#[test]
fn idle_wal_truncation_reports_a_held_reader_as_busy_without_waiting() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let (entry, database) = warm_writer(&root_path, "synthetic-chat");
    entry.db.busy_timeout(OFF_LOOP_BUSY_TIMEOUT).unwrap();
    append_rows(&entry.db, 1..=4, 1024);
    let reader = Connection::open(&database).unwrap();
    reader
        .execute_batch("BEGIN; SELECT ordinal FROM transcript_rows")
        .unwrap();
    let held = wal_bytes(&database);
    assert!(held > 0);

    let started = Instant::now();
    assert!(!try_truncate_wal(&entry.db).unwrap());
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(wal_bytes(&database), held);

    reader.execute_batch("COMMIT").unwrap();
    assert!(try_truncate_wal(&entry.db).unwrap());
    assert_eq!(wal_bytes(&database), 0);
    assert_eq!(row_count(&reader), 4);
    drop(reader);
    assert!(matches!(
        close_connection(entry),
        ConnectionCloseAttempt::Closed {
            checkpoint_failure: None,
        }
    ));
}

#[test]
fn idle_eviction_close_empties_the_wal_that_a_passive_close_leaves_behind() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    for (chat, staging, emptied) in [
        ("passive", CloseStaging::Preserve, false),
        ("evicted", CloseStaging::EvictIdle, true),
    ] {
        let (entry, database) = warm_writer(&root_path, chat);
        append_rows(&entry.db, 1..=4, 1024);
        let observer = Connection::open(&database).unwrap();
        assert_eq!(row_count(&observer), 4, "{chat}");
        let written = wal_bytes(&database);
        assert!(written > 0, "{chat}");

        assert!(matches!(
            close_connection_with_staging(entry, staging),
            ConnectionCloseAttempt::Closed {
                checkpoint_failure: None,
            }
        ));
        assert!(
            database.with_file_name("ledger.sqlite-wal").is_file(),
            "{chat}"
        );
        assert_eq!(
            wal_bytes(&database),
            if emptied { 0 } else { written },
            "{chat}"
        );
        assert_eq!(row_count(&observer), 4, "{chat}");
    }
}
