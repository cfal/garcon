use std::{io, process::ExitStatus};

use garcon_agents_common::lifecycle::{
    child_kill_guard::ChildKillGuard,
    process_control::{TerminationSignal, signal_group, spawn_in_own_session},
};
use garcon_base::log::{Logger, create_logger};
use tokio::{
    process::{Child, Command},
    signal::unix::{Signal, SignalKind, signal},
};

use super::LOG_SCOPE;

pub(super) struct AppServerChild {
    // The group guard must drop before Tokio can hand the child to its orphan reaper.
    guard: ChildKillGuard,
    pub(super) child: Child,
    pub(super) pid: u32,
    exited: Signal,
}

impl AppServerChild {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        let exited = signal(SignalKind::child())?;
        let child = spawn_in_own_session(command)?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("Codex app-server has no process ID"))?;
        Ok(Self {
            guard: ChildKillGuard::new_process_group(pid),
            child,
            pid,
            exited,
        })
    }

    pub(super) async fn reap(mut self) -> io::Result<ExitStatus> {
        let pid = i32::try_from(self.pid).map_err(io::Error::other)?;
        loop {
            match exited_without_reaping(pid) {
                Ok(true) => break,
                Ok(false) => {
                    if self.exited.recv().await.is_none() {
                        return Err(io::Error::other("SIGCHLD observation closed"));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    if error.raw_os_error() == Some(libc::ECHILD) {
                        self.guard.disarm();
                    }
                    return Err(error);
                }
            }
        }
        // The unreaped session leader still owns this numeric group ID.
        let sweep = signal_group(pid, TerminationSignal::Sigkill);
        self.guard.disarm();
        // try_wait reaps synchronously: no signal can interleave with exit publication.
        let status = self
            .child
            .try_wait()?
            .ok_or_else(|| io::Error::other("observed exit was not reapable"));
        if let Err(error) = sweep
            && error.raw_os_error() != Some(libc::ESRCH)
        {
            create_logger(LOG_SCOPE).warn(&format!(
                "Could not signal the exited app-server's process group: {error}"
            ));
        }
        status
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
