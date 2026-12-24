use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use garcon_contract::{chat_id::ChatId, script::SCRIPT_EXPORT_MAX_BYTES as MAX_SIZE};
use tokio::time::Instant;
use uuid::Uuid;

const HOUR: Duration = Duration::from_secs(3600);
const LIFETIME: Duration = HOUR.saturating_mul(24);

fn paths(dir: &Path, name: &str) -> io::Result<(PathBuf, PathBuf)> {
    let valid = name
        .strip_suffix(".md")
        .or_else(|| name.strip_suffix(".xml"))
        .and_then(|stem| stem.split_once('-'))
        .is_some_and(|(chat, id)| {
            ChatId::parse_str(chat).is_ok()
                && Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
        });
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid export name",
        ));
    }
    Ok((dir.join(format!(".{name}.part")), dir.join(name)))
}

fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Err(error) = builder.create(dir)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("invalid export directory"));
    }
    #[cfg(unix)]
    fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

fn write_piece(
    dir: &Path,
    name: &str,
    offset: u64,
    data: &[u8],
    last: bool,
) -> io::Result<Option<(PathBuf, SystemTime)>> {
    let (part, final_path) = paths(dir, name)?;
    if data.len() > 4 * 1024 * 1024
        || offset > MAX_SIZE.saturating_sub(data.len() as u64)
        || (!last && data.is_empty())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid export piece size",
        ));
    }
    private_dir(dir)?;
    if final_path.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let mut options = OpenOptions::new();
    options.append(true).create_new(offset == 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if offset != 0 && !part.symlink_metadata()?.is_file() {
        return Err(io::Error::other("invalid export part"));
    }
    let mut file = options.open(&part)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != offset {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected export offset",
        ));
    }
    file.write_all(data)?;
    if !last {
        return Ok(None);
    }
    let expires = file.metadata()?.modified()? + LIFETIME;
    drop(file);
    fs::rename(part, &final_path)?;
    Ok(Some((final_path, expires)))
}

fn remove(dir: &Path, name: &str) -> io::Result<()> {
    let (part, final_path) = paths(dir, name)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("invalid export directory"));
    }
    for path in [part, final_path] {
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("Cannot remove {}: {error}", path.display());
            return Err(error);
        }
    }
    Ok(())
}

fn sweep(dir: &Path, startup: bool, now: SystemTime) -> io::Result<Option<Duration>> {
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("invalid export directory"));
    }
    let mut next = None;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let (name, lifetime) = match name.strip_prefix('.').and_then(|n| n.strip_suffix(".part")) {
            Some(name) => (name, HOUR),
            None => (name, LIFETIME),
        };
        if paths(dir, name).is_err() || !path.symlink_metadata()?.is_file() {
            continue;
        }
        let delay = if startup {
            Duration::ZERO
        } else {
            (path.symlink_metadata()?.modified()? + lifetime)
                .duration_since(now)
                .unwrap_or_default()
        };
        let delay = if delay.is_zero() {
            match fs::remove_file(&path) {
                Ok(()) => continue,
                Err(error) => {
                    eprintln!("Cannot remove {}: {error}", path.display());
                    HOUR
                }
            }
        } else {
            delay
        };
        next = Some(next.map_or(delay, |prior: Duration| prior.min(delay)));
    }
    Ok(next)
}

async fn clean(dir: &Path, startup: bool) -> Option<Instant> {
    let folder = dir.to_owned();
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || sweep(&folder, startup, SystemTime::now()))
        .await
        .map_err(io::Error::other)
        .and_then(|result| result);
    match result {
        Ok(delay) => delay.map(|delay| started + delay),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            eprintln!("Cannot clean {}: {error}", dir.display());
            Some(started + HOUR)
        }
    }
}

type Published = Option<(PathBuf, SystemTime)>;

pub(crate) enum Operation {
    Write {
        name: String,
        offset: u64,
        data: bytes::Bytes,
        last: bool,
    },
    Remove {
        name: String,
    },
}

struct Request {
    operation: Operation,
    reply: tokio::sync::oneshot::Sender<io::Result<Published>>,
}

#[derive(Clone)]
pub(crate) struct ScriptExports(tokio::sync::mpsc::Sender<Request>);

impl ScriptExports {
    pub(crate) fn start(root: &Path) -> Self {
        let dir = root.join("script-exports");
        let (sender, mut receiver) = tokio::sync::mpsc::channel::<Request>(1);
        tokio::spawn(async move {
            let mut deadline = clean(&dir, true).await;
            loop {
                let request = match deadline {
                    Some(at) => tokio::select! {
                        biased;
                        () = tokio::time::sleep_until(at) => {
                            deadline = clean(&dir, false).await;
                            continue;
                        }
                        request = receiver.recv() => request,
                    },
                    None => receiver.recv().await,
                };
                let Some(Request { operation, reply }) = request else {
                    break;
                };
                let folder = dir.clone();
                let started = Instant::now();
                let result = tokio::task::spawn_blocking(move || match operation {
                    Operation::Write {
                        name,
                        offset,
                        data,
                        last,
                    } => write_piece(&folder, &name, offset, &data, last),
                    Operation::Remove { name } => remove(&folder, &name).map(|()| None),
                })
                .await
                .map_err(io::Error::other)
                .and_then(|result| result);
                let check = started
                    + if matches!(result, Ok(Some(_))) {
                        LIFETIME
                    } else {
                        HOUR
                    };
                deadline = Some(deadline.map_or(check, |at| at.min(check)));
                let _ = reply.send(result);
            }
        });
        Self(sender)
    }

    pub(crate) async fn run(&self, operation: Operation) -> io::Result<Published> {
        let (reply, result) = tokio::sync::oneshot::channel();
        self.0
            .send(Request { operation, reply })
            .await
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        result.await.map_err(io::Error::other)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_ignores_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for startup in [false, true] {
            for name in [
                "notes.md",
                ".notes.md.part",
                "backup.part",
                "1785337200123456-invalid.xml",
            ] {
                let path = dir.join(name);
                fs::write(&path, "mine").unwrap();
                assert_eq!(
                    sweep(dir, startup, SystemTime::now() + LIFETIME).unwrap(),
                    None
                );
                assert!(path.exists());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn reopen_refuses_symlinks_at_open() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let name = format!("1785337200123456-{}.xml", Uuid::new_v4());
        let (part, _) = paths(dir, &name).unwrap();
        let target = dir.join("other");
        fs::write(&target, "a").unwrap();
        std::os::unix::fs::symlink(&target, part).unwrap();
        let error = write_piece(dir, &name, 1, b"b", true).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ELOOP));
        assert_eq!(fs::read(target).unwrap(), b"a");
    }

    #[tokio::test]
    async fn startup_precedes_first_write() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("script-exports");
        let name = format!("1785337200123456-{}.xml", Uuid::new_v4());
        write_piece(&dir, &name, 0, b"old", true).unwrap();
        let store = ScriptExports::start(root.path());
        let (path, _) = store
            .run(Operation::Write {
                name: name.clone(),
                offset: 0,
                data: bytes::Bytes::from_static(b"new"),
                last: true,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        store.run(Operation::Remove { name }).await.unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn publish_only_complete_files_and_expire_by_mtime() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("script-exports");
        let name = format!("1785337200123456-{}.md", Uuid::new_v4());
        let (part, path) = paths(&dir, &name).unwrap();
        assert!(paths(&dir, &format!("../{name}")).is_err());
        assert!(write_piece(&dir, &name, MAX_SIZE, b"x", true).is_err());
        assert!(
            write_piece(&dir, &name, 0, b"abc", false)
                .unwrap()
                .is_none()
        );
        assert!(!path.exists());
        assert!(write_piece(&dir, &name, 2, b"x", true).is_err());
        let (published, expires) = write_piece(&dir, &name, 3, b"d", true).unwrap().unwrap();
        assert_eq!(published, path);
        assert!(!part.exists());
        assert_eq!(fs::read(&path).unwrap(), b"abcd");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(sweep(&dir, false, expires - HOUR).unwrap(), Some(HOUR));
        sweep(&dir, false, expires).unwrap();
        assert!(!path.exists());
        write_piece(&dir, &name, 0, b"a", false).unwrap();
        remove(&dir, &name).unwrap();
        assert!(!part.exists());
        write_piece(&dir, &name, 0, b"a", true).unwrap();
        sweep(&dir, true, SystemTime::now()).unwrap();
        assert!(!path.exists());
    }
}
