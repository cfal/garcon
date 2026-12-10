use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use futures::poll;
use rusqlite::{
    Connection, ffi,
    hooks::{AuthAction, AuthContext, Authorization},
};
use tokio::{task::LocalSet, time::timeout};

use super::*;
use crate::{
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, TranscriptViewId},
    errors::{LedgerError, safe_fence_diagnostic},
    store::{InitializeViewInput, LedgerPin},
};

const WAIT: Duration = Duration::from_secs(10);

fn notice() -> LedgerRowDraft {
    LedgerRowDraft {
        at: "2026-01-01T00:00:00.000Z".into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic WAL fixture".into(),
            detail: LedgerNoticeDetail::Other(json!({"type": "fixture"}).into()),
        },
    }
}

fn managed(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap())
}

async fn warm(
    store: &Rc<TranscriptLedgerStore>,
    chat: &str,
) -> (LedgerKey, LedgerPin, TranscriptViewId) {
    let key = store.register_chat_key(chat).unwrap();
    let pin = store.ensure_open_pinned(&key).await.unwrap();
    let view = store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[notice()],
            },
        )
        .unwrap();
    (key, pin, view.view_id)
}

fn db_path(root: &Path, chat: &str) -> PathBuf {
    root.join(chat).join("ledger-v4.sqlite")
}

fn snapshot(root: &Path, chat: &str) -> Connection {
    let db = Connection::open(db_path(root, chat)).unwrap();
    db.execute_batch("BEGIN; SELECT id FROM transcript_rows")
        .unwrap();
    db
}

fn pragmas(store: &TranscriptLedgerStore, chat: &str) -> (i64, i64) {
    store
        .read(chat, |entry| {
            let get = |name| entry.db.pragma_query_value(None, name, |row| row.get(0));
            Ok((get("busy_timeout")?, get("wal_autocheckpoint")?))
        })
        .unwrap()
}

async fn settled(store: &TranscriptLedgerStore) {
    timeout(WAIT, async {
        while !store.passive_checkpoints.jobs.borrow().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn external_wal_writer_fences_only_writes_without_waiting_or_retrying() {
    LocalSet::new()
        .run_until(async {
            for begin in ["BEGIN IMMEDIATE", "BEGIN EXCLUSIVE"] {
                let root = tempfile::tempdir().unwrap();
                let store = managed(root.path());
                let (_, a, view) = warm(&store, "a").await;
                let (_, b, other) = warm(&store, "b").await;
                let db = Connection::open(db_path(root.path(), "a")).unwrap();
                db.execute_batch(begin).unwrap();
                let start = Instant::now();
                let error = store.append("a", &view, &[notice()]).unwrap_err();
                assert!(
                    start.elapsed() < Duration::from_millis(25),
                    "warm writer waited: {:?}",
                    start.elapsed()
                );
                assert!(matches!(
                    error.downcast_ref(),
                    Some(LedgerError::Fenced { .. })
                ));
                assert_eq!(
                    safe_fence_diagnostic(error.as_ref()).cause_code,
                    "SQLITE_BUSY"
                );
                assert!(!store.state.borrow().fences.has_read_failure("a"));
                assert_eq!(store.current_rows("a").unwrap().len(), 1);
                assert_eq!(store.append("b", &other, &[notice()]).unwrap().len(), 1);
                assert_eq!(store.current_rows("b").unwrap().len(), 2);
                db.execute_batch("ROLLBACK").unwrap();
                let count: i64 = db
                    .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
                    .unwrap();
                assert_eq!(count, 1);
                let error = store.append("a", &view, &[notice()]).unwrap_err();
                assert!(matches!(
                    error.downcast_ref(),
                    Some(LedgerError::Fenced { .. })
                ));
                drop((db, a, b));
                store.close_managed_for_shutdown().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn a_read_blocking_external_exclusive_lock_fences_both_directions() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let (_, a, view) = warm(&store, "a").await;
            let (_, b, other) = warm(&store, "b").await;
            let mode: String = store
                .read("a", |entry| {
                    Ok(entry
                        .db
                        .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?)
                })
                .unwrap();
            assert_eq!(mode, "delete");
            let external = Connection::open(db_path(root.path(), "a")).unwrap();
            external.execute_batch("BEGIN EXCLUSIVE").unwrap();
            let start = Instant::now();
            let error = store.append("a", &view, &[notice()]).unwrap_err();
            assert!(
                start.elapsed() < Duration::from_millis(25),
                "exclusive writer waited: {:?}",
                start.elapsed()
            );
            assert!(matches!(
                error.downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(
                safe_fence_diagnostic(error.as_ref()).cause_code,
                "SQLITE_BUSY"
            );
            assert!(store.state.borrow().fences.has_read_failure("a"));
            assert_eq!(store.append("b", &other, &[notice()]).unwrap().len(), 1);
            external.execute_batch("ROLLBACK").unwrap();
            assert!(matches!(
                store.current_rows("a").unwrap_err().downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            drop((external, a, b));
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn live_managed_pragmas_survive_stage_full_and_eviction() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let key = store.register_chat_key("a").unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            assert_eq!(pragmas(&store, "a"), (0, 0));
            drop(pin);
            let view = store
                .seed_current_view(
                    &key,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[notice()],
                    },
                )
                .await
                .unwrap()
                .view_id;
            let pin = store.pin_installed(&key).unwrap();
            assert_eq!(pragmas(&store, "a"), (0, 0));
            let external = snapshot(root.path(), "a");
            store.append("a", &view, &[notice()]).unwrap();
            let now = store.high_watermark("a").unwrap();
            drop(pin);
            let failure = timeout(
                WAIT,
                store.checkpoint_managed_for_handoff(&key, now.clone()),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(matches!(
                failure.downcast_ref(),
                Some(LedgerError::IncompleteCheckpoint { .. })
            ));
            let pin = store.pin_installed(&key).unwrap();
            assert_eq!(pragmas(&store, "a"), (0, 0));
            drop((pin, external));
            store
                .checkpoint_managed_for_handoff(&key, now)
                .await
                .unwrap();
            let pin = store.pin_installed(&key).unwrap();
            assert_eq!(pragmas(&store, "a"), (0, 0));
            drop(pin);
            store.evict_if_idle(&key).await.unwrap();
            let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
            assert_eq!(pragmas(&store, "a"), (0, 0));
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn full_checkpoint_restoration_failure_fences_the_returned_writer() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let (key, pin, view) = warm(&store, "a").await;
            let head = store.high_watermark("a").unwrap();
            store
                .read("a", |entry| {
                    entry
                        .db
                        .authorizer(Some(|context: AuthContext<'_>| match context.action {
                            AuthAction::Pragma {
                                pragma_name: "wal_autocheckpoint",
                                ..
                            } => Authorization::Deny,
                            _ => Authorization::Allow,
                        }))?;
                    Ok(())
                })
                .unwrap();
            drop(pin);
            let failure = store
                .checkpoint_managed_for_handoff(&key, head)
                .await
                .unwrap_err();
            assert!(matches!(
                failure.downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(
                safe_fence_diagnostic(failure.as_ref()).cause_code,
                "SQLITE_AUTH"
            );
            assert!(matches!(
                store.pin_installed(&key),
                Err(error) if matches!(error.downcast_ref(), Some(LedgerError::Fenced { .. }))
            ));
            assert!(store.current_rows("a").is_err());
            assert!(store.append("a", &view, &[notice()]).is_err());
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_pinned_wal_reader_gets_a_deduplicated_warning_and_one_recovery() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let (_, pin, view) = warm(&store, "a").await;
            let db = snapshot(root.path(), "a");
            let initial_frames = checkpoint(&db_path(root.path(), "a")).unwrap().log_frames;
            store.configure_passive_checkpoints_for_test(1, usize::MAX, 1, i64::MAX);
            for _ in 0..8 {
                store.append("a", &view, &[notice()]).unwrap();
                settled(&store).await;
            }
            {
                let events = store.passive_checkpoints.events.borrow();
                assert!((1..8).contains(&events.len()), "{events:?}");
                let (first, value) = &events[0];
                assert_eq!(*first, "lag");
                assert_eq!(value["chat_id"], "a");
                assert_eq!(value["busy"], 0);
                assert!(value["lag_frames"].as_i64().unwrap() > 0);
                assert!(value["log_frames"].as_i64().unwrap() > initial_frames);
                assert_eq!(value.as_object().unwrap().len(), 6);
            }
            drop(db);
            for _ in 0..2 {
                store.append("a", &view, &[notice()]).unwrap();
                settled(&store).await;
            }
            {
                let events = store.passive_checkpoints.events.borrow();
                let recovered = events
                    .iter()
                    .filter(|(kind, _)| *kind == "recovered")
                    .collect::<Vec<_>>();
                assert_eq!(recovered.len(), 1, "{events:?}");
                assert_eq!(
                    recovered[0].1["log_frames"],
                    recovered[0].1["checkpointed_frames"]
                );
            }
            assert!(store.passive_checkpoints.lag.borrow().is_empty());
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_background_checkpoint_lets_the_next_warm_commit_shrink_the_wal_to_its_limit() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let (_, pin, view) = warm(&store, "a").await;
            let database = db_path(root.path(), "a");
            let wal = database.with_file_name("ledger.sqlite-wal");
            let wal_bytes = || std::fs::metadata(&wal).unwrap().len();
            let limit = crate::connection_setup::WAL_SIZE_LIMIT_BYTES as u64;
            let bulky = LedgerRowDraft {
                data: LedgerRowData::Notice {
                    message: "x".repeat(64 * 1024),
                    detail: LedgerNoticeDetail::Other(json!({"type": "fixture"}).into()),
                },
                ..notice()
            };
            let rows: Vec<_> = std::iter::repeat_n(bulky, 96).collect();
            store.configure_passive_checkpoints_for_test(1, usize::MAX, i64::MAX, i64::MAX);
            store.append("a", &view, &rows).unwrap();
            settled(&store).await;
            let grown = wal_bytes();
            assert!(grown > limit, "{grown}");
            store.append("a", &view, &[notice()]).unwrap();
            let committed = wal_bytes();
            assert!(committed <= limit, "{committed}");
            settled(&store).await;
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

struct HeldClose {
    close: test_fault::Gate,
    closed: test_fault::Gate,
}

fn hold_before_passive_close(store: &TranscriptLedgerStore, chat: &str) -> HeldClose {
    let path = store.ledger_directory_for_test(chat);
    HeldClose {
        close: test_fault::hold(fault_points::PASSIVE_CHECKPOINT_CLOSE, &path),
        closed: test_fault::pass(fault_points::PASSIVE_CHECKPOINT_CLOSED, &path),
    }
}

#[derive(Clone, Copy, Debug)]
enum Retire {
    Close,
    Evict,
    Delete,
    Full,
    Reset,
    Shutdown,
}

#[tokio::test]
async fn retirement_joins_an_open_passive_handle_before_touching_the_writer() {
    LocalSet::new().run_until(async {
        for op in [Retire::Close, Retire::Evict, Retire::Delete, Retire::Full, Retire::Reset, Retire::Shutdown] {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let (key, pin, view) = warm(&store, "a").await;
            let mut held = hold_before_passive_close(&store, "a");
            store.configure_passive_checkpoints_for_test(1, usize::MAX, i64::MAX, i64::MAX);
            store.append("a", &view, &[notice()]).unwrap();
            let head = store.high_watermark("a").unwrap();
            let hit_writer = Arc::new(AtomicBool::new(false));
            let hit = hit_writer.clone();
            store.read("a", |entry| {
                entry.db.authorizer(Some(move |context: AuthContext<'_>| {
                    if matches!(context.action, AuthAction::Pragma { pragma_name: "wal_checkpoint", .. }) {
                        hit.store(true, Ordering::Release);
                    }
                    Authorization::Allow
                }))?;
                Ok(())
            }).unwrap();
            timeout(WAIT, held.close.entered()).await.unwrap();
            store.append("a", &view, &[notice()]).unwrap();
            let head = if matches!(op, Retire::Full) { store.high_watermark("a").unwrap() } else { head };
            let job = store.passive_checkpoints.jobs.borrow().get(&key).unwrap().clone();
            assert!(job.rerun_needed.get());
            drop(pin);
            let pending = async {
                match op {
                    Retire::Close => store.close_managed_chat(&key).await,
                    Retire::Evict => store.evict_if_idle(&key).await,
                    Retire::Delete => store.delete_chat(&key).await,
                    Retire::Full => store.checkpoint_managed_for_handoff(&key, head).await.map(drop),
                    Retire::Reset => store.reset_managed().await,
                    Retire::Shutdown => store.close_managed_for_shutdown().await,
                }
            };
            let mut pending = Box::pin(pending);
            assert!(poll!(pending.as_mut()).is_pending(), "{op:?}");
            timeout(WAIT, async {
                tokio::select! {
                    result = &mut pending => panic!("{op:?} completed before the checkpoint closed: {result:?}"),
                    () = job.cancel.cancelled() => {},
                }
            }).await.unwrap();
            assert!(!job.rerun_needed.get(), "{op:?}");
            assert!(!job.joined.is_cancelled(), "{op:?}: joined before physical close");
            assert!(!hit_writer.load(Ordering::Acquire), "{op:?}");
            assert!(root.path().join("a").is_dir(), "{op:?}");
            held.close.release();
            timeout(WAIT, held.closed.entered()).await.unwrap();
            timeout(WAIT, pending).await.unwrap().unwrap();
            assert!(hit_writer.load(Ordering::Acquire), "{op:?}");
            assert!(job.joined.is_cancelled(), "{op:?}");
            if matches!(op, Retire::Delete) {
                assert!(!root.path().join("a").exists());
            }
            if !matches!(op, Retire::Shutdown) {
                store.close_managed_for_shutdown().await.unwrap();
            }
        }
    }).await;
}

#[tokio::test]
async fn warm_appends_share_wal_with_passive_and_activity_during_eviction() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            #[cfg(feature = "test-support")]
            let (recorder, _loop_marker, before) = {
                let recorder = crate::storage_gate::Recorder::install(root.path());
                let marker = recorder.mark_controller_loop();
                let before = recorder.loop_io();
                (recorder, marker, before)
            };
            let store = managed(root.path());
            let (_, pin, view) = warm(&store, "a").await;
            let (other, other_pin, _) = warm(&store, "b").await;
            drop(other_pin);
            let mut held = hold_before_passive_close(&store, "a");
            store.configure_passive_checkpoints_for_test(1, usize::MAX, i64::MAX, i64::MAX);
            store.append("a", &view, &[notice()]).unwrap();
            timeout(WAIT, held.close.entered()).await.unwrap();
            let writes = async {
                for _ in 0..16 {
                    assert_eq!(store.append("a", &view, &[notice()]).unwrap().len(), 1);
                    tokio::task::yield_now().await;
                }
                held.close.release();
                for _ in 0..240 {
                    assert_eq!(store.append("a", &view, &[notice()]).unwrap().len(), 1);
                    tokio::task::yield_now().await;
                }
            };
            let activity = async {
                for _ in 0..12 {
                    assert_eq!(store.last_run_outcome("a", &view).await.unwrap(), None);
                }
            };
            let eviction = async {
                for _ in 0..8 {
                    store.evict_if_idle(&other).await.unwrap();
                    let pin = store.probe_existing_pinned(&other).await.unwrap().unwrap();
                    drop(pin);
                }
            };
            timeout(WAIT, async { tokio::join!(writes, activity, eviction) })
                .await
                .unwrap();
            timeout(WAIT, held.closed.entered()).await.unwrap();
            settled(&store).await;
            assert_eq!(store.current_rows("a").unwrap().len(), 258);
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
            #[cfg(feature = "test-support")]
            {
                let after = recorder.loop_io();
                assert_eq!(after.opens_on_loop, before.opens_on_loop);
                assert_eq!(after.closes_on_loop, before.closes_on_loop);
                assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
            }
        })
        .await;
}

fn wal_index_file(db: &Connection) -> *mut ffi::sqlite3_file {
    db.query_row("PRAGMA schema_version", [], |_| Ok(()))
        .unwrap();
    let mut file = std::ptr::null_mut::<ffi::sqlite3_file>();
    // SAFETY: FILE_POINTER stores the main database file, which lives as long as `db`.
    let code = unsafe {
        ffi::sqlite3_file_control(
            db.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            std::ptr::from_mut(&mut file).cast(),
        )
    };
    assert_eq!(code, ffi::SQLITE_OK);
    file
}

fn wal_write_lock(file: *mut ffi::sqlite3_file, flags: std::ffi::c_int) -> std::ffi::c_int {
    // SAFETY: `file` belongs to an open WAL database whose index is mapped.
    unsafe { (*(*file).pMethods).xShmLock.unwrap()(file, 0, 1, flags) }
}

#[tokio::test]
async fn an_off_loop_handle_never_takes_the_wal_write_lock_that_fences_warm_writes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let (_, pin, view) = warm(&store, "a").await;
            let path = db_path(root.path(), "a");
            let off_loop =
                crate::off_loop_connection::open(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let stock =
                Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let (off_loop_file, stock_file) = (wal_index_file(&off_loop), wal_index_file(&stock));
            for mode in [ffi::SQLITE_SHM_EXCLUSIVE, ffi::SQLITE_SHM_SHARED] {
                assert_eq!(
                    wal_write_lock(off_loop_file, ffi::SQLITE_SHM_LOCK | mode),
                    ffi::SQLITE_BUSY
                );
            }
            assert_eq!(store.append("a", &view, &[notice()]).unwrap().len(), 1);
            let lock = ffi::SQLITE_SHM_LOCK | ffi::SQLITE_SHM_EXCLUSIVE;
            assert_eq!(wal_write_lock(stock_file, lock), ffi::SQLITE_OK);
            let start = Instant::now();
            let error = store.append("a", &view, &[notice()]).unwrap_err();
            assert!(start.elapsed() < Duration::from_millis(25));
            assert!(matches!(
                error.downcast_ref(),
                Some(LedgerError::Fenced { .. })
            ));
            assert_eq!(
                safe_fence_diagnostic(error.as_ref()).cause_code,
                "SQLITE_BUSY"
            );
            let unlock = ffi::SQLITE_SHM_UNLOCK | ffi::SQLITE_SHM_EXCLUSIVE;
            assert_eq!(wal_write_lock(stock_file, unlock), ffi::SQLITE_OK);
            let rows: i64 = off_loop
                .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
                .unwrap();
            assert_eq!(rows, 2);
            drop((off_loop, stock, pin));
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[tokio::test]
async fn warm_appends_survive_concurrent_off_loop_header_reads() {
    const APPENDS: usize = 1_000;
    const READERS: usize = 3;
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = managed(root.path());
            let (_, pin, view) = warm(&store, "a").await;
            store.configure_passive_checkpoints_for_test(1, usize::MAX, i64::MAX, i64::MAX);
            let path = db_path(root.path(), "a");
            let stop = StopOnDrop(Arc::new(AtomicBool::new(false)));
            let reading = Arc::new(AtomicUsize::new(0));
            let readers = (0..READERS)
                .map(|_| {
                    let (path, stop, reading) = (path.clone(), stop.0.clone(), reading.clone());
                    std::thread::spawn(move || {
                        let mut reads = 0_usize;
                        while !stop.load(Ordering::Acquire) {
                            let db = crate::off_loop_connection::open(
                                &path,
                                OpenFlags::SQLITE_OPEN_READ_ONLY,
                            )
                            .unwrap();
                            for _ in 0..16 {
                                db.query_row(
                                    "SELECT max(id & 4294967295) FROM transcript_rows",
                                    [],
                                    |_| Ok(()),
                                )
                                .unwrap();
                                reads += 1;
                            }
                            db.close().unwrap();
                            if reads == 16 {
                                reading.fetch_add(1, Ordering::Release);
                            }
                        }
                        reads
                    })
                })
                .collect::<Vec<_>>();
            let writes = async {
                while reading.load(Ordering::Acquire) < READERS {
                    tokio::task::yield_now().await;
                }
                for append in 0..APPENDS {
                    assert_eq!(store.append("a", &view, &[notice()]).unwrap().len(), 1);
                    if append % 8 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
                stop.0.store(true, Ordering::Release);
            };
            let activity = async {
                while !stop.0.load(Ordering::Acquire) {
                    assert_eq!(store.last_run_outcome("a", &view).await.unwrap(), None);
                }
            };
            timeout(WAIT, async { tokio::join!(writes, activity) })
                .await
                .unwrap();
            for reader in readers {
                assert!(reader.join().unwrap() > 0);
            }
            settled(&store).await;
            assert_eq!(store.current_rows("a").unwrap().len(), APPENDS + 1);
            drop(pin);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn gate_stock_timeout_is_scoped_and_fast_fail_records_real_sqlite_entry() {
    use crate::storage_gate::{IoKind, Recorder};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let store = managed(root.path());
            let (key, a, view) = warm(&store, "a").await;
            let (_, b, _) = warm(&store, "b").await;
            store
                .with_storage_gate_connection("a", |db| {
                    Ok(db.busy_timeout(crate::connection_setup::OFF_LOOP_BUSY_TIMEOUT)?)
                })
                .unwrap();
            assert_eq!(pragmas(&store, "a"), (5_000, 0));
            assert_eq!(pragmas(&store, "b"), (0, 0));
            drop((a, b));
            store.evict_if_idle(&key).await.unwrap();
            let reopened = store.probe_existing_pinned(&key).await.unwrap().unwrap();
            assert_eq!(pragmas(&store, "a"), (0, 0));
            let path = db_path(root.path(), "a");
            let locker = Connection::open(&path).unwrap();
            locker.execute_batch("BEGIN IMMEDIATE").unwrap();
            let (entered, receipt) = std::sync::mpsc::sync_channel(1);
            recorder.observe_next_io(path, IoKind::WarmWriter, entered);
            assert!(store.append("a", &view, &[notice()]).is_err());
            let records = recorder.take_io();
            let [record] = records.as_slice() else {
                panic!("expected one warm-writer receipt");
            };
            assert_eq!(record.kind, IoKind::WarmWriter);
            assert!(record.entered_on_loop);
            assert!(!record.success);
            assert_eq!(
                record.entered_us,
                recorder.micros(receipt.try_recv().unwrap())
            );
            drop(locker);
            drop(reopened);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reader_pinned_incomplete_close_time_passive_never_blocks_retirement() {
    LocalSet::new()
        .run_until(async {
            for op in [
                Retire::Close,
                Retire::Evict,
                #[cfg(not(windows))]
                Retire::Delete,
                Retire::Shutdown,
            ] {
                let root = tempfile::tempdir().unwrap();
                let store = managed(root.path());
                let (key, pin, view) = warm(&store, "a").await;
                let external = snapshot(root.path(), "a");
                store.append("a", &view, &[notice()]).unwrap();
                let frames = checkpoint(&db_path(root.path(), "a")).unwrap();
                assert!(frames.log_frames > frames.checkpointed_frames, "{frames:?}");
                drop(pin);
                timeout(Duration::from_secs(2), async {
                    match op {
                        Retire::Close => store.close_managed_chat(&key).await,
                        Retire::Evict => store.evict_if_idle(&key).await,
                        Retire::Delete => store.delete_chat(&key).await,
                        Retire::Shutdown => store.close_managed_for_shutdown().await,
                        _ => unreachable!(),
                    }
                })
                .await
                .unwrap()
                .unwrap();
                drop(external);
                if !matches!(op, Retire::Shutdown) {
                    store.close_managed_for_shutdown().await.unwrap();
                }
            }
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn gate_delete_reaches_physical_close_despite_reader_pinned_checkpoint() {
    use crate::storage_gate::{IoKind, Recorder, hold_io_for_test};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let store = managed(root.path());
            let (key, pin, view) = warm(&store, "a").await;
            let reader = snapshot(root.path(), "a");
            store.append("a", &view, &[notice()]).unwrap();
            let frames = checkpoint(&db_path(root.path(), "a")).unwrap();
            assert!(frames.log_frames > frames.checkpointed_frames, "{frames:?}");
            drop(pin);
            let mut close =
                hold_io_for_test(IoKind::PhysicalClose, db_path(root.path(), "a")).unwrap();
            let mut delete = Box::pin(store.delete_chat(&key));
            assert!(poll!(delete.as_mut()).is_pending());
            timeout(WAIT, close.entered()).await.unwrap().unwrap();
            assert!(root.path().join("a").is_dir());
            reader.close().unwrap();
            close.release();
            timeout(WAIT, delete).await.unwrap().unwrap();
            assert!(!root.path().join("a").exists());
            let receipts = recorder.take_io();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].kind, IoKind::PhysicalClose);
            assert!(receipts[0].success);
            store.close_managed_for_shutdown().await.unwrap();
        })
        .await;
}
