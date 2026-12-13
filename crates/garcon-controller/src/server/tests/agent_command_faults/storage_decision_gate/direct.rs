use std::{collections::HashSet, sync::mpsc};

use garcon_ledger::{
    connection_entry::{ConnectionCloseAttempt, ConnectionEntry},
    connection_setup::{LedgerSynchronous, close_connection, open_connection},
    sqlite_operations::read_stored_row,
};
use rusqlite::{Connection, OpenFlags, params};

use super::{sqlite_observer as file_sync, *};

const CHAT: &str = "1111111111112999";
const VIEW: &str = "55555555-5555-4555-8555-555555555555";
const ROW: &str = r#"{"providerMeta":null,"value":{"content":"Synthetic reply 1. Fixed benchmark content. Fixed benchmark content. Fixed benchmark content. Fixed benchmark content. Fixed benchmark content. Fixed benchmark content. ","timestamp":"2026-01-03T12:00:00.000Z","type":"assistant-message"}}"#;
const WARMUP: i64 = 1_000;
const CHECKPOINT_ROWS: i64 = 168;
const PAGE_ROWS: i64 = 50;
const PAGE_SAMPLES: usize = 1_000;

fn nanos(duration: Duration) -> u64 {
    duration.as_nanos().try_into().unwrap()
}

fn distribution(samples: &[u64]) -> Value {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let q = |permille: usize| {
        sorted
            .get((sorted.len() * permille).div_ceil(1000).saturating_sub(1))
            .copied()
    };
    let mean = (!sorted.is_empty()).then(|| {
        sorted.iter().map(|&value| u128::from(value)).sum::<u128>() as f64 / sorted.len() as f64
    });
    json!({"samples": sorted.len(), "meanNs": mean, "p50Ns": q(500), "p95Ns": q(950), "p99Ns": q(990),
        "p999Ns": q(999), "maxNs": q(1000)})
}

fn writer(root: &Path, durability: LedgerSynchronous, candidate: bool) -> (ConnectionEntry, Value) {
    let entry = open_connection(root.to_str().unwrap(), CHAT, durability, &HashSet::new()).unwrap();
    let db = &entry.db;
    if candidate {
        db.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
    }
    let number = |pragma| {
        db.query_row(pragma, [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let journal: String = db
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    let sync = match durability {
        LedgerSynchronous::Normal => 1,
        LedgerSynchronous::Full => 2,
    };
    assert_eq!(journal, "wal");
    assert_eq!(number("PRAGMA synchronous"), sync);
    assert_eq!(
        number("PRAGMA busy_timeout"),
        if candidate { 0 } else { 5000 }
    );
    assert_eq!(
        number("PRAGMA wal_autocheckpoint"),
        if candidate { 0 } else { 1000 }
    );
    assert_eq!(number("PRAGMA foreign_keys"), 1);
    let settings = json!({"journalMode": journal, "synchronous": sync, "busyTimeoutMs": number("PRAGMA busy_timeout"),
        "autoCheckpointPages": number("PRAGMA wal_autocheckpoint"), "pageBytes": number("PRAGMA page_size"), "foreignKeys": true});
    (entry, settings)
}

fn install_view(db: &Connection) {
    db.execute("INSERT INTO transcript_views (view_id, status, created_at, content_start_ordinal) VALUES (?, 'current', ?, 1)",
        params![VIEW, AT]).unwrap();
}

fn append(db: &Connection, ordinal: i64) {
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    db.prepare_cached(
        "INSERT INTO transcript_rows (id, kind, at, client_message_id, payload_bytes, payload_json)
        VALUES ((1 << 32) | ?, 'provider-row', ?, NULL, ?, ?)",
    )
    .unwrap()
    .execute(params![ordinal, AT, ROW.len() as i64, ROW])
    .unwrap();
    file_sync::commit_phase(true);
    let result = db.execute_batch("COMMIT");
    file_sync::commit_phase(false);
    result.unwrap();
}

struct Checkpointer {
    queue: mpsc::SyncSender<i64>,
    worker: thread::JoinHandle<Vec<Value>>,
    coalesced: usize,
}

impl Checkpointer {
    fn start(path: PathBuf, durability: LedgerSynchronous) -> Self {
        let (queue, pending) = mpsc::sync_channel(1);
        let (ready, prepared) = mpsc::sync_channel(1);
        let writer = thread::current().id();
        let worker = thread::spawn(move || {
            assert_ne!(writer, thread::current().id());
            let db = Connection::open(&path).unwrap();
            let sync = match durability {
                LedgerSynchronous::Normal => "NORMAL",
                LedgerSynchronous::Full => "FULL",
            };
            db.pragma_update(None, "synchronous", sync).unwrap();
            let journal: String = db
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .unwrap();
            assert_eq!(journal, "wal");
            ready.send(()).unwrap();
            pending
                .into_iter()
                .map(|ordinal| {
                    let start = Instant::now();
                    let (busy, log, copied): (i64, i64, i64) = db
                        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        })
                        .unwrap();
                    let duration = nanos(start.elapsed());
                    let wal_bytes = std::fs::metadata(path.with_file_name("ledger-v4.sqlite-wal"))
                        .unwrap()
                        .len();
                    json!({"requestedAfterOrdinal": ordinal, "elapsedNs": duration, "busy": busy,
                    "logFrames": log, "checkpointedFrames": copied, "walBytes": wal_bytes})
                })
                .collect()
        });
        prepared.recv_timeout(WAIT).unwrap();
        Self {
            queue,
            worker,
            coalesced: 0,
        }
    }

    fn periodic(&mut self, ordinal: i64) {
        if ordinal % CHECKPOINT_ROWS == 0 {
            match self.queue.try_send(ordinal) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(_)) => self.coalesced += 1,
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    panic!("PASSIVE checkpointer disappeared")
                }
            }
        }
    }

    fn finish(self, last: i64) -> Value {
        self.queue.send(last).unwrap();
        drop(self.queue);
        let observations = self.worker.join().unwrap();
        json!({"rowsPerRequest": CHECKPOINT_ROWS, "queuedLimit": 1, "coalesced": self.coalesced, "separateThread": true, "observations": observations})
    }
}

fn page(db: &Connection, before: i64) {
    let rows = db
        .prepare_cached(
            "SELECT ?1, id & 4294967295, kind, at, client_message_id, payload_json
        FROM transcript_rows WHERE id > (1 << 32) AND id < ((1 << 32) | ?2)
        ORDER BY id DESC LIMIT ?3",
        )
        .unwrap()
        .query_map(params![VIEW, before, PAGE_ROWS], read_stored_row)
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(rows.len(), PAGE_ROWS as usize);
    assert_eq!(rows[0].ordinal.0, (before - 1) as f64);
    std::hint::black_box(rows);
}

fn finish_writer(entry: ConnectionEntry) -> u64 {
    let start = Instant::now();
    let result = close_connection(entry);
    let elapsed = nanos(start.elapsed());
    assert!(matches!(
        result,
        ConnectionCloseAttempt::Closed {
            checkpoint_failure: None
        }
    ));
    elapsed
}

fn round(
    root: &Path,
    durability: LedgerSynchronous,
    candidate: bool,
    number: usize,
    count: i64,
) -> Value {
    let dir = tempfile::tempdir_in(root).unwrap();
    let (entry, settings) = writer(dir.path(), durability, candidate);
    let db = &entry.db;
    install_view(db);
    let path = PathBuf::from(db.path().unwrap());
    let mut worker = candidate.then(|| Checkpointer::start(path.clone(), durability));
    let ((append_ns, warmup_end), syncs, checkpoint_locks) = file_sync::observe(db, None, || {
        let mut samples = Vec::with_capacity(count as usize);
        let mut warmup_end = None;
        for ordinal in 1..=WARMUP + count {
            file_sync::mark_ordinal(ordinal);
            let start = Instant::now();
            append(db, ordinal);
            let elapsed = nanos(start.elapsed());
            if ordinal == WARMUP {
                warmup_end = Some(Instant::now());
            }
            if ordinal > WARMUP {
                samples.push(elapsed);
            }
            if let Some(worker) = &mut worker {
                worker.periodic(ordinal);
            }
        }
        (samples, warmup_end.unwrap())
    });
    let mixed_window_ns = nanos(warmup_end.elapsed());
    let passive = worker.map(|worker| worker.finish(WARMUP + count));
    let check_reader =
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count_in_db: i64 = check_reader
        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count_in_db, WARMUP + count);
    drop(check_reader);
    let before = WARMUP + count - 128;
    for _ in 0..64 {
        page(db, before);
    }
    let page_ns: Vec<_> = (0..PAGE_SAMPLES)
        .map(|_| {
            let start = Instant::now();
            page(db, before);
            nanos(start.elapsed())
        })
        .collect();
    let mut distinct = HashSet::new();
    let checkpoint_appends: Vec<_> = syncs
        .iter()
        .filter(|sync| sync.ordinal > WARMUP && distinct.insert(sync.ordinal))
        .map(|sync| append_ns[(sync.ordinal - WARMUP - 1) as usize])
        .collect();
    assert_eq!(
        checkpoint_appends.is_empty(),
        candidate,
        "on-writer main-file sync did not distinguish checkpoint policies"
    );
    assert_eq!(
        checkpoint_locks.is_empty(),
        candidate,
        "on-writer checkpoint lock did not distinguish checkpoint policies"
    );
    let checkpoint_locks: Vec<_> = checkpoint_locks
        .iter()
        .map(|span| {
            json!({
                "ordinal": span.ordinal, "durationNs": nanos(span.finished - span.started),
            })
        })
        .collect();
    let wal = path.with_file_name("ledger-v4.sqlite-wal");
    let wal_bytes_before_close = std::fs::metadata(&wal).unwrap().len();
    let close_ns = finish_writer(entry);
    assert!(!wal.exists(), "last close retained the WAL");
    let (reopened, reopen_settings) = writer(dir.path(), durability, candidate);
    assert_eq!(settings, reopen_settings);
    let latest: i64 = reopened
        .db
        .query_row(
            "SELECT max(id & 4294967295) FROM transcript_rows",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(latest, WARMUP + count);
    finish_writer(reopened);
    json!({"round": number, "candidate": candidate, "writerSettings": settings, "reopenedWriterSettings": reopen_settings,
        "sampleWindowNs": mixed_window_ns, "append": distribution(&append_ns), "appendSamplesNs": append_ns,
        "page": distribution(&page_ns), "pageSamplesNs": page_ns, "pageRows": PAGE_ROWS,
        "onWriterMainFileSyncs": syncs, "onWriterCheckpointLocks": checkpoint_locks,
        "checkpointAppend": distribution(&checkpoint_appends), "passiveCheckpointer": passive,
        "lastClose": {"elapsedNs": close_ns, "walBytesBefore": wal_bytes_before_close, "walPresentAfter": false}})
}

fn slow_sync(root: &Path) -> Value {
    let dir = tempfile::tempdir_in(root).unwrap();
    let (entry, mut settings) = writer(dir.path(), LedgerSynchronous::Normal, false);
    let db = &entry.db;
    install_view(db);
    db.pragma_update(None, "wal_autocheckpoint", 1).unwrap();
    settings["autoCheckpointPages"] = json!(
        db.query_row("PRAGMA wal_autocheckpoint", [], |row| row.get::<_, i64>(0))
            .unwrap()
    );
    let (elapsed, syncs, locks) = file_sync::observe(db, Some(HOLD), || {
        file_sync::mark_ordinal(1);
        let start = Instant::now();
        append(db, 1);
        nanos(start.elapsed())
    });
    assert_eq!(
        syncs.len(),
        1,
        "forced checkpoint did not reach the actual file sync"
    );
    assert!(syncs[0].held_ns >= nanos(HOLD));
    assert_eq!(
        locks.len(),
        1,
        "forced checkpoint did not hold the actual checkpoint lock"
    );
    finish_writer(entry);
    json!({"writerSettings": settings, "appendNs": elapsed, "mainFileSync": syncs[0],
        "checkpointLockNs": nanos(locks[0].finished - locks[0].started)})
}

#[test]
fn checkpoint_lock_marker_distinguishes_live_automatic_checkpoint_on_and_off() {
    let dir = tempfile::tempdir().unwrap();
    for (auto, expected) in [(1, 1), (0, 0)] {
        let cell = tempfile::tempdir_in(dir.path()).unwrap();
        let (entry, _) = writer(cell.path(), LedgerSynchronous::Normal, false);
        let db = &entry.db;
        install_view(db);
        db.pragma_update(None, "wal_autocheckpoint", auto).unwrap();
        let (_, syncs, locks) = file_sync::observe(db, None, || {
            file_sync::mark_ordinal(1);
            append(db, 1);
        });
        assert_eq!((syncs.len(), locks.len()), (expected, expected));
        let rows: i64 = db
            .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        finish_writer(entry);
    }
}

fn pinned_reader(root: &Path) -> Value {
    let dir = tempfile::tempdir_in(root).unwrap();
    let (entry, settings) = writer(dir.path(), LedgerSynchronous::Normal, true);
    let path = PathBuf::from(entry.db.path().unwrap());
    install_view(&entry.db);
    append(&entry.db, 1);
    let reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let snapshot_count = |db: &Connection| {
        db.query_row("SELECT count(*) FROM transcript_rows", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(snapshot_count(&reader), 1);
    let phase = |begin: i64, end: i64| {
        let mut worker = Checkpointer::start(path.clone(), LedgerSynchronous::Normal);
        let append_ns: Vec<_> = (begin..=end)
            .map(|ordinal| {
                let start = Instant::now();
                append(&entry.db, ordinal);
                let elapsed = nanos(start.elapsed());
                worker.periodic(ordinal);
                elapsed
            })
            .collect();
        json!({"firstOrdinal": begin, "lastOrdinal": end, "append": distribution(&append_ns),
            "appendSamplesNs": append_ns, "passive": worker.finish(end)})
    };
    let pinned = phase(2, 4097);
    assert_eq!(
        snapshot_count(&reader),
        1,
        "reader did not retain the original snapshot"
    );
    reader.execute_batch("ROLLBACK").unwrap();
    drop(reader);
    let released = phase(4098, 5121);
    assert_eq!(snapshot_count(&entry.db), 5121);
    finish_writer(entry);
    json!({"writerSettings": settings, "oldSnapshotRows": 1, "totalDurableRows": 5121, "pinned": pinned, "released": released})
}

#[test]
#[ignore = "opt-in direct SQLite storage measurements"]
fn captures_direct_storage() {
    let output =
        std::env::var_os("GARCON_GATE_DIRECT_OUTPUT").expect("set GARCON_GATE_DIRECT_OUTPUT");
    let root = std::env::var_os("GARCON_GATE_DIRECT_ROOT")
        .map_or_else(tempfile::tempdir, tempfile::tempdir_in)
        .unwrap();
    let mut artifact = json!({"schemaVersion": 1, "metadata": direct_metadata(root.path()), "payloadBytes": ROW.len(),
        "warmupRows": WARMUP, "rounds": [], "slowSync": null, "complete": false});
    let write =
        |value: &Value| std::fs::write(&output, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    write(&artifact);
    for (durability, count) in [
        (LedgerSynchronous::Normal, 15_000),
        (LedgerSynchronous::Full, 6_000),
    ] {
        for number in 1..=3 {
            for candidate in [number % 2 == 0, number % 2 != 0] {
                let result = round(root.path(), durability, candidate, number, count);
                artifact["rounds"].as_array_mut().unwrap().push(result);
                write(&artifact);
            }
        }
    }
    artifact["slowSync"] = slow_sync(root.path());
    artifact["pinnedReader"] = pinned_reader(root.path());
    artifact["complete"] = json!(true);
    write(&artifact);
}

fn direct_metadata(root: &Path) -> Value {
    let context = std::env::var("GARCON_GATE_STORAGE_CONTEXT").unwrap_or_else(|_| "native".into());
    let bind_mount = if context == "container-bind" {
        let mount = root.parent().unwrap().to_str().unwrap();
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
        let line = mounts
            .lines()
            .find(|line| line.split_whitespace().nth(4) == Some(mount))
            .expect("direct SQLite workspace is not a mountpoint");
        Some(line.to_owned())
    } else {
        assert_eq!(context, "native");
        None
    };
    let commit = std::env::var("GARCON_GATE_DIRECT_COMMIT")
        .unwrap_or_else(|_| command("git", &["rev-parse", "HEAD"]));
    let rust = std::env::var("GARCON_GATE_DIRECT_RUST")
        .unwrap_or_else(|_| command("rustc", &["--version"]));
    json!({"commitSha": commit, "rust": rust, "binarySha256": binary_digest(), "sqlite": rusqlite::version(),
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "storageContext": context, "bindMount": bind_mount,
        "filesystem": std::env::var("GARCON_GATE_FILESYSTEM").ok(), "runnerImage": std::env::var("ImageOS").ok(),
        "runnerImageVersion": std::env::var("ImageVersion").ok()})
}
