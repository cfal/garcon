use std::{
    cell::{Cell, RefCell},
    path::Path,
    sync::mpsc,
    thread,
    time::Duration,
};

use serde_json::Value;

use super::*;
use crate::directories::ensure_ledger_root_directory;

#[test]
fn cold_open_reports_the_phases_of_a_held_wal_pragma() {
    let root = tempfile::tempdir().unwrap();
    let root_path = ensure_ledger_root_directory(root.path().to_str().unwrap()).unwrap();
    let chat = "synthetic-chat";
    let initial =
        open_connection(&root_path, chat, LedgerSynchronous::Normal, &HashSet::new()).unwrap();
    initial.db.execute_batch(
        "INSERT INTO transcript_views VALUES ('view', 'current', '2030-01-01T00:00:00.000Z', 1);
        DROP INDEX transcript_session_rows;
        PRAGMA user_version = 2;",
    ).unwrap();
    initial.db.close().unwrap();
    let holder = Connection::open(Path::new(&root_path).join(chat).join("ledger.sqlite")).unwrap();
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
        let lines = RefCell::new(Vec::new());
        started.send(()).unwrap();
        let entry = measure_open(
            &Instant::now,
            |line| lines.borrow_mut().push(line.to_owned()),
            |timings| {
                open_connection_timed(
                    &root_path,
                    chat,
                    LedgerSynchronous::Normal,
                    &HashSet::new(),
                    || {},
                    timings,
                )
            },
        )
        .unwrap();
        assert_eq!(entry.next_ordinal, 1);
        finished.send(lines.into_inner()).unwrap();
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
        "indexMigration",
        "currentView",
        "stagingCleanup",
        "permissions",
        "nextOrdinal",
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
    let reported = Cell::new(false);
    measure_open(
        &clock,
        |_| reported.set(true),
        |timings| {
            open_connection_timed(
                &root_path,
                "synthetic-chat",
                LedgerSynchronous::Normal,
                &HashSet::new(),
                || {},
                timings,
            )
        },
    )
    .unwrap();
    assert!(!reported.get());
}
