use std::{collections::BTreeMap, ffi::OsString, io};

use tokio::process::{Child, Command};

/// Launches a bare program name. Supply the child environment through
/// `environment`, not through `command`.
pub(crate) fn spawn(
    command: &mut Command,
    environment: Option<&BTreeMap<OsString, OsString>>,
) -> io::Result<Child> {
    if let Some(environment) = environment {
        command.env_clear().envs(environment);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    strict_exec::install(command, environment)?;
    command.spawn()
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod strict_exec {
    use std::{
        ffi::{CString, OsStr},
        ptr,
    };

    use super::*;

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
                .map(c_string)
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

        fn as_ptr(&self) -> *const *const libc::c_char {
            self.pointers.as_ptr()
        }
    }

    fn c_string(value: OsString) -> io::Result<CString> {
        CString::new(value.into_encoded_bytes()).map_err(io::Error::other)
    }

    pub(super) fn install(
        command: &mut Command,
        environment: Option<&BTreeMap<OsString, OsString>>,
    ) -> io::Result<()> {
        let inherited;
        let env = match environment {
            Some(environment) => environment,
            None => {
                inherited = std::env::vars_os().collect();
                &inherited
            }
        };
        let binary = command.as_std().get_program();
        let path = env
            .get(OsStr::new("PATH"))
            .map_or(OsStr::new("/bin:/usr/bin"), OsString::as_os_str);
        let candidates = std::env::split_paths(path)
            .map(|dir| c_string(dir.join(binary).into_os_string()))
            .collect::<io::Result<Vec<_>>>()?;
        let args = CList::new(
            std::iter::once(binary)
                .chain(command.as_std().get_args())
                .map(OsStr::to_owned),
        )?;
        let env = CList::new(env.iter().map(|(key, value)| {
            let mut entry = key.clone();
            entry.push("=");
            entry.push(value);
            entry
        }))?;
        // SAFETY: The child callback only calls execve and reads errno. Rust
        // applies cwd and stdio first. execve never retries ENOEXEC through sh.
        unsafe {
            command.pre_exec(move || {
                let mut denied = false;
                let mut last_error = libc::ENOENT;
                for candidate in &candidates {
                    libc::execve(candidate.as_ptr(), args.as_ptr(), env.as_ptr());
                    let error = io::Error::last_os_error();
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
}
