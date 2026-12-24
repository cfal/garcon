use std::fs::File;
use std::io;
use std::path::Path;
use std::time::Duration;

use crate::error::StoreResult;
use garcon_base::{file_stat::stat_std_handle, private_file};
use rusqlite::{Connection, OpenFlags};

#[derive(Clone, Copy)]
enum Mode {
    Create,
    Required,
    Optional,
}

fn secure_file(path: &Path, mode: Mode) -> StoreResult<Option<File>> {
    let mut options = private_file::file_options();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    private_file::repair_read_only(path)?;
    let file = match options.create_new(matches!(mode, Mode::Create)).open(path) {
        Ok(file) => file,
        Err(error) => {
            return match (mode, error.kind()) {
                (Mode::Create, io::ErrorKind::AlreadyExists) => secure_file(path, Mode::Required),
                (Mode::Optional, io::ErrorKind::NotFound) => Ok(None),
                _ => Err(error.into()),
            };
        }
    };
    if !private_file::is_regular_file(&file.metadata()?) {
        return Err("SQLite database path is not a regular file.".into());
    }
    private_file::restrict_open_file(&file)?;
    Ok(Some(file))
}

pub fn secure_private_sqlite_sidecars(path: &Path) -> StoreResult<()> {
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        secure_file(Path::new(&sidecar), Mode::Optional)?;
    }
    Ok(())
}

pub fn open_private_sqlite_database(
    path: &Path,
    after_open: impl FnOnce() -> StoreResult<()>,
) -> StoreResult<Connection> {
    open_secured(path, Mode::Create, || {
        let database = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        database.busy_timeout(Duration::ZERO)?;
        after_open()?;
        Ok(database)
    })
}

pub(crate) fn with_existing_private_sqlite_file(
    path: &Path,
    open: impl FnOnce() -> StoreResult<()>,
) -> StoreResult<()> {
    open_secured(path, Mode::Required, open)
}

fn open_secured<T>(
    path: &Path,
    mode: Mode,
    open: impl FnOnce() -> StoreResult<T>,
) -> StoreResult<T> {
    let secured_file = secure_file(path, mode)?.ok_or("SQLite database could not be secured.")?;
    let original = stat_std_handle(&secured_file)?.identity;
    secure_private_sqlite_sidecars(path)?;
    let database = open()?;
    let opened =
        secure_file(path, Mode::Required)?.ok_or("SQLite database disappeared while opening.")?;
    let current = stat_std_handle(&opened)?.identity;
    if (current.dev, current.ino) != (original.dev, original.ino) {
        return Err("SQLite database was replaced while opening.".into());
    }
    Ok(database)
}

pub fn configure_durable_sqlite(database: &Connection) -> StoreResult<()> {
    database.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
    let journal =
        database.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0))?;
    let foreign_keys = database.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))?;
    let synchronous = database.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0))?;
    if journal != "wal" || foreign_keys != 1 || synchronous != 2 {
        return Err("Unsupported SQLite durability configuration.".into());
    }
    Ok(())
}
pub(crate) mod worker;

#[cfg(all(test, windows))]
mod read_only_windows;
