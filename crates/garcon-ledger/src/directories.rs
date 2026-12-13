use std::{error::Error, fs, io, path::Path};

use garcon_base::{
    errors::{ErrorInput, has_node_error_code},
    private_file::{self, OwnerOnly},
};
use garcon_js::path::native;

use crate::file_stat::{
    RegularFileProbe, not_a_regular_file, probe_regular_file, require_regular_file,
    stat_size_if_exists,
};

pub const LEGACY_LEDGER_FILENAME: &str = "ledger.sqlite";
pub const V4_LEDGER_FILENAME: &str = "ledger-v4.sqlite";
pub(crate) const WAL_SUFFIX: &str = "-wal";
pub(crate) const SHM_SUFFIX: &str = "-shm";
pub(crate) const JOURNAL_SUFFIX: &str = "-journal";
pub(crate) const SQLITE_SIDECAR_SUFFIXES: [&str; 3] = [WAL_SUFFIX, SHM_SUFFIX, JOURNAL_SUFFIX];

pub(crate) fn is_chat_directory_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerFormat {
    Legacy,
    V4,
}

impl LedgerFormat {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Legacy => LEGACY_LEDGER_FILENAME,
            Self::V4 => V4_LEDGER_FILENAME,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerFile {
    pub format: LedgerFormat,
    pub path: String,
    pub existed: bool,
}

pub fn ledger_file_path(chat_directory: &str, format: LedgerFormat) -> String {
    native::join(&[chat_directory, format.file_name()])
}

pub fn resolve_ledger_file(chat_directory: &str) -> io::Result<LedgerFile> {
    let v4 = ledger_file_path(chat_directory, LedgerFormat::V4);
    let destination = probe_regular_file(Path::new(&v4))?;
    if matches!(destination, RegularFileProbe::Regular(1..)) {
        return Ok(LedgerFile {
            format: LedgerFormat::V4,
            path: v4,
            existed: true,
        });
    }
    let legacy = ledger_file_path(chat_directory, LedgerFormat::Legacy);
    if stat_size_if_exists(&legacy)?.unwrap_or(0) > 0 {
        return Ok(LedgerFile {
            format: LedgerFormat::Legacy,
            path: legacy,
            existed: true,
        });
    }
    if matches!(destination, RegularFileProbe::NotRegular) {
        return Err(not_a_regular_file());
    }
    Ok(LedgerFile {
        format: LedgerFormat::V4,
        path: v4,
        existed: false,
    })
}

pub fn ensure_ledger_root_directory(root_directory: &str) -> io::Result<String> {
    private_file::directory_builder()
        .recursive(true)
        .create(root_directory)?;
    realpath(root_directory)
}

pub(crate) fn ensure_ledger_chat_directory(
    root_directory: &str,
    chat_id: &str,
) -> Result<String, Box<dyn Error>> {
    if ensure_ledger_root_directory(root_directory)? != root_directory {
        return Err(
            io::Error::other(format!("Transcript ledger root changed: {root_directory}")).into(),
        );
    }
    let directory = native::join(&[root_directory, chat_id]);
    if let Err(error) = private_file::directory_builder().create(&directory)
        && !has_node_error_code(ErrorInput::Error(&error), "EEXIST")
    {
        return Err(error.into());
    }
    let canonical = validated_chat_directory(root_directory, &directory)?;
    OwnerOnly::Directory.restrict(&canonical)?;
    Ok(canonical)
}

pub fn existing_ledger_chat_directory(
    root_directory: &str,
    chat_id: &str,
) -> Result<Option<String>, Box<dyn Error>> {
    let directory = native::join(&[root_directory, chat_id]);
    match fs::symlink_metadata(&directory) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    if realpath(root_directory)? != root_directory {
        return Err(
            io::Error::other(format!("Transcript ledger root changed: {root_directory}")).into(),
        );
    }
    validated_chat_directory(root_directory, &directory).map(Some)
}

fn validated_chat_directory(
    root_directory: &str,
    directory: &str,
) -> Result<String, Box<dyn Error>> {
    let stats = fs::symlink_metadata(directory)?;
    if !stats.is_dir() || stats.is_symlink() {
        return Err(io::Error::other(format!(
            "Transcript ledger path is not a directory: {directory}"
        ))
        .into());
    }
    let canonical = realpath(directory)?;
    if native::dirname(&canonical) != root_directory {
        return Err(io::Error::other(format!(
            "Transcript ledger path escapes its root: {directory}"
        ))
        .into());
    }
    Ok(canonical)
}

pub(crate) fn prepare_v4_file(path: &Path, create: bool) -> io::Result<()> {
    restrict_v4_file(path, create)?;
    repair_sqlite_sidecars(path, &[WAL_SUFFIX, SHM_SUFFIX])
}

pub(crate) fn repair_sqlite_sidecars(path: &Path, suffixes: &[&str]) -> io::Result<()> {
    #[cfg(windows)]
    for suffix in suffixes {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        private_file::repair_read_only(sidecar)?;
    }
    #[cfg(not(windows))]
    let _ = (path, suffixes);
    Ok(())
}

fn restrict_v4_file(path: &Path, create: bool) -> io::Result<()> {
    if create {
        match private_file::file_options()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(file) => {
                require_regular_file(&file.metadata()?)?;
                return private_file::restrict_open_file(&file);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    restrict_existing_v4_file(path)
}

#[cfg(unix)]
fn restrict_existing_v4_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match options.open(path) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            options.read(false).write(true).open(path)?
        }
        result => result?,
    };
    require_regular_file(&file.metadata()?)?;
    private_file::restrict_open_file(&file)
}

#[cfg(not(unix))]
fn restrict_existing_v4_file(path: &Path) -> io::Result<()> {
    require_regular_file(&fs::symlink_metadata(path)?)?;
    OwnerOnly::File.restrict(path)
}

fn realpath(path: &str) -> io::Result<String> {
    Ok(without_verbatim_prefix(&fs::canonicalize(path)?))
}

pub(crate) fn without_verbatim_prefix(canonical: &std::path::Path) -> String {
    let canonical = canonical.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = canonical.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(disk) = canonical
            .strip_prefix(r"\\?\")
            .filter(|tail| tail.as_bytes().get(1) == Some(&b':'))
        {
            return disk.into();
        }
    }
    canonical.into_owned()
}
