use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Instant, SystemTime},
};

use garcon_base::log::Logger;
use sha2::{Digest, Sha256};

use crate::directories::{LEGACY_LEDGER_FILENAME, V4_LEDGER_FILENAME};

use super::{control::BuildControl, failure::MigrationFailure};

pub(crate) const TEMPORARY_PREFIX: &str = "ledger-v4.sqlite.tmp.";
const WAL_SUFFIX: &str = "-wal";
const SHM_SUFFIX: &str = "-shm";
const JOURNAL_SUFFIX: &str = "-journal";
const HEADER_BYTES: usize = 100;
const HASH_CHUNK_BYTES: usize = 1024 * 1024;

pub(super) static UNSUPPORTED_DIRECTORY_SYNC_REPORTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    volume: u32,
    #[cfg(windows)]
    index: u64,
}

impl FileIdentity {
    #[cfg(unix)]
    fn of(_path: &Path, metadata: &fs::Metadata) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    #[cfg(windows)]
    fn of(path: &Path, _metadata: &fs::Metadata) -> io::Result<Self> {
        use std::{
            mem::MaybeUninit,
            os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        };
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
        };

        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
        // SAFETY: `file` keeps its handle open for the duration of the call, and
        // `information` is writable storage for exactly one record.
        let succeeded = unsafe {
            GetFileInformationByHandle(file.as_raw_handle() as _, information.as_mut_ptr())
        };
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `GetFileInformationByHandle` returned success, so it filled `information`.
        let information = unsafe { information.assume_init() };
        Ok(Self {
            volume: information.dwVolumeSerialNumber,
            index: (u64::from(information.nFileIndexHigh) << 32)
                | u64::from(information.nFileIndexLow),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFingerprint {
    pub identity: FileIdentity,
    pub size: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    changed: (i64, i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceGeneration {
    pub directory: FileIdentity,
    pub legacy: FileFingerprint,
    header: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ChatFiles {
    pub directory: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Publication {
    Published,
    DestinationExists,
}

impl ChatFiles {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    pub fn legacy(&self) -> PathBuf {
        self.directory.join(LEGACY_LEDGER_FILENAME)
    }

    pub fn v4(&self) -> PathBuf {
        self.directory.join(V4_LEDGER_FILENAME)
    }

    pub fn new_temporary(&self) -> PathBuf {
        self.directory
            .join(format!("{TEMPORARY_PREFIX}{}", uuid::Uuid::new_v4()))
    }

    pub fn generated_temporary_files(&self) -> io::Result<Vec<PathBuf>> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(is_generated_temporary_name)
                && entry.file_type()?.is_file()
            {
                found.push(entry.path());
            }
        }
        Ok(found)
    }

    pub fn sweep_temporary_files(&self) -> io::Result<usize> {
        let mut removed = 0;
        for path in self.generated_temporary_files()? {
            if remove_if_exists(&path)? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub fn directory_identity(&self) -> io::Result<Option<FileIdentity>> {
        match fs::symlink_metadata(&self.directory) {
            Ok(metadata) if metadata.is_dir() => {
                FileIdentity::of(&self.directory, &metadata).map(Some)
            }
            Ok(_) => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn source_generation(&self) -> io::Result<Option<SourceGeneration>> {
        let Some(directory) = self.directory_identity()? else {
            return Ok(None);
        };
        let legacy = self.legacy();
        let Some(fingerprint) = fingerprint(&legacy)? else {
            return Ok(None);
        };
        let header = match read_header(&legacy) {
            Ok(header) => header,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some(SourceGeneration {
            directory,
            legacy: fingerprint,
            header,
        }))
    }

    pub fn source_stable(&self, expected: &SourceGeneration) -> io::Result<bool> {
        let legacy = self.legacy();
        Ok(non_empty_size(&wal(&legacy))? == 0
            && non_empty_size(&sidecar(&legacy, JOURNAL_SUFFIX))? == 0
            && self.source_generation()?.as_ref() == Some(expected))
    }

    pub(super) fn remove_legacy(&self) -> io::Result<()> {
        let legacy = self.legacy();
        for file in sqlite_sidecars(&legacy).into_iter().chain([legacy]) {
            private_file::repair_read_only(&file)?;
            remove_if_exists(&file)?;
        }
        Ok(())
    }
}

fn is_generated_temporary_name(name: &str) -> bool {
    let Some(generated) = name.strip_prefix(TEMPORARY_PREFIX) else {
        return false;
    };
    let identifier = [WAL_SUFFIX, SHM_SUFFIX, JOURNAL_SUFFIX]
        .iter()
        .find_map(|suffix| generated.strip_suffix(suffix))
        .unwrap_or(generated);
    uuid::Uuid::try_parse(identifier)
        .is_ok_and(|parsed| parsed.hyphenated().to_string() == identifier)
}

pub fn sidecar(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub fn wal(database: &Path) -> PathBuf {
    sidecar(database, WAL_SUFFIX)
}

pub fn sqlite_sidecars(database: &Path) -> [PathBuf; 3] {
    [
        sidecar(database, WAL_SUFFIX),
        sidecar(database, SHM_SUFFIX),
        sidecar(database, JOURNAL_SUFFIX),
    ]
}

pub fn fingerprint(path: &Path) -> io::Result<Option<FileFingerprint>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(FileFingerprint {
            identity: FileIdentity::of(path, &metadata)?,
            size: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            changed: {
                use std::os::unix::fs::MetadataExt;
                (metadata.ctime(), metadata.ctime_nsec())
            },
        })),
        Ok(_) => Err(io::Error::other(format!(
            "Ledger path is not a regular file: {}",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn is_published(path: &Path, published: FileIdentity) -> io::Result<bool> {
    Ok(fingerprint(path)?.is_some_and(|found| found.identity == published && found.size > 0))
}

fn read_header(path: &Path) -> io::Result<Vec<u8>> {
    let mut header = Vec::with_capacity(HEADER_BYTES);
    fs::File::open(path)?
        .take(HEADER_BYTES as u64)
        .read_to_end(&mut header)?;
    Ok(header)
}

pub fn non_empty_size(path: &Path) -> io::Result<u64> {
    Ok(fingerprint(path)?.map_or(0, |found| found.size))
}

pub(super) fn sha256_file_unpaced(
    path: &Path,
    control: &BuildControl,
) -> Result<String, MigrationFailure> {
    control.check()?;
    let file = fs::File::open(path)?;
    hash_unpaced(file, control)
}

fn hash_unpaced(reader: impl Read, control: &BuildControl) -> Result<String, MigrationFailure> {
    hash_chunks(reader, || control.check())
}

pub(crate) fn sha256_file_paced(
    path: &Path,
    control: &BuildControl,
) -> Result<String, MigrationFailure> {
    let file = fs::File::open(path)?;
    let mut started = Instant::now();
    hash_chunks(file, || {
        control.check()?;
        control.pace(started.elapsed());
        started = Instant::now();
        Ok(())
    })
}

fn hash_chunks(
    mut reader: impl Read,
    mut after_chunk: impl FnMut() -> Result<(), MigrationFailure>,
) -> Result<String, MigrationFailure> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; HASH_CHUNK_BYTES];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        after_chunk()?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn create_exclusive(path: &Path) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop)
}

pub fn sync_file(path: &Path) -> io::Result<()> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?
        .sync_all()
}

pub fn remove_if_exists(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn remove_database(path: &Path) -> io::Result<()> {
    for sidecar in sqlite_sidecars(path) {
        remove_if_exists(&sidecar)?;
    }
    remove_if_exists(path).map(drop)
}

pub fn publish(temporary: &Path, destination: &Path) -> io::Result<Publication> {
    match fs::hard_link(temporary, destination) {
        Ok(()) => Ok(Publication::Published),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Ok(Publication::DestinationExists)
        }
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
pub fn fsync_directory(directory: &Path) -> io::Result<()> {
    fs::File::open(directory)?.sync_all()
}

#[cfg(windows)]
pub fn fsync_directory(directory: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    let directory = fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(directory)?;
    directory.sync_all().map_err(directory_flush_error)
}

#[cfg(windows)]
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
struct DirectoryFlushAccessDenied(io::Error);

#[cfg(windows)]
fn directory_flush_error(error: io::Error) -> io::Error {
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;

    if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
        io::Error::new(error.kind(), DirectoryFlushAccessDenied(error))
    } else {
        error
    }
}

pub(crate) fn directory_barrier(sync: &super::DirectorySync, directory: &Path) -> io::Result<()> {
    match sync(directory) {
        Err(error) if is_unsupported_directory_sync(&error) => {
            if !UNSUPPORTED_DIRECTORY_SYNC_REPORTED.swap(true, Ordering::AcqRel) {
                super::LOGGER.info(&format!(
                    "Directory sync is unsupported on this filesystem ({error}); ledger migration treats a completed link or unlink as durable"
                ));
            }
            Ok(())
        }
        result => result,
    }
}

#[cfg(unix)]
fn is_unsupported_directory_sync(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        code == libc::EINVAL || code == libc::ENOTSUP || code == libc::EOPNOTSUPP
    })
}

#[cfg(windows)]
fn is_unsupported_directory_sync(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED,
    };

    let raw_code = |error: &io::Error| error.raw_os_error().map(|code| code as u32);
    matches!(
        raw_code(error),
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED)
    ) || error
        .get_ref()
        .and_then(|source| source.downcast_ref::<DirectoryFlushAccessDenied>())
        .is_some_and(|flushed| raw_code(&flushed.0) == Some(ERROR_ACCESS_DENIED))
}

#[cfg(unix)]
pub fn available_bytes(path: &Path) -> io::Result<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};

    let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    let mut stats = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated string that outlives the call, and `stats` is
    // writable storage for exactly one `statvfs` record.
    let status = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `statvfs` returned success, so it initialized every field of `stats`.
    let stats = unsafe { stats.assume_init() };
    Ok(widen(stats.f_bavail).saturating_mul(widen(stats.f_frsize)))
}

#[cfg(unix)]
fn widen<T: Into<u64>>(value: T) -> u64 {
    value.into()
}

#[cfg(windows)]
pub fn available_bytes(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0_u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; the first output pointer
    // refers to a live `u64` and the optional outputs are null.
    let succeeded = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

#[cfg(test)]
mod hash_tests {
    use super::*;
    use crate::migration::failure::FailureKind;

    struct CancelOnRead<'a>(&'a BuildControl, bool);

    impl Read for CancelOnRead<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            assert!(!self.1, "read another chunk after cancellation");
            self.1 = true;
            self.0.cancel();
            Ok(buffer.len())
        }
    }

    #[test]
    fn cutover_hash_stops_between_chunks() {
        let control = BuildControl::new(1);
        control.set_paused(true);
        let result = hash_unpaced(CancelOnRead(&control, false), &control);
        assert_eq!(result.unwrap_err().kind, FailureKind::Cancelled);
    }

    #[cfg(windows)]
    #[test]
    fn windows_directory_barrier_only_accepts_approved_native_errors() {
        use windows_sys::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION,
            ERROR_NOT_SUPPORTED,
        };

        let path = Path::new(".");
        for code in [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED] {
            directory_barrier(
                &move |_| Err(io::Error::from_raw_os_error(code as i32)),
                path,
            )
            .unwrap();
        }
        for code in [ERROR_ACCESS_DENIED, ERROR_CALL_NOT_IMPLEMENTED] {
            let error = directory_barrier(
                &move |_| Err(io::Error::from_raw_os_error(code as i32)),
                path,
            )
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code as i32));
        }
        directory_barrier(
            &|_| {
                Err(directory_flush_error(io::Error::from_raw_os_error(
                    ERROR_ACCESS_DENIED as i32,
                )))
            },
            path,
        )
        .unwrap();
    }
}
