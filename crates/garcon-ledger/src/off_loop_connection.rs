//! Opens the in-process ledger handles that run beside an installed warm
//! writer: background checkpoints and activity reads.
//!
//! SQLite reads the WAL-index header without a lock. A reader that finds its
//! two copies torn by a commit in progress takes the WAL write lock for a
//! moment and reads them again (`walIndexReadHdr`). The warm writer runs with
//! `busy_timeout = 0`, so a write that begins inside that moment fails with
//! `SQLITE_BUSY` and fences the chat. These handles open through a VFS that
//! wraps the default one and refuses them the WAL write lock, so SQLite treats
//! the torn header as a transient conflict: a read retries until the writer
//! has published the header, and a passive checkpoint reports itself busy.
//! Only the serving writer, and handles outside this process, ever hold that
//! lock, so an external writer lock still fences a warm write at once.
//!
//! A handle refused the write lock cannot run WAL recovery, which the first
//! connection to a database needs. Open one only while the chat's warm writer
//! is installed; retirement joins these handles before it closes the writer.

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    path::Path,
    ptr,
    sync::LazyLock,
};

use rusqlite::{Connection, OpenFlags, ffi};

const VFS_NAME: &CStr = c"garcon-ledger-off-loop";

/// The writer lock's slot among the WAL-index locks, which the WAL format
/// fixes (<https://sqlite.org/walformat.html#locks>).
const WAL_WRITE_LOCK: c_int = 0;

static REGISTRATION: LazyLock<c_int> = LazyLock::new(register);

pub(crate) fn open(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    match *REGISTRATION {
        ffi::SQLITE_OK => Connection::open_with_flags_and_vfs(path, flags, VFS_NAME),
        code => Err(rusqlite::Error::SqliteFailure(
            ffi::Error::new(code),
            Some("Off-loop ledger VFS registration failed".into()),
        )),
    }
}

/// A file this VFS opened. The default VFS's own file follows it in the same
/// allocation, which SQLite sizes by `szOsFile`.
#[repr(C)]
struct OffLoopFile {
    base: ffi::sqlite3_file,
    root: *mut ffi::sqlite3_file,
}

const FILE_HEADER_BYTES: c_int = size_of::<OffLoopFile>() as c_int;

fn register() -> c_int {
    // SAFETY: a null name selects the default VFS, which stays registered for
    // the life of the process.
    let root = unsafe { ffi::sqlite3_vfs_find(ptr::null()) };
    if root.is_null() {
        return ffi::SQLITE_ERROR;
    }
    // SAFETY: `root` is the registered default VFS.
    let (version, file_bytes, max_path) =
        unsafe { ((*root).iVersion, (*root).szOsFile, (*root).mxPathname) };
    let vfs = Box::leak(Box::new(ffi::sqlite3_vfs {
        // Version 3 adds only the system-call overrides SQLite's own tests use.
        iVersion: version.min(2),
        szOsFile: FILE_HEADER_BYTES + file_bytes,
        mxPathname: max_path,
        pNext: ptr::null_mut(),
        zName: VFS_NAME.as_ptr(),
        pAppData: root.cast(),
        xOpen: Some(open_file),
        xDelete: Some(delete),
        xAccess: Some(access),
        xFullPathname: Some(full_pathname),
        xDlOpen: Some(dl_open),
        xDlError: Some(dl_error),
        xDlSym: Some(dl_sym),
        xDlClose: Some(dl_close),
        xRandomness: Some(randomness),
        xSleep: Some(sleep),
        xCurrentTime: Some(current_time),
        xGetLastError: Some(get_last_error),
        xCurrentTimeInt64: Some(current_time_int64),
        xSetSystemCall: None,
        xGetSystemCall: None,
        xNextSystemCall: None,
    }));
    // SAFETY: the leaked VFS outlives every connection that names it.
    unsafe { ffi::sqlite3_vfs_register(vfs, 0) }
}

unsafe extern "C" fn open_file(
    vfs: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    // SAFETY: SQLite passes this VFS, whose `pAppData` is the default VFS.
    let root_vfs = unsafe { (*vfs).pAppData.cast::<ffi::sqlite3_vfs>() };
    let wrapper = file.cast::<OffLoopFile>();
    // SAFETY: SQLite allocated `szOsFile` bytes at `file`: the wrapper, then
    // room for the default VFS's file.
    let root = unsafe { wrapper.add(1) }.cast::<ffi::sqlite3_file>();
    // SAFETY: as above, the wrapper is writable.
    unsafe { (*wrapper).root = root };
    // SAFETY: the default VFS is registered and fully initialized.
    let Some(open) = (unsafe { (*root_vfs).xOpen }) else {
        // SAFETY: as above.
        unsafe { (*wrapper).base.pMethods = ptr::null() };
        return ffi::SQLITE_CANTOPEN;
    };
    // SAFETY: the default VFS opens its own file in the space reserved for it.
    let code = unsafe { open(root_vfs, name, root, flags, out_flags) };
    // SAFETY: the default VFS sets its file's methods, possibly to null, even
    // when the open fails.
    let root_methods = unsafe { (*root).pMethods };
    let methods = if root_methods.is_null() {
        ptr::null()
    } else {
        // SAFETY: a non-null methods pointer refers to the default VFS's table.
        let version = unsafe { (*root_methods).iVersion }.clamp(1, 3);
        &raw const METHODS[(version - 1) as usize]
    };
    // SAFETY: as above, the wrapper is writable.
    unsafe { (*wrapper).base.pMethods = methods };
    code
}

/// Declares a VFS method that forwards to the default VFS, returning
/// `$missing` when the default VFS lacks it.
macro_rules! forward_vfs {
    ($name:ident, $method:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty, $missing:expr)?) => {
        unsafe extern "C" fn $name(vfs: *mut ffi::sqlite3_vfs $(, $arg: $ty)*) $(-> $ret)? {
            // SAFETY: SQLite passes this VFS, whose `pAppData` is the default VFS.
            let root = unsafe { (*vfs).pAppData.cast::<ffi::sqlite3_vfs>() };
            // SAFETY: the default VFS is registered and fully initialized.
            let Some(method) = (unsafe { (*root).$method }) else {
                return $($missing)?;
            };
            // SAFETY: SQLite's own arguments are forwarded unchanged.
            unsafe { method(root $(, $arg)*) }
        }
    };
}

forward_vfs!(
    delete,
    xDelete(name: *const c_char, sync_dir: c_int) -> c_int,
    ffi::SQLITE_IOERR_DELETE
);
forward_vfs!(
    access,
    xAccess(name: *const c_char, flags: c_int, out: *mut c_int) -> c_int,
    ffi::SQLITE_IOERR_ACCESS
);
forward_vfs!(
    full_pathname,
    xFullPathname(name: *const c_char, size: c_int, out: *mut c_char) -> c_int,
    ffi::SQLITE_CANTOPEN
);
forward_vfs!(
    dl_open,
    xDlOpen(name: *const c_char) -> *mut c_void,
    ptr::null_mut()
);
forward_vfs!(dl_error, xDlError(size: c_int, out: *mut c_char));
forward_vfs!(dl_close, xDlClose(handle: *mut c_void));
forward_vfs!(
    randomness,
    xRandomness(size: c_int, out: *mut c_char) -> c_int,
    0
);
forward_vfs!(sleep, xSleep(micros: c_int) -> c_int, 0);
forward_vfs!(
    current_time,
    xCurrentTime(now: *mut f64) -> c_int,
    ffi::SQLITE_ERROR
);
forward_vfs!(
    get_last_error,
    xGetLastError(size: c_int, out: *mut c_char) -> c_int,
    0
);
forward_vfs!(
    current_time_int64,
    xCurrentTimeInt64(now: *mut i64) -> c_int,
    ffi::SQLITE_ERROR
);

type DlSymbol = Option<unsafe extern "C" fn(*mut ffi::sqlite3_vfs, *mut c_void, *const c_char)>;

unsafe extern "C" fn dl_sym(
    vfs: *mut ffi::sqlite3_vfs,
    handle: *mut c_void,
    symbol: *const c_char,
) -> DlSymbol {
    // SAFETY: SQLite passes this VFS, whose `pAppData` is the default VFS.
    let root = unsafe { (*vfs).pAppData.cast::<ffi::sqlite3_vfs>() };
    // SAFETY: the default VFS is registered and fully initialized.
    let method = (unsafe { (*root).xDlSym })?;
    // SAFETY: SQLite's own arguments are forwarded unchanged.
    unsafe { method(root, handle, symbol) }
}

/// Declares a file method that forwards to the default VFS's file, returning
/// `$missing` when that file lacks it.
macro_rules! forward_file {
    ($name:ident, $method:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty, $missing:expr)?) => {
        unsafe extern "C" fn $name(file: *mut ffi::sqlite3_file $(, $arg: $ty)*) $(-> $ret)? {
            // SAFETY: SQLite calls file methods only on a file this VFS opened,
            // and its default-VFS file stays open until `xClose` returns.
            let root = unsafe { (*file.cast::<OffLoopFile>()).root };
            // SAFETY: the wrapper has methods only when the default VFS set its own.
            let Some(method) = (unsafe { (*(*root).pMethods).$method }) else {
                return $($missing)?;
            };
            // SAFETY: SQLite's own arguments are forwarded unchanged.
            unsafe { method(root $(, $arg)*) }
        }
    };
}

forward_file!(close, xClose() -> c_int, ffi::SQLITE_OK);
forward_file!(
    read,
    xRead(buffer: *mut c_void, amount: c_int, offset: i64) -> c_int,
    ffi::SQLITE_IOERR_READ
);
forward_file!(
    write,
    xWrite(buffer: *const c_void, amount: c_int, offset: i64) -> c_int,
    ffi::SQLITE_IOERR_WRITE
);
forward_file!(
    truncate,
    xTruncate(size: i64) -> c_int,
    ffi::SQLITE_IOERR_TRUNCATE
);
forward_file!(sync, xSync(flags: c_int) -> c_int, ffi::SQLITE_IOERR_FSYNC);
forward_file!(
    file_size,
    xFileSize(size: *mut i64) -> c_int,
    ffi::SQLITE_IOERR_FSTAT
);
forward_file!(lock, xLock(level: c_int) -> c_int, ffi::SQLITE_IOERR_LOCK);
forward_file!(
    unlock,
    xUnlock(level: c_int) -> c_int,
    ffi::SQLITE_IOERR_UNLOCK
);
forward_file!(
    check_reserved_lock,
    xCheckReservedLock(out: *mut c_int) -> c_int,
    ffi::SQLITE_IOERR_CHECKRESERVEDLOCK
);
forward_file!(
    file_control,
    xFileControl(op: c_int, argument: *mut c_void) -> c_int,
    ffi::SQLITE_NOTFOUND
);
forward_file!(sector_size, xSectorSize() -> c_int, 0);
forward_file!(device_characteristics, xDeviceCharacteristics() -> c_int, 0);
forward_file!(
    shm_map,
    xShmMap(region: c_int, size: c_int, extend: c_int, out: *mut *mut c_void) -> c_int,
    ffi::SQLITE_IOERR_SHMMAP
);
forward_file!(
    forward_shm_lock,
    xShmLock(offset: c_int, count: c_int, flags: c_int) -> c_int,
    ffi::SQLITE_IOERR_SHMLOCK
);
forward_file!(shm_barrier, xShmBarrier());
forward_file!(
    shm_unmap,
    xShmUnmap(delete: c_int) -> c_int,
    ffi::SQLITE_IOERR_SHMMAP
);
forward_file!(
    fetch,
    xFetch(offset: i64, amount: c_int, out: *mut *mut c_void) -> c_int,
    ffi::SQLITE_IOERR_MMAP
);
forward_file!(
    unfetch,
    xUnfetch(offset: i64, page: *mut c_void) -> c_int,
    ffi::SQLITE_IOERR_MMAP
);

/// Refuses every lock request whose range starts at the writer lock, so
/// SQLite treats it as a transient conflict and retries the read.
unsafe extern "C" fn shm_lock(
    file: *mut ffi::sqlite3_file,
    offset: c_int,
    count: c_int,
    flags: c_int,
) -> c_int {
    if flags & ffi::SQLITE_SHM_LOCK != 0 && offset == WAL_WRITE_LOCK {
        return ffi::SQLITE_BUSY;
    }
    // SAFETY: SQLite's own arguments are forwarded unchanged.
    unsafe { forward_shm_lock(file, offset, count, flags) }
}

static METHODS: [ffi::sqlite3_io_methods; 3] = [methods(1), methods(2), methods(3)];

/// The methods table SQLite reads up to `version`, mirroring the default
/// VFS's version so that SQLite sees the same capabilities.
const fn methods(version: c_int) -> ffi::sqlite3_io_methods {
    ffi::sqlite3_io_methods {
        iVersion: version,
        xClose: Some(close),
        xRead: Some(read),
        xWrite: Some(write),
        xTruncate: Some(truncate),
        xSync: Some(sync),
        xFileSize: Some(file_size),
        xLock: Some(lock),
        xUnlock: Some(unlock),
        xCheckReservedLock: Some(check_reserved_lock),
        xFileControl: Some(file_control),
        xSectorSize: Some(sector_size),
        xDeviceCharacteristics: Some(device_characteristics),
        xShmMap: Some(shm_map),
        xShmLock: Some(shm_lock),
        xShmBarrier: Some(shm_barrier),
        xShmUnmap: Some(shm_unmap),
        xFetch: Some(fetch),
        xUnfetch: Some(unfetch),
    }
}
