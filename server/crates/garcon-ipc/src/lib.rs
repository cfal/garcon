//! Verified, account-private byte streams for local HTTP/1.1.
//!
//! Unix requires trusted storage parents: the config root and, for the worker,
//! its `executor` directory. The endpoint checks `.ipc` and `cli.sock` without
//! following symlinks, not each ancestor in the storage path.

use std::{fmt, io, path::Path, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

pub use garcon_contract::cli_runtime_paths::RuntimeKind;
pub use platform::{ClientStream, ServerStream};
pub use uuid::Uuid as Generation;

const PREFACE_MAGIC: &[u8; 8] = b"GARIPC\0\x01";
const PREFACE_BYTES: usize = PREFACE_MAGIC.len() + 16;
const OPEN_LIMIT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(&'static str),
    #[error(
        "CLI socket path is {actual} bytes; the limit is {limit}. Use a shorter config root (--config-dir)."
    )]
    PathTooLong { actual: usize, limit: usize },
    #[error("the CLI endpoint is absent: {0}")]
    Absent(#[source] io::Error),
    #[error("the CLI socket is stale; restart the selected runtime: {0}")]
    Stale(#[source] io::Error),
    #[error("access to the CLI endpoint was denied: {0}")]
    PermissionDenied(#[source] io::Error),
    #[error("the CLI endpoint is busy: {0}")]
    Busy(#[source] io::Error),
    #[error("the CLI endpoint peer is not the expected OS account")]
    PeerMismatch,
    #[error("the CLI endpoint restarted; establish a new context")]
    GenerationMismatch,
    #[error("CLI endpoint I/O failed: {0}")]
    Other(#[source] io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Absent(error),
            io::ErrorKind::PermissionDenied => Self::PermissionDenied(error),
            io::ErrorKind::WouldBlock | io::ErrorKind::AddrInUse | io::ErrorKind::TimedOut => {
                Self::Busy(error)
            }
            _ => Self::Other(error),
        }
    }
}

pub struct Endpoint {
    address: platform::Address,
    role: RuntimeKind,
}

impl Endpoint {
    pub async fn resolve(config_root: &Path, role: RuntimeKind) -> Result<Self, Error> {
        if !config_root.is_absolute() {
            return Err(Error::Invalid("CLI config root must be an absolute path"));
        }
        if config_root.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(Error::Invalid("CLI config root contains a NUL byte"));
        }
        Ok(Self {
            address: platform::address(config_root, role).await?,
            role,
        })
    }

    pub fn role(&self) -> RuntimeKind {
        self.role
    }

    /// A diagnostic locator that does not reveal the user's path or SID.
    pub fn locator(&self) -> &'static str {
        platform::locator(self.role)
    }

    /// Reports namespace occupancy, not liveness or authorization.
    pub async fn is_present(&self) -> Result<bool, Error> {
        platform::is_present(&self.address).await
    }

    /// The caller holds the selected role's storage lease through listener cleanup.
    pub async fn listen(&self) -> Result<Listener, Error> {
        Ok(Listener {
            inner: platform::listen(&self.address).await?,
            generation: Generation::new_v4(),
        })
    }

    /// Verifies the peer and the pinned generation on this stream before returning it.
    pub async fn connect(&self, expected: Option<Generation>) -> Result<Connected, Error> {
        let mut stream = timeout(OPEN_LIMIT, platform::connect(&self.address))
            .await
            .map_err(open_timeout)??;
        let mut preface = [0; PREFACE_BYTES];
        timeout(OPEN_LIMIT, stream.read_exact(&mut preface))
            .await
            .map_err(open_timeout)??;
        let (magic, generation) = preface.split_at(PREFACE_MAGIC.len());
        if magic != PREFACE_MAGIC {
            return Err(Error::Invalid("invalid CLI endpoint preface"));
        }
        let generation = Generation::from_slice(generation)
            .map_err(|_| Error::Invalid("invalid CLI endpoint generation"))?;
        if expected.is_some_and(|expected| generation != expected) {
            return Err(Error::GenerationMismatch);
        }
        Ok(Connected { stream, generation })
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.write_str(self.locator())
    }
}

pub struct Connected {
    pub stream: ClientStream,
    pub generation: Generation,
}

pub struct Listener {
    inner: platform::Listener,
    generation: Generation,
}

impl Listener {
    pub fn generation(&self) -> Generation {
        self.generation
    }

    /// Writes the local generation only after the OS has authenticated the peer.
    pub async fn accept(&mut self) -> Result<ServerStream, Error> {
        let mut stream = self.inner.accept().await?;
        let mut preface = [0; PREFACE_BYTES];
        preface[..PREFACE_MAGIC.len()].copy_from_slice(PREFACE_MAGIC);
        preface[PREFACE_MAGIC.len()..].copy_from_slice(self.generation.as_bytes());
        timeout(OPEN_LIMIT, stream.write_all(&preface))
            .await
            .map_err(open_timeout)??;
        Ok(stream)
    }

    /// Call after dropping accepted streams. Returns when the local name is released.
    pub async fn close(self) -> Result<(), Error> {
        self.inner.close().await
    }
}

fn open_timeout(_: tokio::time::error::Elapsed) -> Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "CLI endpoint open did not complete",
    )
    .into()
}

#[cfg(test)]
mod tests;
