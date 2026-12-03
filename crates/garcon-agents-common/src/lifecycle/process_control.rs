use std::{ffi::OsStr, future::Future, io, process::ExitStatus, time::Duration};
#[cfg(unix)]
use std::{ffi::OsString, path::PathBuf};

#[cfg(unix)]
use nix::{
    sys::signal::{Signal, kill, killpg},
    unistd::{Pid, setsid},
};
use tokio::{
    process::{Child, Command},
    time::Instant,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminationSignal {
    Sigterm,
    Sigkill,
}

/// Launches a command whose configuration sets the child's PATH explicitly.
/// Absolute candidates let GNU/Linux use posix_spawn instead of a full fork.
/// The configuration may be called more than once if a candidate does not launch.
pub fn spawn_with_child_path(
    binary: impl AsRef<OsStr>,
    path: Option<&OsStr>,
    configure: impl Fn(&mut Command),
) -> io::Result<Child> {
    let binary = binary.as_ref();
    let build = |program: &OsStr| {
        let mut command = Command::new(program);
        configure(&mut command);
        command
    };
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if is_bare(binary)
        && let Some(path) = path
    {
        let mut entries = std::env::split_paths(path).peekable();
        while let Some(directory) = entries.next() {
            if !directory.is_absolute() {
                break;
            }
            let candidate = path_candidate(directory, binary);
            match build(&candidate).arg0(binary).spawn() {
                Err(error)
                    if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) =>
                {
                    if entries.peek().is_none() {
                        return Err(error);
                    }
                }
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(
                            libc::EACCES
                                | libc::ENOEXEC
                                | libc::ENAMETOOLONG
                                | libc::ESTALE
                                | libc::ENODEV
                                | libc::ETIMEDOUT
                        )
                    ) =>
                {
                    break;
                }
                result => return result,
            }
        }
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    let _ = path;
    // Keep execvp's CWD-relative search, errno precedence, and script fallback.
    build(binary).spawn()
}

/// Skips a discovery launch in the current directory when PATH cannot contain
/// the bare executable. The caller still classifies the error as a spawn failure.
pub fn probe_executable<T>(
    binary: impl AsRef<OsStr>,
    path: Option<&OsStr>,
    launch: impl FnOnce() -> T,
) -> io::Result<T> {
    #[cfg(unix)]
    {
        let binary = binary.as_ref();
        let absent = is_bare(binary)
            && path.is_some_and(|path| {
                std::env::split_paths(path).all(|entry| {
                    std::fs::metadata(path_candidate(entry, binary))
                        .is_err_and(|error| cannot_be_executed(&error))
                })
            });
        #[cfg(any(test, feature = "test-support"))]
        crate::test_support::record_cli_probe(binary, !absent);
        if absent {
            return Err(io::Error::from_raw_os_error(libc::ENOENT));
        }
    }
    #[cfg(not(unix))]
    {
        #[cfg(any(test, feature = "test-support"))]
        crate::test_support::record_cli_probe(binary.as_ref(), true);
        let _ = (binary, path);
    }
    Ok(launch())
}

/// Path resolution failures that `execve` meets on the same path, so the launch
/// cannot start this candidate either. An unsearchable directory (`EACCES`)
/// is one: every launch through it is a full process spawn that fails, and
/// the spawn failure is then reported as an executable missing from PATH.
#[cfg(unix)]
fn cannot_be_executed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || matches!(
        error.raw_os_error(),
        Some(libc::EACCES | libc::ELOOP | libc::ENAMETOOLONG)
    )
}

#[cfg(unix)]
fn is_bare(binary: &OsStr) -> bool {
    !binary.is_empty() && !binary.as_encoded_bytes().contains(&b'/')
}

#[cfg(unix)]
fn path_candidate(directory: PathBuf, binary: &OsStr) -> OsString {
    let mut candidate = directory.into_os_string();
    if !candidate.is_empty() {
        // A script's interpreter sees the exec filename as $0, slashes included.
        candidate.push("/");
    }
    candidate.push(binary);
    candidate
}

/// Spawns a detached session leader on Unix.
pub fn spawn_in_own_session(command: &mut Command) -> io::Result<Child> {
    #[cfg(unix)]
    // SAFETY: setsid is async-signal-safe and this callback runs only in the child.
    unsafe {
        command.pre_exec(|| setsid().map(|_| ()).map_err(io::Error::from));
    }
    command.spawn()
}

/// Signals the caller's still-owned child.
#[cfg(unix)]
pub fn signal_process(pid: i32, signal: TerminationSignal) -> io::Result<()> {
    kill(positive_pid(pid)?, unix_signal(signal)).map_err(io::Error::from)
}

/// Signals the group of the caller's detached session leader.
#[cfg(unix)]
pub fn signal_group(leader: i32, signal: TerminationSignal) -> io::Result<()> {
    killpg(positive_pid(leader)?, unix_signal(signal)).map_err(io::Error::from)
}

#[cfg(unix)]
fn positive_pid(pid: i32) -> io::Result<Pid> {
    if pid <= 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(Pid::from_raw(pid))
}

#[cfg(unix)]
fn unix_signal(signal: TerminationSignal) -> Signal {
    match signal {
        TerminationSignal::Sigterm => Signal::SIGTERM,
        TerminationSignal::Sigkill => Signal::SIGKILL,
    }
}

/// Returns the reported Unix termination signal, not the child's exit code.
pub fn exit_signal_name(status: ExitStatus) -> Option<&'static str> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .signal()
            .and_then(|signal| Signal::try_from(signal).ok())
            .map(|signal| signal.as_str())
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

/// Sends TERM immediately and KILL only if the exit is not observed during
/// the term grace. The future reports whether the exit was observed.
pub fn terminate_gracefully<T, E, F>(
    term_grace: Duration,
    kill_grace: Duration,
    signal: impl Fn(TerminationSignal) -> Result<(), E>,
    exited_by: impl Fn(Instant) -> F,
) -> impl Future<Output = Result<Option<T>, E>>
where
    F: Future<Output = Option<T>>,
{
    let sent = signal(TerminationSignal::Sigterm);
    let term_deadline = Instant::now() + term_grace;
    async move {
        sent?;
        let exit = exited_by(term_deadline).await;
        if exit.is_some() {
            return Ok(exit);
        }
        signal(TerminationSignal::Sigkill)?;
        Ok(exited_by(Instant::now() + kill_grace).await)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, future::ready};

    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_missing_probe_rechecks_path_on_the_next_request() {
        let directory = tempfile::tempdir().unwrap();
        let path = Some(directory.path().as_os_str());
        let error = probe_executable::<()>("tool", path, || panic!("missing executable launched"))
            .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOENT));

        // An existing candidate is the real launcher's responsibility, even if
        // this file is not executable or has an invalid image.
        std::fs::write(directory.path().join("tool"), "not a program").unwrap();
        assert_eq!(
            probe_executable("tool", path, || "attempted").unwrap(),
            "attempted"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_candidate_behind_an_unsearchable_directory_is_not_launched() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let hidden = directory.path().join("hidden");
        std::fs::create_dir(&hidden).unwrap();
        garcon_cases::fixtures::write_executable(&hidden.join("tool"), "#!/bin/sh\n", 0o700)
            .unwrap();
        // A PATH entry can link into an installation whose directory this user cannot search.
        let path_entry = directory.path().join("bin");
        std::fs::create_dir(&path_entry).unwrap();
        std::os::unix::fs::symlink(hidden.join("tool"), path_entry.join("tool")).unwrap();
        let path = Some(path_entry.as_os_str());
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o600)).unwrap();
        // A privileged process searches any directory, so the link still resolves there.
        let searchable = std::fs::metadata(path_entry.join("tool")).is_ok();
        let hidden_probe =
            probe_executable("tool", path, || ()).map_err(|error| error.raw_os_error());
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o700)).unwrap();
        if searchable {
            assert_eq!(hidden_probe, Ok(()));
        } else {
            assert_eq!(hidden_probe, Err(Some(libc::ENOENT)));
        }
        assert!(probe_executable("tool", path, || ()).is_ok());
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    mod child_path {
        use super::*;
        use std::{
            ffi::OsString,
            fs,
            os::unix::{ffi::OsStringExt, fs::symlink},
            path::Path,
            process::Stdio,
        };

        use crate::spawn_failure::spawn_failure_in;
        use garcon_cases::fixtures::write_executable;

        const TOOL: &str = "synthetic-path-tool";

        fn configure(command: &mut Command, path: &OsStr, cwd: &Path) {
            command
                .args(["-c", "printf '%s:%s' \"$0\" \"$SYNTHETIC\""])
                .current_dir(cwd)
                .env_clear()
                .env("PATH", path)
                .env("SYNTHETIC", "child")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        }

        async fn compare(path: &OsStr, cwd: &Path) -> Vec<u8> {
            let found = spawn_with_child_path(TOOL, Some(path), |command| {
                configure(command, path, cwd);
            })
            .unwrap()
            .wait_with_output()
            .await
            .unwrap();
            let mut original = Command::new(TOOL);
            configure(&mut original, path, cwd);
            let expected = original.output().await.unwrap();
            assert!(expected.status.success(), "{:?}", expected.stderr);
            assert_eq!(found.status, expected.status);
            assert_eq!(found.stderr, expected.stderr);
            assert_eq!(found.stdout, expected.stdout);
            found.stdout
        }

        #[tokio::test]
        async fn uses_the_child_path_in_order_without_changing_argv_zero() {
            let cwd = tempfile::tempdir().unwrap();
            let first = cwd.path().join(OsString::from_vec(b"first-\xff".to_vec()));
            let second = cwd.path().join("second");
            fs::create_dir(&first).unwrap();
            fs::create_dir(&second).unwrap();
            symlink("/bin/sh", first.join(TOOL)).unwrap();
            write_executable(&second.join(TOOL), b"#!/bin/sh\necho wrong\n", 0o755).unwrap();
            let path = std::env::join_paths([cwd.path().join("missing"), first, second]).unwrap();
            assert_eq!(
                compare(&path, cwd.path()).await,
                b"synthetic-path-tool:child"
            );
        }

        #[tokio::test]
        async fn preserves_the_missing_executable_diagnostic_and_retries_lookup_next_time() {
            let cwd = tempfile::tempdir().unwrap();
            let path = cwd.path().as_os_str();
            let lookup = || {
                spawn_with_child_path(TOOL, Some(path), |command| {
                    configure(command, path, cwd.path());
                })
            };
            let error = lookup().unwrap_err();
            assert_eq!(error.raw_os_error(), Some(libc::ENOENT));
            assert_eq!(
                spawn_failure_in(TOOL, Some(path), error).to_string(),
                "Executable not found in $PATH: \"synthetic-path-tool\"",
            );
            symlink("/bin/sh", cwd.path().join(TOOL)).unwrap();
            assert!(lookup().unwrap().wait().await.unwrap().success());
        }

        #[tokio::test]
        async fn preserves_relative_and_empty_entries_in_the_child_working_directory() {
            let cwd = tempfile::tempdir().unwrap();
            let relative = cwd.path().join("relative");
            fs::create_dir(&relative).unwrap();
            for directory in [cwd.path(), &relative] {
                write_executable(
                    &directory.join(TOOL),
                    b"#!/bin/sh\nprintf '%s' \"$0\"\n",
                    0o755,
                )
                .unwrap();
            }
            assert_eq!(
                compare(OsStr::new("relative:"), cwd.path()).await,
                b"relative/synthetic-path-tool"
            );
            assert_eq!(
                compare(OsStr::new(":relative"), cwd.path()).await,
                b"synthetic-path-tool"
            );
            let mut absolute = cwd.path().as_os_str().to_os_string();
            absolute.push("/");
            let output = compare(&absolute, cwd.path()).await;
            absolute.push("/synthetic-path-tool");
            assert_eq!(output, absolute.as_encoded_bytes());
        }

        #[tokio::test]
        async fn preserves_execvp_permission_and_script_fallback() {
            let cwd = tempfile::tempdir().unwrap();
            let blocked = cwd.path().join("blocked");
            fs::create_dir(&blocked).unwrap();
            write_executable(&blocked.join(TOOL), b"not executable", 0o644).unwrap();
            let error = spawn_with_child_path(TOOL, Some(blocked.as_os_str()), |command| {
                configure(command, blocked.as_os_str(), cwd.path());
            })
            .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(libc::EACCES));
            write_executable(&cwd.path().join(TOOL), b"printf fallback\n", 0o755).unwrap();
            assert_eq!(
                compare(cwd.path().as_os_str(), cwd.path()).await,
                b"fallback"
            );
            let path = std::env::join_paths([&blocked, cwd.path()]).unwrap();
            assert_eq!(compare(&path, cwd.path()).await, b"fallback");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sends_term_immediately_and_gives_each_signal_its_grace() {
        let term = Duration::from_secs(2);
        let kill = Duration::from_secs(3);
        let start = Instant::now();
        let signals = RefCell::new(Vec::new());
        let attempt = terminate_gracefully(
            term,
            kill,
            |signal| {
                signals.borrow_mut().push((signal, Instant::now()));
                Ok::<_, io::Error>(())
            },
            |deadline| async move {
                tokio::time::sleep_until(deadline).await;
                None::<()>
            },
        );
        assert_eq!(*signals.borrow(), [(TerminationSignal::Sigterm, start)]);
        assert_eq!(attempt.await.unwrap(), None);
        let signals = signals.borrow();
        assert_eq!(signals.len(), 2);
        let (signal, sent) = signals[1];
        assert_eq!(signal, TerminationSignal::Sigkill);
        assert!(sent >= start + term);
        assert!(Instant::now() >= sent + kill);
    }

    #[tokio::test]
    async fn an_observed_exit_or_a_signal_error_ends_escalation() {
        let signals = RefCell::new(Vec::new());
        let grace = Duration::from_secs(2);
        assert_eq!(
            terminate_gracefully(
                grace,
                grace,
                |signal| {
                    signals.borrow_mut().push(signal);
                    Ok::<_, io::Error>(())
                },
                |_| ready(Some(0)),
            )
            .await
            .unwrap(),
            Some(0)
        );
        assert_eq!(*signals.borrow(), [TerminationSignal::Sigterm]);
        assert_eq!(
            terminate_gracefully(grace, grace, |_| Err("no signal"), |_| ready(None::<()>)).await,
            Err("no signal")
        );
    }

    #[cfg(unix)]
    #[test]
    fn exit_signal_name_distinguishes_signal_termination_from_the_exit_code() {
        use std::os::unix::process::ExitStatusExt;

        assert_eq!(
            exit_signal_name(ExitStatus::from_raw(Signal::SIGTERM as i32)),
            Some("SIGTERM")
        );
        assert_eq!(exit_signal_name(ExitStatus::from_raw(143 << 8)), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_group_signal_reaches_the_descendants_of_the_session_leader() {
        use std::process::Stdio;
        use tokio::{
            fs,
            io::{AsyncBufReadExt, BufReader},
        };

        let directory = tempfile::tempdir().unwrap();
        let mut command = Command::new("sh");
        command
            .current_dir(directory.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .args([
                "-c",
                r#"
exec 3<&0
trap 'wait; exit 0' TERM
(
    trap 'printf received > received; exit 0' TERM
    : > ready
    printf 'ready\n'
    IFS= read -r unused <&3
) &
wait
"#,
            ]);
        let mut child = spawn_in_own_session(&mut command).unwrap();
        let pid = i32::try_from(child.id().unwrap()).unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(stdout.next_line().await.unwrap().as_deref(), Some("ready"));
        assert!(
            fs::try_exists(directory.path().join("ready"))
                .await
                .unwrap()
        );
        signal_group(pid, TerminationSignal::Sigterm).unwrap();
        // EOF also releases an unsignalled descendant, so the regression fails instead of hanging.
        drop(child.stdin.take().unwrap());
        assert!(child.wait().await.unwrap().success());
        assert_eq!(
            fs::read_to_string(directory.path().join("received"))
                .await
                .unwrap(),
            "received"
        );
    }
}
