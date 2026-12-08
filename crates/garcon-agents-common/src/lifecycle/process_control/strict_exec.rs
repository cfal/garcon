use std::{
    ffi::{CString, OsStr, OsString},
    io, ptr,
};

use tokio::process::Command;

use super::{is_bare, path_candidate};

// The C strings own stable allocations, and the pointer list only reads them.
struct CList {
    _strings: Vec<CString>,
    pointers: Vec<*const libc::c_char>,
}

// SAFETY: Moving or sharing the list cannot move or mutate the string allocations.
unsafe impl Send for CList {}
// SAFETY: Shared access cannot mutate the string allocations or pointer list.
unsafe impl Sync for CList {}

impl CList {
    fn new(values: impl IntoIterator<Item = OsString>) -> io::Result<Self> {
        let strings = values
            .into_iter()
            .map(|value| CString::new(value.into_encoded_bytes()).map_err(io::Error::other))
            .collect::<io::Result<Vec<_>>>()?;
        let pointers = strings
            .iter()
            .map(|s| s.as_ptr())
            .chain([ptr::null()])
            .collect();
        Ok(Self {
            _strings: strings,
            pointers,
        })
    }
}

pub(super) fn install(
    command: &mut Command,
    binary: &OsStr,
    path: Option<&OsStr>,
) -> io::Result<()> {
    let search = is_bare(binary);
    let candidates = if search {
        std::env::split_paths(path.unwrap_or(OsStr::new("/bin:/usr/bin")))
            .map(|dir| path_candidate(dir, binary))
            .collect()
    } else {
        vec![binary.to_owned()]
    };
    let candidates = candidates
        .into_iter()
        .map(|value| CString::new(value.into_encoded_bytes()).map_err(io::Error::other))
        .collect::<io::Result<Vec<_>>>()?;
    let args = CList::new(
        std::iter::once(binary)
            .chain(command.as_std().get_args())
            .map(OsStr::to_owned),
    )?;
    let env = CList::new(command.as_std().get_envs().filter_map(|(key, value)| {
        let mut entry = key.to_owned();
        entry.push("=");
        entry.push(value?);
        Some(entry)
    }))?;
    // SAFETY: All allocation is done before fork. The callback only calls execve and reads errno.
    // Rust has already applied cwd, stdio and process-group settings, but not the environment.
    unsafe {
        command.pre_exec(move || {
            let mut denied = false;
            let mut last_error = libc::ENOENT;
            for candidate in &candidates {
                libc::execve(candidate.as_ptr(), args.as_ptr(), env.as_ptr());
                let error = io::Error::last_os_error();
                if !search {
                    return Err(error);
                }
                last_error = error.raw_os_error().unwrap_or(libc::ENOENT);
                match last_error {
                    libc::EACCES => denied = true,
                    libc::ENOENT
                    | libc::ENOTDIR
                    | libc::ESTALE
                    | libc::ENODEV
                    | libc::ETIMEDOUT => {}
                    _ => return Err(error),
                }
            }
            Err(io::Error::from_raw_os_error(if denied {
                libc::EACCES
            } else {
                last_error
            }))
        });
    }
    Ok(())
}

impl CList {
    fn as_ptr(&self) -> *const *const libc::c_char {
        self.pointers.as_ptr()
    }
}
