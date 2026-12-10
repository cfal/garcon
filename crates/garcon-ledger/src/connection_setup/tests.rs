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
