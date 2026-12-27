use std::{
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    time::Duration,
};

use garcon_base::private_file::windows_security::{
    LocalAllocation, OwnerOnlyViolation, process_sid, security_descriptor,
    verify_kernel_object_owner_only, wide,
};
use sha2::{Digest, Sha256};
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT, HANDLE, INVALID_HANDLE_VALUE,
    },
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_READ_DATA, FILE_WRITE_DATA, OPEN_EXISTING,
        READ_CONTROL, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, SYNCHRONIZE,
    },
    System::Pipes::{NMPWAIT_NOWAIT, WaitNamedPipeW},
};

use crate::{Error, OPEN_LIMIT, RuntimeKind};

pub type ClientStream = NamedPipeClient;
pub type ServerStream = NamedPipeServer;

#[derive(Clone)]
pub(super) struct Address {
    name: String,
    sid: String,
}

pub(super) fn locator(role: RuntimeKind) -> &'static str {
    match role {
        RuntimeKind::Controller => "local controller CLI pipe",
        RuntimeKind::Executor => "local executor CLI pipe",
    }
}

pub(super) async fn address(root: &Path, role: RuntimeKind) -> Result<Address, Error> {
    let root = tokio::fs::canonicalize(root).await?;
    if !tokio::fs::metadata(&root).await?.is_dir() {
        return Err(Error::Invalid("CLI config root must be a directory"));
    }
    let sid = process_sid()?;
    let mut hash = Sha256::new();
    hash.update(sid.as_bytes());
    hash.update([0]);
    for unit in root.as_os_str().encode_wide() {
        hash.update(unit.to_le_bytes());
    }
    let suffix = match role {
        RuntimeKind::Controller => "controller",
        RuntimeKind::Executor => "executor",
    };
    Ok(Address {
        name: format!(r"\\.\pipe\garcon-cli-{:x}-{suffix}", hash.finalize()),
        sid,
    })
}

fn denied(message: &'static str) -> Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message).into()
}

pub(super) async fn is_present(address: &Address) -> Result<bool, Error> {
    let name = wide(&address.name);
    // SAFETY: The local pipe name is a valid NUL-terminated UTF-16 string.
    if unsafe { WaitNamedPipeW(name.as_ptr(), NMPWAIT_NOWAIT) } != 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_FILE_NOT_FOUND) => Ok(false),
        Some(ERROR_SEM_TIMEOUT | ERROR_PIPE_BUSY) => Ok(true),
        _ => Err(error.into()),
    }
}

fn verify_handle(handle: HANDLE, sid: &str) -> Result<(), Error> {
    verify_kernel_object_owner_only(handle, sid).map_err(|violation| match violation {
        OwnerOnlyViolation::Unreadable(error) => Error::PermissionDenied(error),
        OwnerOnlyViolation::OwnerMismatch => Error::PeerMismatch,
        OwnerOnlyViolation::AccessNotOwnerOnly => {
            denied("CLI pipe must have a protected, owner-only ACL")
        }
    })
}

fn create_pipe(
    address: &Address,
    first: bool,
    descriptor: &LocalAllocation,
) -> io::Result<NamedPipeServer> {
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_ptr(),
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .pipe_mode(PipeMode::Byte)
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: Attributes and the initialized descriptor live for the creation call.
    unsafe {
        options.create_with_security_attributes_raw(
            &address.name,
            std::ptr::from_mut(&mut attributes).cast(),
        )
    }
}

fn create_private(address: &Address, first: bool) -> Result<NamedPipeServer, Error> {
    let descriptor = security_descriptor(&format!("O:{0}D:P(A;;FA;;;{0})", address.sid))?;
    let pipe = create_pipe(address, first, &descriptor)?;
    verify_handle(pipe.as_raw_handle(), &address.sid)?;
    Ok(pipe)
}

pub(super) struct Listener {
    address: Address,
    next: NamedPipeServer,
}

pub(super) async fn listen(address: &Address) -> Result<Listener, Error> {
    Ok(Listener {
        address: address.clone(),
        next: create_private(address, true)?,
    })
}

impl Listener {
    pub(super) async fn accept(&mut self) -> Result<ServerStream, Error> {
        self.next.connect().await?;
        match create_private(&self.address, false) {
            Ok(next) => Ok(std::mem::replace(&mut self.next, next)),
            Err(error) => {
                let _ = self.next.disconnect();
                Err(error)
            }
        }
    }

    pub(super) async fn close(self) -> Result<(), Error> {
        let Self { address, next } = self;
        drop(next);

        tokio::time::timeout(OPEN_LIMIT, async {
            while is_present(&address).await? {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(())
        })
        .await
        .map_err(|_| {
            Error::Busy(io::Error::new(
                io::ErrorKind::TimedOut,
                "CLI pipe name is still occupied after closing the listener",
            ))
        })?
    }
}

fn open_pipe(address: &Address) -> Result<OwnedHandle, Error> {
    let name = wide(&address.name);
    // SAFETY: The name is NUL-terminated and all optional pointers are null.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL | SYNCHRONIZE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) {
            Error::Busy(error)
        } else {
            error.into()
        });
    }
    // SAFETY: The returned handle is live and not yet owned elsewhere.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(super) async fn connect(address: &Address) -> Result<ClientStream, Error> {
    let handle = open_pipe(address)?;
    verify_handle(handle.as_raw_handle(), &address.sid)?;
    // SAFETY: The verified handle is opened for overlapped I/O; ownership transfers to Tokio.
    Ok(unsafe { NamedPipeClient::from_raw_handle(handle.into_raw_handle()) }?)
}

#[cfg(test)]
mod tests;
