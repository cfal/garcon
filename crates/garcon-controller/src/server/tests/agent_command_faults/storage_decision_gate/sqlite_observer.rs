use std::{cell::RefCell, ffi::c_int, ptr};

use garcon_ledger::{sqlite_operations::LedgerResult, storage_gate::Recorder};
use rusqlite::Connection;
use rusqlite::ffi::{self, sqlite3_file, sqlite3_io_methods};
use serde::Serialize;
use serde_json::{Value, json};

use super::{Duration, Instant, thread};

type Sync = unsafe extern "C" fn(*mut sqlite3_file, c_int) -> c_int;
type ShmLock = unsafe extern "C" fn(*mut sqlite3_file, c_int, c_int, c_int) -> c_int;

// SQLite's WAL_CKPT_LOCK byte in the documented VFS shared-memory lock area.
const WAL_CHECKPOINT_LOCK: c_int = 1;

struct State {
    original: Sync,
    original_shm_lock: Option<ShmLock>,
    delay: Option<Duration>,
    ordinal: i64,
    committing: bool,
    observations: Vec<FileSync>,
    checkpoint_started: Option<Instant>,
    checkpoints: Vec<CheckpointSpan>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileSync {
    pub(super) ordinal: i64,
    pub(super) held_ns: u64,
    sync_ns: u64,
    flags: c_int,
    result: c_int,
}

pub(super) struct CheckpointSpan {
    pub(super) ordinal: i64,
    pub(super) started: Instant,
    pub(super) finished: Instant,
}

pub(super) fn mark_ordinal(ordinal: i64) {
    STATE.with_borrow_mut(|state| state.as_mut().unwrap().ordinal = ordinal);
}

pub(super) fn commit_phase(committing: bool) {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.committing = committing;
        }
    });
}

unsafe extern "C" fn sync(file: *mut sqlite3_file, flags: c_int) -> c_int {
    let Some((original, delay, ordinal)) = STATE.with_borrow_mut(|state| {
        state
            .as_mut()
            .map(|state| (state.original, state.delay.take(), state.ordinal))
    }) else {
        return ffi::SQLITE_IOERR;
    };
    let started = Instant::now();
    if let Some(delay) = delay {
        thread::sleep(delay);
    }
    let resumed = Instant::now();
    // SAFETY: SQLite supplied the open file and its original sync flags.
    let result = unsafe { original(file, flags) };
    let completed = Instant::now();
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.observations.push(FileSync {
                ordinal,
                held_ns: (resumed - started).as_nanos() as u64,
                sync_ns: (completed - resumed).as_nanos() as u64,
                flags,
                result,
            });
        }
    });
    result
}

unsafe extern "C" fn shm_lock(
    file: *mut sqlite3_file,
    offset: c_int,
    count: c_int,
    flags: c_int,
) -> c_int {
    let Some(original) =
        STATE.with_borrow(|state| state.as_ref().and_then(|state| state.original_shm_lock))
    else {
        return ffi::SQLITE_IOERR;
    };
    let before = Instant::now();
    // SAFETY: The original VFS owns this file handle and defines the lock coordinates and flags.
    let result = unsafe { original(file, offset, count, flags) };
    if result == ffi::SQLITE_OK
        && offset == WAL_CHECKPOINT_LOCK
        && count == 1
        && flags & ffi::SQLITE_SHM_EXCLUSIVE != 0
    {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                if flags & ffi::SQLITE_SHM_LOCK != 0 && (state.ordinal == 0 || state.committing) {
                    state.checkpoint_started = Some(Instant::now());
                } else if flags & ffi::SQLITE_SHM_UNLOCK != 0
                    && let Some(started) = state.checkpoint_started.take()
                {
                    state.checkpoints.push(CheckpointSpan {
                        ordinal: state.ordinal,
                        started,
                        finished: before,
                    });
                }
            }
        });
    }
    result
}

pub(super) fn observe<T>(
    db: &Connection,
    delay: Option<Duration>,
    work: impl FnOnce() -> T,
) -> (T, Vec<FileSync>, Vec<CheckpointSpan>) {
    let (output, state) = observe_file(db, delay, work);
    (output, state.observations, state.checkpoints)
}

pub(super) fn checkpoints<T>(
    db: &Connection,
    work: impl FnOnce() -> T,
) -> (T, Vec<CheckpointSpan>) {
    let (output, state) = observe_file(db, None, work);
    assert!(
        state.checkpoint_started.is_none(),
        "checkpoint lock was not released within the append"
    );
    (output, state.checkpoints)
}

pub(super) fn append_receipt(
    db: &Connection,
    recorder: &Recorder,
    work: &mut dyn FnMut() -> LedgerResult<()>,
) -> (LedgerResult<()>, Value) {
    let number = |pragma| {
        db.query_row(pragma, [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let journal: String = db
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    let settings = json!({"journalMode": journal, "synchronous": number("PRAGMA synchronous"),
        "autoCheckpointPages": number("PRAGMA wal_autocheckpoint"), "busyTimeoutMs": number("PRAGMA busy_timeout")});
    let frames = || {
        db.query_row("PRAGMA wal_checkpoint(NOOP)", [], |row| {
            Ok([row.get::<_, i64>(0)?, row.get(1)?, row.get(2)?])
        })
        .unwrap()
    };
    let before = frames();
    let started = Instant::now();
    let (result, checkpoints) = checkpoints(db, work);
    let completed = Instant::now();
    let after = frames();
    let spans: Vec<_> = checkpoints
        .iter()
        .map(|span| {
            json!({"enteredUs": recorder.micros(span.started),
        "exitedUs": recorder.micros(span.finished)})
        })
        .collect();
    (
        result,
        json!({"appendStartedUs": recorder.micros(started), "appendCompletedUs": recorder.micros(completed),
        "onLoop": recorder.on_loop(), "writerSettings": settings, "walBefore": before, "walAfter": after, "checkpointLocks": spans}),
    )
}

fn observe_file<T>(
    db: &Connection,
    delay: Option<Duration>,
    work: impl FnOnce() -> T,
) -> (T, State) {
    let mut file: *mut sqlite3_file = ptr::null_mut();
    // SAFETY: The control expects this exact out parameter; the connection stays open on this thread.
    let code = unsafe {
        ffi::sqlite3_file_control(
            db.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            (&raw mut file).cast(),
        )
    };
    assert_eq!(code, ffi::SQLITE_OK);
    assert!(!file.is_null());
    // SAFETY: The pointer describes this connection's live main file. SQLite keeps its original table alive.
    let original = unsafe { (*file).pMethods };
    assert!(!original.is_null());
    // SAFETY: The live file owns a valid method table for the duration of this observation.
    let mut replacement = unsafe { *original };
    STATE.with_borrow_mut(|state| {
        assert!(state.is_none());
        *state = Some(State {
            original: replacement.xSync.unwrap(),
            original_shm_lock: replacement.xShmLock,
            delay,
            ordinal: 0,
            committing: false,
            observations: Vec::new(),
            checkpoint_started: None,
            checkpoints: Vec::new(),
        });
    });
    replacement.xSync = Some(sync);
    assert!(
        replacement.xShmLock.is_some(),
        "the ledger VFS does not support WAL locks"
    );
    replacement.xShmLock = Some(shm_lock);
    struct Restore(*mut sqlite3_file, *const sqlite3_io_methods);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: This guard ends before the replacement table or SQLite connection.
            unsafe { (*self.0).pMethods = self.1 };
            STATE.with_borrow_mut(|state| {
                state.take();
            });
        }
    }
    // SAFETY: Only this thread uses the selected file handle, and the guard restores its table on any exit.
    unsafe { (*file).pMethods = &raw const replacement };
    let guard = Restore(file, original);
    let output = work();
    let observations = STATE.with_borrow_mut(|state| state.take().unwrap());
    drop(guard);
    (output, observations)
}
