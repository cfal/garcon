use std::{
    ffi::OsStr,
    io,
    process::{ExitStatus, Output},
};

use garcon_base::log::{Logger, create_logger};
#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
};

#[cfg(unix)]
use super::process_control::{TerminationSignal, signal_process};
use super::{child_kill_guard::ChildKillGuard, process_control};

/// A child that owns its descendants. On Unix it leads a new session, so its
/// process group holds every descendant that does not leave it: signals can
/// reach the group, the leader's exit sweeps the group, and dropping an
/// unreaped child kills the group. Windows kills only the child.
pub struct ProcessGroupChild {
    // The guard must drop before Tokio can hand the child to its orphan reaper.
    guard: Option<ChildKillGuard>,
    child: Child,
    pid: u32,
    #[cfg(unix)]
    exited: Signal,
    status: Option<ExitStatus>,
}

impl ProcessGroupChild {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        Self::lead(|| process_control::spawn_in_own_session(command))
    }

    /// Launches through [`process_control::spawn_with_child_path`], keeping
    /// its executable lookup and exec checks.
    pub fn spawn_with_child_path(
        binary: impl AsRef<OsStr>,
        path: Option<&OsStr>,
        configure: impl FnOnce(&mut Command),
    ) -> io::Result<Self> {
        Self::lead(|| {
            process_control::spawn_with_child_path(binary, path, |command| {
                configure(command);
                process_control::detach_session(command);
            })
        })
    }

    fn lead(spawn: impl FnOnce() -> io::Result<Child>) -> io::Result<Self> {
        #[cfg(unix)]
        let exited = signal(SignalKind::child())?;
        let child = spawn()?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("Spawned session leader has no process ID"))?;
        Ok(Self {
            guard: Some(ChildKillGuard::new_process_group(pid)),
            child,
            pid,
            #[cfg(unix)]
            exited,
            status: None,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    #[cfg(unix)]
    pub fn signal_leader(&self, signal: TerminationSignal) -> io::Result<()> {
        if self.guard.is_some() {
            signal_process(self.raw_pid()?, signal)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn signal_group(&self, signal: TerminationSignal) -> io::Result<()> {
        if self.guard.is_some() {
            signal_unreaped_group(self.pid, signal)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn raw_pid(&self) -> io::Result<libc::pid_t> {
        libc::pid_t::try_from(self.pid).map_err(io::Error::other)
    }

    fn disarm(&mut self) {
        if let Some(guard) = self.guard.take() {
            guard.disarm();
        }
    }

    /// Sweeps the group before reaping its leader. Repeated calls return the same exit.
    #[cfg(unix)]
    pub fn try_reap(
        &mut self,
        report_sweep_failure: fn(io::Error),
    ) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        if self.guard.is_none() {
            return Err(io::Error::from_raw_os_error(libc::ECHILD));
        }
        let pid = self.raw_pid()?;
        loop {
            match exited_without_reaping(pid) {
                Ok(true) => break,
                Ok(false) => return Ok(None),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    if error.raw_os_error() == Some(libc::ECHILD) {
                        self.disarm();
                    }
                    return Err(error);
                }
            }
        }
        // The unreaped session leader still owns this numeric group ID.
        let sweep = self.signal_group(TerminationSignal::Sigkill);
        self.disarm();
        let status = self
            .child
            .try_wait()?
            .ok_or_else(|| io::Error::other("observed exit was not reapable"))?;
        self.status = Some(status);
        if let Err(error) = sweep {
            report_sweep_failure(error);
        }
        Ok(Some(status))
    }

    /// Cancellation leaves the caller owning the child and its armed group guard.
    #[cfg(unix)]
    pub async fn reap(&mut self, report_sweep_failure: fn(io::Error)) -> io::Result<ExitStatus> {
        loop {
            if let Some(status) = self.try_reap(report_sweep_failure)? {
                return Ok(status);
            }
            if self.exited.recv().await.is_none() {
                return Err(io::Error::other("SIGCHLD observation closed"));
            }
        }
    }

    #[cfg(not(unix))]
    pub async fn reap(&mut self, report_sweep_failure: fn(io::Error)) -> io::Result<ExitStatus> {
        let _ = report_sweep_failure;
        if let Some(status) = self.status {
            return Ok(status);
        }
        let status = self.child.wait().await?;
        self.disarm();
        self.status = Some(status);
        Ok(status)
    }

    #[cfg(not(unix))]
    pub fn start_kill(&mut self) -> io::Result<()> {
        self.child.start_kill()
    }

    /// Collects output like [`Child::wait_with_output`]. On Unix the sweep
    /// after the leader's exit closes the pipes its descendants still hold.
    pub async fn wait_with_output(
        mut self,
        report_sweep_failure: fn(io::Error),
    ) -> io::Result<Output> {
        let (stdout, stderr) = (self.take_stdout(), self.take_stderr());
        let (status, stdout, stderr) = tokio::try_join!(
            self.reap(report_sweep_failure),
            read_to_end(stdout),
            read_to_end(stderr),
        )?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }
}

async fn read_to_end(pipe: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        pipe.read_to_end(&mut bytes).await?;
    }
    Ok(bytes)
}

/// Signals the tree of a session leader whose owner has not yet reaped it.
/// `SIGTERM` reaches only the leader, so it can stop its descendants itself
/// before the exit sweep; a group-wide `SIGTERM` would also kill the shell
/// children a graceful handler waits on. `SIGKILL` reaches the whole group.
#[cfg(unix)]
pub fn signal_unreaped_tree(leader: u32, signal: TerminationSignal) -> io::Result<()> {
    match signal {
        TerminationSignal::Sigterm => {
            let leader = libc::pid_t::try_from(leader).map_err(io::Error::other)?;
            signal_process(leader, signal)
        }
        TerminationSignal::Sigkill => signal_unreaped_group(leader, signal),
    }
}

/// A group without members is not an error.
#[cfg(unix)]
fn signal_unreaped_group(leader: u32, signal: TerminationSignal) -> io::Result<()> {
    let leader = libc::pid_t::try_from(leader).map_err(io::Error::other)?;
    match process_control::signal_group(leader, signal) {
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        result => result,
    }
}

/// Reports a sweep that could not signal the group of an exited leader.
pub fn warn_sweep_failure(error: io::Error) {
    create_logger("process-group").warn(&format!(
        "Could not signal the exited child's process group: {error}"
    ));
}

#[cfg(unix)]
fn exited_without_reaping(pid: libc::pid_t) -> io::Result<bool> {
    // SAFETY: waitid writes to a valid siginfo_t. Zero initialization covers a WNOHANG return without an event.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        if libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        ) == -1
        {
            return Err(io::Error::last_os_error());
        }
        Ok(info.si_pid() != 0)
    }
}

#[cfg(all(test, unix))]
mod tests;
