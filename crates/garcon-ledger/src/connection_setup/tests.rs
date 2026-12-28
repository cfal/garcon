use std::{cell::Cell, path::Path, sync::mpsc, thread, time::Duration};

use serde_json::Value;

use super::*;
use crate::directories::ensure_ledger_root_directory;

#[derive(Default)]
struct Reports(Vec<String>);

impl OpenObserver for Reports {
    fn around_open_io(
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

#[derive(Default)]
struct WalBoundary {
    sizes: Vec<u64>,
    block: bool,
}

impl OpenObserver for WalBoundary {
    fn around_open_io(
        &mut self,
        db: &Connection,
        run: impl FnOnce() -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()> {
        assert!(db.is_autocommit());
        self.sizes
            .push(Path::new(db.path().unwrap()).metadata().unwrap().len());
        if self.block {
            return Err(rusqlite::Error::InvalidQuery);
        }
        run()
    }

    fn slow_open(&mut self, _: &str) {}
}

#[test]
fn fresh_open_defers_header_until_wal() {
    for synchronous in [LedgerSynchronous::Normal, LedgerSynchronous::Full] {
        let root = tempfile::tempdir().unwrap();
        let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
        let mut observer = WalBoundary {
            block: true,
            ..Default::default()
        };
        assert!(
            open_connection_observed(
                &root_path,
                "fresh",
                synchronous,
                &HashSet::new(),
                &mut observer,
            )
            .is_err()
        );
        assert_eq!(observer.sizes, [0]);
        observer.block = false;
        let retry = open_connection_observed(
            &root_path,
            "fresh",
            synchronous,
            &HashSet::new(),
            &mut observer,
        )
        .unwrap();
        assert_eq!(observer.sizes, [0, 0]);
        assert!(ledger_v4::reclaims_free_pages(&retry.db).unwrap());
    }
}

#[test]
fn fresh_ledger_reopens_with_incremental_pointer_map() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let entry = open_connection(
        &root_path,
        "fresh",
        LedgerSynchronous::Normal,
        &HashSet::new(),
    )
    .unwrap();
    let path = Path::new(&entry.directory).join(crate::directories::V4_LEDGER_FILENAME);
    entry.db.close().unwrap();
    let db = Connection::open(path).unwrap();
    let number = |sql| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(number("PRAGMA auto_vacuum"), 2);
    assert_eq!(number("PRAGMA page_size"), 4096);
    assert_eq!(
        number("SELECT min(rootpage) FROM sqlite_schema WHERE rootpage > 0"),
        3
    );
    db.execute_batch("CREATE TABLE scratch(data); INSERT INTO scratch VALUES(zeroblob(65536)); DROP TABLE scratch").unwrap();
    let pages = number("PRAGMA page_count");
    db.execute_batch("PRAGMA incremental_vacuum(1)").unwrap();
    assert_eq!(number("PRAGMA page_count"), pages - 1);
    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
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
    assert_eq!(phases.len(), 12);
    assert!(phases["journalMode"].as_f64().unwrap() >= STALL_REPORT_THRESHOLD_MS);
    for phase in [
        "directoryAndMetadata",
        "sqliteOpen",
        "busyTimeout",
        "journalMode",
        "synchronous",
        "foreignKeys",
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

#[cfg(feature = "test-support")]
#[test]
fn legacy_index_upgrade_records_each_open_and_close_in_its_chat_scope() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let chat = "legacy-chat";
    let directory = crate::directories::ensure_ledger_chat_directory(&root_path, chat).unwrap();
    let path = Path::new(&directory).join(crate::directories::LEGACY_LEDGER_FILENAME);
    let db = Connection::open(&path).unwrap();
    create_legacy_schema(&db).unwrap();
    db.execute_batch(
        "DROP INDEX transcript_ticket_outcome_correlation;
         DROP INDEX transcript_session_rows;
         PRAGMA user_version = 1;",
    )
    .unwrap();
    db.close().unwrap();

    let recorder = crate::storage_gate::Recorder::install(&directory);
    let _controller_loop = recorder.mark_controller_loop();
    thread::spawn(move || {
        let entry =
            open_connection(&root_path, chat, LedgerSynchronous::Normal, &HashSet::new()).unwrap();
        assert_eq!(entry.format, LedgerFormat::Legacy);
        assert_eq!(check_legacy_schema(&entry.db).unwrap(), 3);
        assert!(matches!(
            close_connection(entry),
            ConnectionCloseAttempt::Closed {
                checkpoint_failure: None,
            }
        ));
    })
    .join()
    .unwrap();
    let counts = serde_json::to_value(recorder.sqlite_threads()).unwrap();
    for point in ["open", "closeHandle"] {
        assert_eq!(
            counts[point],
            serde_json::json!({"onLoop": 0, "offLoop": 3})
        );
    }
    assert!(counts.get("passiveCheckpoint").is_none());
}

fn warm_writer(root_path: &str, chat: &str) -> (ConnectionEntry, std::path::PathBuf) {
    let entry =
        open_connection(root_path, chat, LedgerSynchronous::Normal, &HashSet::new()).unwrap();
    configure_warm_writer(&entry.db).unwrap();
    entry
        .db
        .execute_batch(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES ('view', 'current', 'at', 1)",
        )
        .unwrap();
    let database = Path::new(root_path)
        .join(chat)
        .join(crate::directories::V4_LEDGER_FILENAME);
    (entry, database)
}

fn append_rows(db: &Connection, ordinals: std::ops::RangeInclusive<i64>, bytes: usize) {
    let payload = format!("\"{}\"", "x".repeat(bytes));
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    for ordinal in ordinals {
        db.execute(
            "INSERT INTO transcript_rows(id, kind, at, client_message_id, payload_bytes, payload_json)
             VALUES (?, 'provider-row', 'at', NULL, ?, ?)",
            params![(1_i64 << 32) | ordinal, payload.len() as i64, payload],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

fn wal_bytes(database: &Path) -> u64 {
    std::fs::metadata(database.with_file_name("ledger-v4.sqlite-wal"))
        .map_or(0, |metadata| metadata.len())
}

fn row_count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn idle_wal_truncation_is_busy_while_a_reader_pins_wal_frames() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let (entry, database) = warm_writer(&root_path, "synthetic-chat");
    entry.db.busy_timeout(OFF_LOOP_BUSY_TIMEOUT).unwrap();
    append_rows(&entry.db, 1..=4, 1024);
    let reader = Connection::open(&database).unwrap();
    reader
        .execute_batch("BEGIN; SELECT id FROM transcript_rows")
        .unwrap();
    let held = wal_bytes(&database);
    assert!(held > 0);

    let started = Instant::now();
    assert!(!try_truncate_wal(&entry.db).unwrap());
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(wal_bytes(&database), held);
    reader.execute_batch("COMMIT").unwrap();

    append_rows(&entry.db, 5..=8, 1024);
    let (busy, log, copied): (i64, i64, i64) = reader
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert_eq!((busy, log), (0, copied));
    reader
        .execute_batch("BEGIN; SELECT id FROM transcript_rows")
        .unwrap();
    assert!(wal_bytes(&database) > 0);
    assert!(try_truncate_wal(&entry.db).unwrap());
    assert_eq!(wal_bytes(&database), 0);
    assert_eq!(row_count(&reader), 8);
    reader.execute_batch("COMMIT").unwrap();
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
            database.with_file_name("ledger-v4.sqlite-wal").is_file(),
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

#[test]
fn abandoned_staging_views_are_drained_in_bounded_transactions() {
    use crate::{
        contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
        input_submission::input_detail,
        staging_views::{encode_drafts, insert_encoded_rows},
    };
    let mut db = Connection::open_in_memory().unwrap();
    ledger_v4::schema::prepare_new_file(&db).unwrap();
    ledger_v4::schema::create_schema(&db).unwrap();
    db.execute_batch(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES ('current', 'current', 'at', 1), ('abandoned', 'staging', 'at', 1)",
    )
    .unwrap();
    let drafts: Vec<LedgerRowDraft> = (0..4096)
        .map(|index| LedgerRowDraft {
            at: "2026-12-01T00:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::UserInput {
                detail: input_detail(
                    garcon_contract::chat_types::UserMessage {
                        timestamp: "2026-12-01T00:00:00.000Z".into(),
                        content: "synthetic input".into(),
                        images: None,
                        metadata: None,
                        presentation: None,
                    },
                    Vec::new(),
                    Some(format!("synthetic-input-{index}")),
                    false,
                ),
            },
        })
        .collect();
    let encoded = encode_drafts(&drafts).unwrap();
    let database_decoder = crate::blocks::BlockDecoder::default();
    let database = LedgerDatabase::new(&db, LedgerFormat::V4, &database_decoder);
    run_transaction(&db, || {
        insert_encoded_rows(
            database,
            &transcript_view_id("abandoned").unwrap(),
            &encoded,
            1,
        )
    })
    .unwrap();
    let commits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    db.commit_hook(Some({
        let commits = commits.clone();
        move || {
            commits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            false
        }
    }))
    .unwrap();
    clean_staging_views(&db, load_views(&db).unwrap(), &HashSet::new()).unwrap();
    let facts: i64 = db
        .query_row(
            "SELECT (SELECT count(*) FROM transcript_submissions)
               + (SELECT count(*) FROM transcript_activity_markers)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(facts, 0);
    assert_eq!(load_views(&db).unwrap().len(), 1);
    assert!(
        commits.load(std::sync::atomic::Ordering::Relaxed) >= 6,
        "{commits:?}"
    );
}
