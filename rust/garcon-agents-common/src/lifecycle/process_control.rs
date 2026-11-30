use std::{future::Future, io, process::ExitStatus, time::Duration};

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
