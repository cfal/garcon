use std::{
    ffi::{OsStr, c_void},
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null_mut,
};

use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SE_OBJECT_TYPE,
        },
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorControl, GetTokenInformation, OBJECT_INHERIT_ACE,
        OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

pub struct LocalAllocation(*mut c_void);

impl LocalAllocation {
    pub fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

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

pub fn process_sid() -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: The output address is valid; the process pseudo-handle is borrowed.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken transferred ownership of a valid handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    token_sid(&token)
}

pub fn token_sid(token: &OwnedHandle) -> io::Result<String> {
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

pub fn security_descriptor(sddl: &str) -> io::Result<LocalAllocation> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerOnlyAccess {
    Exclusive,
    InheritedByChildren,
}

impl OwnerOnlyAccess {
    fn ace_flags(self) -> u8 {
        match self {
            Self::Exclusive => 0,
            Self::InheritedByChildren => (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) as u8,
        }
    }

    fn sddl_flags(self) -> &'static str {
        match self {
            Self::Exclusive => "",
            Self::InheritedByChildren => "OICI",
        }
    }
}

pub struct OwnerOnlyDescriptor(LocalAllocation);

impl OwnerOnlyDescriptor {
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.as_ptr(),
            bInheritHandle: 0,
        }
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }
}

pub fn owner_only_descriptor(access: OwnerOnlyAccess) -> io::Result<OwnerOnlyDescriptor> {
    owner_only_descriptor_for(&process_sid()?, access)
}

pub fn owner_only_descriptor_for(
    sid: &str,
    access: OwnerOnlyAccess,
) -> io::Result<OwnerOnlyDescriptor> {
    security_descriptor(&format!("O:{sid}D:P(A;{};FA;;;{sid})", access.sddl_flags()))
        .map(OwnerOnlyDescriptor)
}

#[derive(Debug)]
pub enum OwnerOnlyViolation {
    Unreadable(io::Error),
    OwnerMismatch,
    AccessNotOwnerOnly,
}

pub fn verify_owner_only(
    handle: HANDLE,
    access: OwnerOnlyAccess,
) -> Result<(), OwnerOnlyViolation> {
    let sid = process_sid().map_err(OwnerOnlyViolation::Unreadable)?;
    verify_owner_only_object(handle, SE_FILE_OBJECT, &sid, access)
}

pub fn verify_kernel_object_owner_only(
    handle: HANDLE,
    sid: &str,
) -> Result<(), OwnerOnlyViolation> {
    verify_owner_only_object(handle, SE_KERNEL_OBJECT, sid, OwnerOnlyAccess::Exclusive)
}

fn verify_owner_only_object(
    handle: HANDLE,
    object_type: SE_OBJECT_TYPE,
    sid: &str,
    access: OwnerOnlyAccess,
) -> Result<(), OwnerOnlyViolation> {
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: The caller holds a live handle with READ_CONTROL.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            object_type,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(OwnerOnlyViolation::Unreadable(
            io::Error::from_raw_os_error(status as i32),
        ));
    }
    let _descriptor = LocalAllocation(descriptor);
    if owner.is_null() {
        return Err(OwnerOnlyViolation::Unreadable(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Owner could not be verified",
        )));
    }
    if sid_string(owner).map_err(OwnerOnlyViolation::Unreadable)? != sid {
        return Err(OwnerOnlyViolation::OwnerMismatch);
    }
    let mut control = 0;
    let mut revision = 0;
    // SAFETY: The descriptor and optional DACL come from GetSecurityInfo above.
    if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0
        || control & SE_DACL_PROTECTED == 0
        || acl.is_null()
        // SAFETY: A non-null ACL points into the owned security descriptor.
        || unsafe { (*acl).AceCount } != 1
    {
        return Err(OwnerOnlyViolation::AccessNotOwnerOnly);
    }
    let mut ace = null_mut();
    // SAFETY: acl has one entry; GetAce validates the index and output pointer.
    if unsafe { GetAce(acl, 0, &mut ace) } == 0 || ace.is_null() {
        return Err(OwnerOnlyViolation::AccessNotOwnerOnly);
    }
    // SAFETY: Every ACE has a header; validate the type and length before casting.
    let header = unsafe { &*ace.cast::<ACE_HEADER>() };
    if header.AceType != 0
        || header.AceFlags != access.ace_flags()
        || (header.AceSize as usize) < size_of::<ACCESS_ALLOWED_ACE>()
    {
        return Err(OwnerOnlyViolation::AccessNotOwnerOnly);
    }
    // SAFETY: The system returned a valid ACCESS_ALLOWED_ACE with an embedded SID.
    let ace = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
    // SAFETY: The embedded SID and owner SID are within the live descriptor.
    let owner_only =
        unsafe { EqualSid(owner, std::ptr::addr_of!(ace.SidStart).cast_mut().cast()) } != 0;
    if ace.Mask != FILE_ALL_ACCESS || !owner_only {
        return Err(OwnerOnlyViolation::AccessNotOwnerOnly);
    }
    Ok(())
}
