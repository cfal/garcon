use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::directories::{LEGACY_LEDGER_FILENAME, V4_LEDGER_FILENAME};

pub(crate) const TEMPORARY_PREFIX: &str = "ledger-v4.sqlite.tmp.";
const WAL_SUFFIX: &str = "-wal";
const SHM_SUFFIX: &str = "-shm";
const JOURNAL_SUFFIX: &str = "-journal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    created: u64,
}

impl FileIdentity {
    fn of(metadata: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            Self {
                created: metadata.creation_time(),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFingerprint {
    pub identity: FileIdentity,
    pub size: u64,
    modified: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceFingerprint {
    pub directory: FileIdentity,
    pub legacy: FileFingerprint,
}

#[derive(Debug, Clone)]
pub struct ChatFiles {
    pub directory: PathBuf,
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

    pub fn temporary_files(&self) -> io::Result<Vec<PathBuf>> {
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
                .is_some_and(|name| name.starts_with(TEMPORARY_PREFIX))
                && entry.file_type()?.is_file()
            {
                found.push(entry.path());
            }
        }
        Ok(found)
    }

    pub fn sweep_temporary_files(&self) -> io::Result<usize> {
        let mut removed = 0;
        for path in self.temporary_files()? {
            if remove_if_exists(&path)? {
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub fn directory_identity(&self) -> io::Result<Option<FileIdentity>> {
        match fs::symlink_metadata(&self.directory) {
            Ok(metadata) if metadata.is_dir() => Ok(Some(FileIdentity::of(&metadata))),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn source_fingerprint(&self) -> io::Result<Option<SourceFingerprint>> {
        let Some(directory) = self.directory_identity()? else {
            return Ok(None);
        };
        Ok(fingerprint(&self.legacy())?.map(|legacy| SourceFingerprint { directory, legacy }))
    }

    pub fn source_unchanged(&self, expected: &SourceFingerprint) -> io::Result<bool> {
        let legacy = self.legacy();
        Ok(self.source_fingerprint()?.as_ref() == Some(expected)
            && non_empty_size(&sidecar(&legacy, WAL_SUFFIX))? == 0
            && non_empty_size(&sidecar(&legacy, JOURNAL_SUFFIX))? == 0)
    }
}

pub fn sidecar(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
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
            identity: FileIdentity::of(&metadata),
            size: metadata.len(),
            modified: metadata.modified().ok(),
        })),
        Ok(_) => Err(io::Error::other(format!(
            "Ledger path is not a regular file: {}",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn non_empty_size(path: &Path) -> io::Result<u64> {
    Ok(fingerprint(path)?.map_or(0, |found| found.size))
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
    fs::OpenOptions::new().read(true).open(path)?.sync_all()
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
