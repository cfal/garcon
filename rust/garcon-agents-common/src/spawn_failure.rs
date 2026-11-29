//! The failure `Bun.spawn` reports for an executable it cannot find.
//!
//! No TypeScript file is ported here. The original starts every provider CLI
//! through Bun, so the text of a failed launch is Bun's and reaches users
//! through auth labels, discovery errors, and run failures. The behavior is
//! the one Bun 1.4.3 showed on Linux as an unprivileged user;
//! `tests/spawn_failure_oracle.rs` replays the same launches against this
//! module.
//!
//! - A name without a separator is searched on PATH as `which` searches it,
//!   before the working directory is entered. A failed search is `ENOENT`
//!   with `Executable not found in $PATH: "name"`, whatever also stopped the
//!   launch: the name is missing, a candidate is not an executable file, or
//!   no process can enter the working directory.
//! - A name with a separator is not searched, and the working directory is
//!   entered first. A missing path is `ENOENT` with
//!   `ENOENT: no such file or directory, posix_spawn 'path'`.
//! - Any other launch failure keeps the operating system's text.

use std::{error::Error, ffi::OsStr, io};

use garcon_base::errors::NamedError;

use crate::which::which;

/// The failure to report for a process that could not be started with
/// `binary`: the one Bun reports for an executable it cannot find, or
/// `error` as it is.
pub fn spawn_failure(binary: impl AsRef<OsStr>, error: io::Error) -> Box<dyn Error> {
    let binary = binary.as_ref();
    let name = binary.to_string_lossy();
    let explicit = binary.as_encoded_bytes().contains(&b'/')
        || cfg!(windows) && binary.as_encoded_bytes().contains(&b'\\');
    let missing = if explicit {
        error.kind() == io::ErrorKind::NotFound
    } else {
        which(binary).is_none()
    };
    if !missing {
        return error.into();
    }
    let message = if explicit {
        format!("ENOENT: no such file or directory, posix_spawn '{name}'")
    } else {
        format!("Executable not found in $PATH: \"{name}\"")
    };
    NamedError {
        name: "Error".to_owned(),
        message,
        code: Some("ENOENT".to_owned()),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use std::io;

    use garcon_base::errors::{ErrorInput, has_node_error_code};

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
        assert!(has_node_error_code(
            ErrorInput::Error(error.as_ref()),
            "ENOENT"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_path_reports_the_failed_posix_spawn() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing");
        let error = spawn_failure(&path, failed_launch(&path));
        assert_eq!(
            error.to_string(),
            format!(
                "ENOENT: no such file or directory, posix_spawn '{}'",
                path.display()
            )
        );
        assert!(has_node_error_code(
            ErrorInput::Error(error.as_ref()),
            "ENOENT"
        ));
    }

    #[test]
    fn a_name_on_the_path_keeps_the_failure_that_stopped_it() {
        let error = spawn_failure("sh", io::Error::other("launch failed"));
        assert_eq!(error.to_string(), "launch failed");
        assert!(!has_node_error_code(
            ErrorInput::Error(error.as_ref()),
            "ENOENT"
        ));
    }

    #[test]
    fn a_path_that_exists_keeps_a_failure_other_than_a_missing_file() {
        let error = spawn_failure("/bin/sh", io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!has_node_error_code(
            ErrorInput::Error(error.as_ref()),
            "ENOENT"
        ));
    }
}
