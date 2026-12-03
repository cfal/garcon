use std::{
    ffi::{OsStr, c_void},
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

use sha2::{Digest, Sha256};
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT,
        ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
        },
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetSecurityDescriptorControl,
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED,
        SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_ALL_ACCESS, FILE_FLAG_OVERLAPPED, FILE_READ_DATA, FILE_WRITE_DATA,
        OPEN_EXISTING, READ_CONTROL, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, SYNCHRONIZE,
    },
    System::{
        Pipes::{NMPWAIT_NOWAIT, WaitNamedPipeW},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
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

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn denied(message: &'static str) -> Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message).into()
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: This is a LocalAlloc-family buffer returned by a Win32 API.
        unsafe { LocalFree(self.0) };
    }
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut string = null_mut();
    // SAFETY: The caller holds the token or descriptor that owns this SID.
    if unsafe { ConvertSidToStringSidW(sid, &mut string) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _string = LocalAllocation(string.cast());
    let mut len = 0;
    // SAFETY: The successful call returns an allocated, NUL-terminated string.
    unsafe {
        while *string.add(len) != 0 {
            len += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(string, len)).map_err(io::Error::other)
    }
}

fn process_sid() -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: The output address is valid; the process pseudo-handle is borrowed.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken transferred ownership of a valid handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    token_sid(&token)
}

fn token_sid(token: &OwnedHandle) -> io::Result<String> {
    let mut length = 0;
    // SAFETY: A null zero-sized buffer queries the required length.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut length) };
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || (length as usize) < size_of::<TOKEN_USER>()
    {
        return Err(error);
    }
    let mut buffer = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
    // SAFETY: The aligned buffer is writable and at least length bytes long.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: TokenUser initializes a TOKEN_USER and its SID within the live buffer.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    sid_string(user.User.Sid)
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

fn security_descriptor(sddl: &str) -> io::Result<LocalAllocation> {
    let sddl = wide(sddl);
    let mut descriptor = null_mut();
    // SAFETY: Input is NUL-terminated and the output address is valid.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(LocalAllocation(descriptor))
}

fn verify_handle(handle: HANDLE, sid: &str) -> Result<(), Error> {
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: The caller holds a live named pipe handle with READ_CONTROL.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(Error::PermissionDenied(io::Error::from_raw_os_error(
            status as i32,
        )));
    }
    let _descriptor = LocalAllocation(descriptor);
    if owner.is_null() {
        return Err(denied("CLI pipe owner could not be verified"));
    }
    if sid_string(owner).map_err(Error::PermissionDenied)? != sid {
        return Err(Error::PeerMismatch);
    }
    let reject_acl = || denied("CLI pipe must have a protected, owner-only ACL");
    let mut control = 0;
    let mut revision = 0;
    // SAFETY: The descriptor and optional DACL come from GetSecurityInfo above.
    if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0
        || control & SE_DACL_PROTECTED == 0
        || acl.is_null()
        // SAFETY: A non-null ACL points into the owned security descriptor.
        || unsafe { (*acl).AceCount } != 1
    {
        return Err(reject_acl());
    }
    let mut ace = null_mut();
    // SAFETY: acl has one entry; GetAce validates the index and output pointer.
    if unsafe { GetAce(acl, 0, &mut ace) } == 0 || ace.is_null() {
        return Err(reject_acl());
    }
    // SAFETY: Every ACE has a header; validate the type and length before casting.
    let header = unsafe { &*ace.cast::<ACE_HEADER>() };
    if header.AceType != 0
        || header.AceFlags != 0
        || (header.AceSize as usize) < size_of::<ACCESS_ALLOWED_ACE>()
    {
        return Err(reject_acl());
    }
    // SAFETY: The system returned a valid ACCESS_ALLOWED_ACE with an embedded SID.
    let ace = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
    // SAFETY: The embedded SID and owner SID are within the live descriptor.
    let owner_only =
        unsafe { EqualSid(owner, std::ptr::addr_of!(ace.SidStart).cast_mut().cast()) } != 0;
    if ace.Mask != FILE_ALL_ACCESS || !owner_only {
        return Err(reject_acl());
    }
    Ok(())
}

fn create_pipe(
    address: &Address,
    first: bool,
    descriptor: &LocalAllocation,
) -> io::Result<NamedPipeServer> {
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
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
        // Keep the name occupied while handing the accepted handle to HTTP.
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

        // Mio's pending overlapped operations retain handles until IOCP
        // delivers their completions. Wait for the namespace, not a delay or
        // a second CreateNamedPipe that might meet someone else's instance.
        tokio::time::timeout(OPEN_LIMIT, async {
            #[cfg(test)]
            let began = tokio::time::Instant::now();
            while is_present(&address).await? {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            #[cfg(test)]
            eprintln!("CLI pipe name released after {:?}", began.elapsed());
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
