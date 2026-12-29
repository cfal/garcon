#[cfg(unix)]
use std::cell::Cell;
use std::{
    ffi::OsStr,
    io,
    process::{ExitStatus, Output},
    time::Duration,
};

use garcon_base::log::{Logger, create_logger};
#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
};

#[cfg(unix)]
pub use super::child_kill_guard::{
    ChildKillDisarm as ProcessGroupDisarm, ChildKillGuard as ProcessGroupUnwindGuard,
};
use super::process_control;
#[cfg(unix)]
use super::process_control::{TerminationSignal, signal_process};
#[cfg(windows)]
use super::windows_job;
#[cfg(windows)]
pub use super::windows_job::{ProcessGroupDisarm, ProcessGroupUnwindGuard};

#[must_use]
pub struct PreparedProcessGroupChild {
    #[cfg(unix)]
    command: Command,
    #[cfg(windows)]
    suspended: windows_job::Suspended,
    #[cfg(windows)]
    thread: std::os::windows::io::OwnedHandle,
}

pub struct ResumeFailure {
    #[cfg(unix)]
    error: io::Error,
    #[cfg(windows)]
    error: crate::spawn_failure::JobLaunchError,
    #[cfg(windows)]
    child: Box<Child>,
}

impl ResumeFailure {
    pub async fn into_io_error(self) -> io::Error {
        #[cfg(unix)]
        {
            self.error
        }
        #[cfg(windows)]
        {
            let mut failure = self;
            failure.error.cleanup = failure.child.wait().await.err();
            io::Error::other(failure.error)
        }
    }
}

impl PreparedProcessGroupChild {
    pub fn resume(self) -> Result<ProcessGroupChild, ResumeFailure> {
        #[cfg(unix)]
        {
            ProcessGroupChild::launch(self.command).map_err(|error| ResumeFailure { error })
        }
        #[cfg(windows)]
        {
            let (job, child, pid) = self
                .suspended
                .resume(self.thread)
                .map_err(|(child, error)| ResumeFailure { error, child })?;
            Ok(ProcessGroupChild {
                job,
                child,
                pid,
                status: None,
            })
        }
    }

    pub async fn activate(self) -> io::Result<ProcessGroupChild> {
        match self.resume() {
            Ok(child) => Ok(child),
            Err(error) => Err(error.into_io_error().await),
        }
    }
}

pub struct ProcessGroupChild {
    #[cfg(unix)]
    guard: Option<ProcessGroupUnwindGuard>,
    #[cfg(windows)]
    job: windows_job::Job,
    child: Child,
    pid: u32,
    #[cfg(unix)]
    exited: Signal,
    status: Option<ExitStatus>,
}

impl ProcessGroupChild {
    pub async fn spawn(command: Command) -> io::Result<Self> {
        Self::prepare(command).await?.activate().await
    }

    pub async fn spawn_with_child_path(
        binary: impl AsRef<OsStr>,
        path: Option<&OsStr>,
        configure: impl FnOnce(&mut Command),
    ) -> io::Result<Self> {
        Self::prepare_with_child_path(binary, path, configure)
            .await?
            .activate()
            .await
    }

    pub async fn prepare_with_child_path(
        binary: impl AsRef<OsStr>,
        path: Option<&OsStr>,
        configure: impl FnOnce(&mut Command),
    ) -> io::Result<PreparedProcessGroupChild> {
        let command = process_control::configured_command(binary, path, |command| {
            configure(command);
            process_control::detach_session(command);
        })?;
        Self::prepare_configured(command).await
    }

    pub async fn prepare(mut command: Command) -> io::Result<PreparedProcessGroupChild> {
        process_control::detach_session(&mut command);
        Self::prepare_configured(command).await
    }

    async fn prepare_configured(command: Command) -> io::Result<PreparedProcessGroupChild> {
        #[cfg(unix)]
        {
            Ok(PreparedProcessGroupChild { command })
        }
        #[cfg(windows)]
        {
            let job = windows_job::create().map_err(io::Error::other)?;
            let suspended = windows_job::Suspended::launch(command, job).await?;
            match suspended.main_thread().await {
                Ok(thread) => Ok(PreparedProcessGroupChild { suspended, thread }),
                Err(mut error) => {
                    drop(suspended.job);
                    let mut child = suspended.child;
                    error.cleanup = child.wait().await.err();
                    Err(io::Error::other(error))
                }
            }
        }
    }

    pub fn unwind_guard(&self) -> ProcessGroupUnwindGuard {
        #[cfg(unix)]
        {
            ProcessGroupUnwindGuard::new_process_group(self.pid)
        }
        #[cfg(windows)]
        {
            self.job.unwind_guard()
        }
    }

    #[cfg(unix)]
    fn launch(mut command: Command) -> io::Result<Self> {
        let exited = signal(SignalKind::child())?;
        let child = command.spawn()?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("Spawned session leader has no process ID"))?;
        Ok(Self {
            guard: Some(ProcessGroupUnwindGuard::new_process_group(pid)),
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

    #[cfg(unix)]
    fn disarm(&mut self) {
        if let Some(guard) = self.guard.take() {
            guard.disarm();
        }
    }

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
        let status = self.child.wait().await;
        self.job.close();
        let status = status?;
        self.status = Some(status);
        Ok(status)
    }

    #[cfg(not(unix))]
    pub fn start_kill(&mut self) -> io::Result<()> {
        self.job.close();
        Ok(())
    }

    pub async fn wait_with_output_timeout(
        mut self,
        timeout: Duration,
        term_grace: Duration,
        reap_timeout: Duration,
        report_sweep_failure: fn(io::Error),
    ) -> io::Result<Output> {
        #[cfg(windows)]
        let _ = term_grace;
        #[cfg(unix)]
        let pid = Cell::new(Some(self.pid));
        #[cfg(windows)]
        let kill_on_timeout = self.unwind_guard();
        let mut stdout = self
            .take_stdout()
            .ok_or_else(|| io::Error::other("child stdout pipe is unavailable"))?;
        let mut stderr = self
            .take_stderr()
            .ok_or_else(|| io::Error::other("child stderr pipe is unavailable"))?;
        let mut out = Vec::new();
        let mut err = Vec::new();
        #[cfg(unix)]
        let completed_pid = &pid;
        let completion = async move {
            tokio::try_join!(
                async {
                    let status = self.reap(report_sweep_failure).await;
                    #[cfg(unix)]
                    completed_pid.set(None);
                    status
                },
                stdout.read_to_end(&mut out),
                stderr.read_to_end(&mut err),
            )
            .map(|(status, _, _)| (status, out, err))
        };
        tokio::pin!(completion);
        match tokio::time::timeout(timeout, &mut completion).await {
            Ok(result) => result.map(|(status, stdout, stderr)| Output {
                status,
                stdout,
                stderr,
            }),
            Err(_) => {
                #[cfg(unix)]
                {
                    if let Some(pid) = pid.get().and_then(|pid| i32::try_from(pid).ok()) {
                        let _ = signal_unreaped_group(pid, TerminationSignal::Sigterm);
                    }
                    if tokio::time::timeout(term_grace, &mut completion)
                        .await
                        .is_err()
                        && let Some(pid) = pid.get().and_then(|pid| i32::try_from(pid).ok())
                    {
                        let _ = signal_unreaped_group(pid, TerminationSignal::Sigkill);
                        let _ = tokio::time::timeout(reap_timeout, &mut completion).await;
                    }
                }
                #[cfg(windows)]
                {
                    drop(kill_on_timeout);
                    let _ = tokio::time::timeout(reap_timeout, &mut completion).await;
                }
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("Process output timed out after {} ms", timeout.as_millis()),
                ))
            }
        }
    }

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

#[cfg(unix)]
fn signal_unreaped_group(leader: u32, signal: TerminationSignal) -> io::Result<()> {
    let leader = libc::pid_t::try_from(leader).map_err(io::Error::other)?;
    match process_control::signal_group(leader, signal) {
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        result => result,
    }
}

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

#[cfg(all(test, windows))]
mod windows_tests;
