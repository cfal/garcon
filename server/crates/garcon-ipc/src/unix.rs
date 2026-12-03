use std::{
    fs::{self, DirBuilder, Permissions},
    io,
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt, fs::PermissionsExt},
    path::{Path, PathBuf},
};

use rustix::{
    fd::OwnedFd,
    fs::{
        AtFlags, FileType, FlockOperation, Mode, OFlags, Stat, flock, fstat, open, statat, unlinkat,
    },
    io::Errno,
    process::geteuid,
};
use tokio::{net::UnixListener, time::timeout};

use crate::{Error, OPEN_LIMIT, RuntimeKind, open_timeout};

pub type ClientStream = tokio::net::UnixStream;
pub type ServerStream = tokio::net::UnixStream;

const SOCKET: &str = "cli.sock";
const PATH_LIMIT: usize = 103;

pub(super) struct Address {
    directory: PathBuf,
    path: PathBuf,
}

pub(super) fn locator(role: RuntimeKind) -> &'static str {
    match role {
        RuntimeKind::Controller => "<config-root>/.ipc/cli.sock",
        RuntimeKind::Executor => "<config-root>/executor/.ipc/cli.sock",
    }
}

pub(super) async fn address(root: &Path, role: RuntimeKind) -> Result<Address, Error> {
    // The supplied storage root is trusted; resolve aliases without following a
    // symlink at the protected IPC directory or leaf.
    let root = match tokio::fs::canonicalize(root).await {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => root.to_path_buf(),
        Err(error) => return Err(error.into()),
    };
    address_at(&root, role)
}

fn address_at(root: &Path, role: RuntimeKind) -> Result<Address, Error> {
    let directory = match role {
        RuntimeKind::Controller => root.join(".ipc"),
        RuntimeKind::Executor => root.join("executor").join(".ipc"),
    };
    let path = directory.join(SOCKET);
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() > PATH_LIMIT {
        return Err(Error::PathTooLong {
            actual: bytes.len(),
            limit: PATH_LIMIT,
        });
    }
    Ok(Address { directory, path })
}

fn os(error: Errno) -> Error {
    io::Error::from(error).into()
}

fn denied(message: &'static str) -> Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message).into()
}

fn private_directory(path: &Path) -> Result<OwnedFd, Error> {
    let dir = open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| match err {
        Errno::LOOP | Errno::NOTDIR => {
            Error::Invalid("CLI IPC directory must be a real directory, not a symlink")
        }
        err => os(err),
    })?;
    let info = fstat(&dir).map_err(os)?;
    if info.st_uid != geteuid().as_raw() || info.st_mode & 0o7777 != 0o700 {
        return Err(denied(
            "CLI IPC directory must be owned by the current user and have mode 0700",
        ));
    }
    Ok(dir)
}

fn socket_at(dir: &OwnedFd) -> Result<Option<Stat>, Error> {
    let info = match statat(dir, SOCKET, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(info) => info,
        Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(os(err)),
    };
    if FileType::from_raw_mode(info.st_mode) != FileType::Socket {
        return Err(Error::Invalid(
            "CLI IPC entry must be a socket, not a file or symlink",
        ));
    }
    if info.st_uid != geteuid().as_raw() {
        return Err(denied("CLI socket must be owned by the current user"));
    }
    Ok(Some(info))
}

fn verify_mode(info: &Stat) -> Result<(), Error> {
    if info.st_mode & 0o7777 != 0o600 {
        return Err(denied("CLI socket must have mode 0600"));
    }
    Ok(())
}

pub(super) async fn is_present(address: &Address) -> Result<bool, Error> {
    let dir = match private_directory(&address.directory) {
        Ok(dir) => dir,
        Err(Error::Absent(_)) => return Ok(false),
        Err(error) => return Err(error),
    };
    match socket_at(&dir)? {
        None => Ok(false),
        Some(info) => {
            verify_mode(&info)?;
            Ok(true)
        }
    }
}

fn same_node(a: &Stat, b: &Stat) -> bool {
    (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino)
}

fn remove_node(dir: &OwnedFd, expected: &Stat) -> Result<(), Error> {
    if let Some(actual) = socket_at(dir)? {
        if !same_node(expected, &actual) {
            return Err(
                io::Error::new(io::ErrorKind::AddrInUse, "the CLI socket was replaced").into(),
            );
        }
        match unlinkat(dir, SOCKET, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(error) => return Err(os(error)),
        }
    }
    Ok(())
}

struct BoundPath {
    directory: OwnedFd,
    node: Option<Stat>,
}

impl BoundPath {
    fn remove(&mut self) -> Result<(), Error> {
        self.node
            .take()
            .map_or(Ok(()), |node| remove_node(&self.directory, &node))
    }
}

impl Drop for BoundPath {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

pub(super) struct Listener {
    socket: UnixListener,
    path: BoundPath,
}

pub(super) async fn listen(address: &Address) -> Result<Listener, Error> {
    match DirBuilder::new().mode(0o700).create(&address.directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let directory = private_directory(&address.directory)?;
    // The private directory inode stays in place across starts. Locking its
    // fd leaves no separate lock node for a crash or a contender to replace.
    flock(&directory, FlockOperation::NonBlockingLockExclusive).map_err(os)?;
    if let Some(old) = socket_at(&directory)? {
        // Refusal alone is not ownership: both the storage lease and the
        // pathname lock must be held, and the refused node must still match.
        match timeout(OPEN_LIMIT, ClientStream::connect(&address.path))
            .await
            .map_err(open_timeout)?
        {
            Ok(_) => {
                return Err(
                    io::Error::new(io::ErrorKind::AddrInUse, "the CLI socket is live").into(),
                );
            }
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                remove_node(&directory, &old)?
            }
            Err(error) => return Err(error.into()),
        }
    }
    let socket = UnixListener::bind(&address.path)?;
    let node = socket_at(&directory)?.ok_or(Error::Invalid("new CLI socket disappeared"))?;
    let path = BoundPath {
        directory,
        node: Some(node),
    };
    fs::set_permissions(&address.path, Permissions::from_mode(0o600))?;
    Ok(Listener { socket, path })
}

impl Listener {
    pub(super) async fn accept(&mut self) -> Result<ServerStream, Error> {
        let (stream, _) = self.socket.accept().await?;
        verify_peer(&stream, geteuid().as_raw())?;
        Ok(stream)
    }

    pub(super) async fn close(self) -> Result<(), Error> {
        let Self { socket, mut path } = self;
        drop(socket);
        path.remove()
    }
}

fn verify_peer(stream: &ClientStream, expected: u32) -> Result<(), Error> {
    let actual = stream.peer_cred().map_err(Error::PermissionDenied)?;
    if actual.uid() != expected {
        return Err(Error::PeerMismatch);
    }
    Ok(())
}

pub(super) async fn connect(address: &Address) -> Result<ClientStream, Error> {
    let directory = private_directory(&address.directory)?;
    let node = socket_at(&directory)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    verify_mode(&node)?;
    let stream = match ClientStream::connect(&address.path).await {
        Ok(stream) => stream,
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            return Err(match socket_at(&directory)? {
                Some(actual) if same_node(&actual, &node) => Error::Stale(error),
                None => io::Error::from(io::ErrorKind::NotFound).into(),
                Some(_) => io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "the CLI socket changed while connecting",
                )
                .into(),
            });
        }
        Err(error) => return Err(error.into()),
    };
    verify_peer(&stream, geteuid().as_raw())?;
    Ok(stream)
}

#[cfg(test)]
mod tests;
