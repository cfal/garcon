use std::{cell::RefCell, ffi::c_int, ptr};

use rusqlite::ffi::{self, sqlite3_file, sqlite3_io_methods};
use serde::Serialize;

use super::*;

type Sync = unsafe extern "C" fn(*mut sqlite3_file, c_int) -> c_int;

struct State {
    original: Sync,
    delay: Option<Duration>,
    ordinal: i64,
    observations: Vec<FileSync>,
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

pub(super) fn mark_ordinal(ordinal: i64) {
    STATE.with_borrow_mut(|state| state.as_mut().unwrap().ordinal = ordinal);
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
                held_ns: nanos(resumed - started),
                sync_ns: nanos(completed - resumed),
                flags,
                result,
            });
        }
    });
    result
}

pub(super) fn observe<T>(
    db: &Connection,
    delay: Option<Duration>,
    work: impl FnOnce() -> T,
) -> (T, Vec<FileSync>) {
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
            delay,
            ordinal: 0,
            observations: Vec::new(),
        });
    });
    replacement.xSync = Some(sync);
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
    let observations = STATE.with_borrow_mut(|state| state.take().unwrap().observations);
    drop(guard);
    (output, observations)
}
