use std::{io, process::ExitStatus};

use tokio::{
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    signal::unix::{Signal, SignalKind, signal},
};

use super::{
    child_kill_guard::ChildKillGuard,
    process_control::{TerminationSignal, signal_group, signal_process, spawn_in_own_session},
};

pub struct ProcessGroupChild {
    // The guard must drop before Tokio can hand the child to its orphan reaper.
    guard: Option<ChildKillGuard>,
    child: Child,
    pid: u32,
    exited: Signal,
    status: Option<ExitStatus>,
}

impl ProcessGroupChild {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let exited = signal(SignalKind::child())?;
        let child = spawn_in_own_session(command)?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("Spawned session leader has no process ID"))?;
        Ok(Self {
            guard: Some(ChildKillGuard::new_process_group(pid)),
            child,
            pid,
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

    pub fn signal_leader(&self, signal: TerminationSignal) -> io::Result<()> {
        if self.guard.is_some() {
            signal_process(self.raw_pid()?, signal)?;
        }
        Ok(())
    }

    pub fn signal_group(&self, signal: TerminationSignal) -> io::Result<()> {
        if self.guard.is_some()
            && let Err(error) = signal_group(self.raw_pid()?, signal)
            && error.raw_os_error() != Some(libc::ESRCH)
        {
            return Err(error);
        }
        Ok(())
    }

    fn raw_pid(&self) -> io::Result<libc::pid_t> {
        libc::pid_t::try_from(self.pid).map_err(io::Error::other)
    }

    fn disarm(&mut self) {
        if let Some(guard) = self.guard.take() {
            guard.disarm();
        }
    }

    /// Sweeps the group before reaping its leader. Repeated calls return the same exit.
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
}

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
