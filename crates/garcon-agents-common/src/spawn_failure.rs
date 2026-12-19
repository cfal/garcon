use std::{ffi::OsStr, io};

use crate::which::which_in;

#[derive(Debug, thiserror::Error)]
#[error("Windows job {stage} failed: {source}{cleanup}", cleanup = .cleanup.as_ref().map(|error| format!(" (cleanup failed: {error})")).unwrap_or_default())]
pub(crate) struct JobLaunchError {
    pub(crate) stage: &'static str,
    pub(crate) source: io::Error,
    pub(crate) cleanup: Option<io::Error>,
}

fn is_job_failure(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<JobLaunchError>())
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct LaunchDiagnostic {
    message: String,
    #[source]
    error: io::Error,
}

#[cfg(unix)]
pub fn unlaunchable_binary_reason(error: &io::Error) -> Option<&'static str> {
    let errno = error.raw_os_error()?;
    let detail = match errno {
        libc::ENOENT => "ENOENT: no such file or directory",
        libc::EACCES => "EACCES: permission denied",
        libc::ENOTDIR => "ENOTDIR: not a directory",
        libc::EISDIR => "EISDIR: illegal operation on a directory",
        libc::ELOOP => "ELOOP: too many symbolic links encountered",
        libc::ENAMETOOLONG => "ENAMETOOLONG: name too long",
        libc::EPERM => "EPERM: operation not permitted",
        libc::ENOEXEC => "ENOEXEC: exec format error",
        #[cfg(target_os = "linux")]
        libc::ELIBBAD => "ELIBBAD: accessing a corrupted shared library",
        #[cfg(target_os = "macos")]
        libc::EBADARCH => "EBADARCH: bad CPU type in executable",
        #[cfg(target_os = "macos")]
        libc::EBADEXEC => "EBADEXEC: bad executable",
        #[cfg(target_os = "macos")]
        libc::EBADMACHO => "EBADMACHO: malformed Mach-O file",
        _ => return None,
    };
    Some(detail)
}

#[cfg(not(unix))]
pub fn unlaunchable_binary_reason(_: &io::Error) -> Option<&'static str> {
    None
}

pub fn spawn_failure(binary: impl AsRef<OsStr>, error: io::Error) -> io::Error {
    let path = std::env::var_os("PATH");
    spawn_failure_in(binary, path.as_deref(), error)
}

pub fn spawn_failure_in(
    binary: impl AsRef<OsStr>,
    path: Option<&OsStr>,
    error: io::Error,
) -> io::Error {
    if is_job_failure(&error) {
        return error;
    }
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ENOEXEC) {
        return error;
    }
    let binary = binary.as_ref();
    let explicit = is_explicit(binary);
    let found = explicit || search_path(binary, path);
    diagnose(binary, explicit, found, error)
}

pub async fn spawn_failure_async(binary: impl AsRef<OsStr>, error: io::Error) -> io::Error {
    let path = std::env::var_os("PATH");
    spawn_failure_in_async(binary, path.as_deref(), error).await
}

pub async fn spawn_failure_in_async(
    binary: impl AsRef<OsStr>,
    path: Option<&OsStr>,
    error: io::Error,
) -> io::Error {
    if is_job_failure(&error) {
        return error;
    }
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ENOEXEC) {
        return error;
    }
    let binary = binary.as_ref();
    let explicit = is_explicit(binary);
    let found = if explicit {
        true
    } else {
        let name = binary.to_owned();
        let path = path.map(OsStr::to_owned);
        match tokio::task::spawn_blocking(move || search_path(&name, path.as_deref())).await {
            Ok(found) => found,
            Err(_) => return error,
        }
    };
    diagnose(binary, explicit, found, error)
}

fn is_explicit(binary: &OsStr) -> bool {
    binary.as_encoded_bytes().contains(&b'/')
        || cfg!(windows) && binary.as_encoded_bytes().contains(&b'\\')
}

fn search_path(binary: &OsStr, path: Option<&OsStr>) -> bool {
    let cwd = std::env::current_dir().unwrap_or_default();
    which_in(binary, path, &cwd).is_some()
}

fn diagnose(binary: &OsStr, explicit: bool, found: bool, error: io::Error) -> io::Error {
    let name = binary.to_string_lossy();
    let (kind, message) = if explicit {
        let code_and_description = match error.kind() {
            io::ErrorKind::NotFound => "ENOENT: no such file or directory",
            #[cfg(unix)]
            io::ErrorKind::PermissionDenied if error.raw_os_error() == Some(libc::EACCES) => {
                "EACCES: permission denied"
            }
            _ => return error,
        };
        (
            error.kind(),
            format!("{code_and_description}, posix_spawn '{name}'"),
        )
    } else {
        if found {
            return error;
        }
        (
            io::ErrorKind::NotFound,
            format!("Executable not found in $PATH: \"{name}\""),
        )
    };
    io::Error::new(kind, LaunchDiagnostic { message, error })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::error::Error;

    use garcon_base::errors::ErrorInput;
    use garcon_interface::diagnostics::has_node_error_code;

    use super::*;

    #[cfg(unix)]
    fn failed_launch(binary: impl AsRef<OsStr>) -> io::Error {
        std::process::Command::new(binary)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect_err("the executable does not exist")
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_nowhere_on_the_path_is_not_found() {
        let name = "garcon-no-such-executable-6d21e7";
        let error = spawn_failure(name, failed_launch(name));
        assert_eq!(
            error.to_string(),
            "Executable not found in $PATH: \"garcon-no-such-executable-6d21e7\""
        );
        assert!(has_node_error_code(ErrorInput::Error(&error), "ENOENT"));
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_path_reports_the_failed_posix_spawn() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing");
        let failure = failed_launch(&path);
        let raw_os_error = failure.raw_os_error();
        let error = spawn_failure(&path, failure);
        assert_eq!(
            error.to_string(),
            format!(
                "ENOENT: no such file or directory, posix_spawn '{}'",
                path.display()
            )
        );
        assert!(has_node_error_code(ErrorInput::Error(&error), "ENOENT"));
        let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
        assert_eq!(source.raw_os_error(), raw_os_error);
    }

    #[test]
    fn a_name_on_the_path_keeps_the_failure_that_stopped_it() {
        let error = spawn_failure("sh", io::Error::other("launch failed"));
        assert_eq!(error.to_string(), "launch failed");
        assert!(!has_node_error_code(ErrorInput::Error(&error), "ENOENT"));
    }

    #[test]
    fn a_path_that_exists_keeps_a_failure_other_than_a_missing_file() {
        let error = spawn_failure("/bin/sh", io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!has_node_error_code(ErrorInput::Error(&error), "ENOENT"));
    }

    #[tokio::test]
    async fn async_diagnostics_preserve_the_sync_message_and_kind() {
        let missing = "garcon-no-such-executable-6d21e7";
        let expected = spawn_failure_in(missing, None, io::Error::other("synthetic failure"));
        let actual =
            spawn_failure_in_async(missing, None, io::Error::other("synthetic failure")).await;
        assert_eq!(actual.kind(), expected.kind());
        assert_eq!(actual.to_string(), expected.to_string());
    }

    #[tokio::test]
    async fn job_launch_error_survives_missing_bare_name() {
        let directory = tempfile::tempdir().unwrap();
        let path = Some(directory.path().as_os_str());
        let binary = "absent-synthetic-provider";
        let failure = || {
            io::Error::other(JobLaunchError {
                stage: "assignment",
                source: io::Error::from_raw_os_error(5),
                cleanup: Some(io::Error::other("secondary failure")),
            })
        };
        for error in [
            spawn_failure_in(binary, path, failure()),
            spawn_failure_in_async(binary, path, failure()).await,
        ] {
            assert_eq!(error.kind(), io::ErrorKind::Other);
            assert_eq!(error.to_string(), failure().to_string());
            let job = error
                .get_ref()
                .unwrap()
                .downcast_ref::<JobLaunchError>()
                .unwrap();
            assert_eq!(job.stage, "assignment");
            assert_eq!(job.source.raw_os_error(), Some(5));
            assert_eq!(
                job.cleanup.as_ref().unwrap().to_string(),
                "secondary failure"
            );
        }
    }
}
