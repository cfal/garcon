use std::cell::Cell;
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use tokio::task::AbortHandle;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

#[cfg(unix)]
use super::process_control::{TerminationSignal, signal_group, signal_process};

/// Kills an abandoned child without replacing the owner's exit observation.
/// Disarm in the poll that observes the exit, before invoking any callbacks.
#[must_use]
pub struct ChildKillGuard {
    pid: Cell<Option<u32>>,
    #[cfg(unix)]
    kill_process_group: bool,
    #[cfg(windows)]
    process: Cell<Option<OwnedHandle>>,
    exit_watcher: Option<AbortHandle>,
}

impl ChildKillGuard {
    pub fn new_process(pid: u32) -> Self {
        Self::new(pid, false)
    }

    /// On Unix, also kills descendants in the process leader's group.
    pub fn new_process_group(pid: u32) -> Self {
        Self::new(pid, true)
    }

    fn new(pid: u32, kill_process_group: bool) -> Self {
        #[cfg(not(unix))]
        let _ = kill_process_group;
        Self {
            pid: Cell::new(Some(pid)),
            #[cfg(unix)]
            kill_process_group,
            #[cfg(windows)]
            process: Cell::new(open_process(pid)),
            exit_watcher: None,
        }
    }

    /// Aborts an auxiliary watcher on guarded drop. The reaper remains owned separately.
    pub fn with_exit_watcher(mut self, handle: AbortHandle) -> Self {
        self.exit_watcher = Some(handle);
        self
    }

    /// Disarms the guard when the caller observes the child's exit.
    pub fn disarm(&self) {
        self.pid.set(None);
        #[cfg(windows)]
        drop(self.process.take());
    }
}

impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        let Some(pid) = self.pid.take() else {
            return;
        };
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(pid) {
            let _ = if self.kill_process_group {
                signal_group(pid, TerminationSignal::Sigkill)
            } else {
                signal_process(pid, TerminationSignal::Sigkill)
            };
        }
        #[cfg(not(unix))]
        let _ = pid;
        #[cfg(windows)]
        if let Some(process) = self.process.take() {
            // SAFETY: the owned handle still refers to the child opened at arming.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        }
        if let Some(watcher) = self.exit_watcher.take() {
            watcher.abort();
        }
    }
}

#[cfg(windows)]
fn open_process(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: OpenProcess returns either null or a new caller-owned handle.
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: the non-null handle is live and exclusively owned.
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::{process::Stdio, time::Duration};
    use tokio::{process::Command, time::timeout};

    const LIMIT: Duration = Duration::from_secs(5);

    #[cfg(unix)]
    #[tokio::test]
    async fn drop_on_panic_kills_child_and_process_group() {
        use std::{os::unix::process::ExitStatusExt, panic::AssertUnwindSafe};
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

        let mut child = Command::new("sh")
            .args(["-c", "sleep 60 & printf 'ready\\n'; wait"])
            .process_group(0)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let guard = ChildKillGuard::new_process_group(pid);
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        timeout(LIMIT, stdout.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(line, "ready\n");
        let panic = std::panic::catch_unwind(AssertUnwindSafe(move || {
            let _guard = guard;
            panic!("synthetic reader panic");
        }));
        assert!(panic.is_err());

        let mut remainder = Vec::new();
        let closed = timeout(LIMIT, stdout.read_to_end(&mut remainder)).await;
        if closed.is_err() {
            let _ = signal_group(i32::try_from(pid).unwrap(), TerminationSignal::Sigkill);
        }
        closed.expect("the descendant must release stdout").unwrap();
        let status = timeout(LIMIT, child.wait()).await.unwrap().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    #[tokio::test]
    async fn armed_drop_kills_the_child_and_aborts_the_watcher() {
        #[cfg(unix)]
        let mut command = Command::new("sleep");
        #[cfg(unix)]
        command.arg("60");
        #[cfg(windows)]
        let mut command = Command::new("cmd.exe");
        #[cfg(windows)]
        command.args(["/D", "/Q", "/K"]);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let watcher = tokio::spawn(std::future::pending::<()>());
        let guard = ChildKillGuard::new_process(child.id().unwrap())
            .with_exit_watcher(watcher.abort_handle());
        drop(guard);
        assert!(
            !timeout(LIMIT, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        assert!(
            timeout(LIMIT, watcher)
                .await
                .unwrap()
                .unwrap_err()
                .is_cancelled()
        );
    }

    #[tokio::test]
    async fn observed_exit_disarms_the_guard_without_aborting_the_watcher() {
        #[cfg(unix)]
        let mut command = Command::new("sh");
        #[cfg(unix)]
        command.args(["-c", "exit 0"]);
        #[cfg(windows)]
        let mut command = Command::new("cmd.exe");
        #[cfg(windows)]
        command.args(["/D", "/C", "exit 0"]);
        let mut child = command.kill_on_drop(true).spawn().unwrap();
        let (ready, finish) = tokio::sync::oneshot::channel();
        let watcher = tokio::spawn(finish);
        let guard = ChildKillGuard::new_process(child.id().unwrap())
            .with_exit_watcher(watcher.abort_handle());
        let status = timeout(LIMIT, child.wait()).await.unwrap().unwrap();
        guard.disarm();
        assert!(status.success());
        assert!(guard.pid.get().is_none());
        drop(guard);
        ready.send(()).unwrap();
        timeout(LIMIT, watcher).await.unwrap().unwrap().unwrap();
    }
}
