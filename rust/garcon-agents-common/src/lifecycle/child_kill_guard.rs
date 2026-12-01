use std::cell::Cell;
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::rc::{Rc, Weak};

use tokio::task::AbortHandle;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

#[cfg(unix)]
use super::process_control::{TerminationSignal, signal_group, signal_process};

/// Kills an abandoned child without replacing the owner's exit observation.
/// Disarm in the poll that observes the exit, before invoking any callbacks.
/// Do not drop an armed guard as part of a cooperative close.
#[must_use]
pub struct ChildKillGuard {
    armed: Rc<ArmedChild>,
    #[cfg(unix)]
    kill_process_group: bool,
    auxiliary_task: Option<AbortHandle>,
}

struct ArmedChild {
    pid: Cell<Option<u32>>,
    #[cfg(windows)]
    process: Cell<Option<OwnedHandle>>,
}

impl ArmedChild {
    fn disarm(&self) {
        self.pid.set(None);
        #[cfg(windows)]
        drop(self.process.take());
    }
}

/// Lets the reaper disarm the guard without keeping it alive.
pub struct ChildKillDisarm(Weak<ArmedChild>);

impl ChildKillDisarm {
    /// Call in the poll that observes exit, before notifications or another await.
    pub fn disarm(&self) {
        if let Some(armed) = self.0.upgrade() {
            armed.disarm();
        }
    }
}

impl ChildKillGuard {
    /// On Windows, arm immediately after spawn, before any await or reaping:
    /// the guard opens the process by PID.
    pub fn new_process(pid: u32) -> Self {
        Self::new(pid, false)
    }

    /// On Unix, the child must lead its own process group or session: a group
    /// signal to a non-leader's PID does not kill the child.
    /// On Windows, the same arming requirement as [`Self::new_process`] applies.
    pub fn new_process_group(pid: u32) -> Self {
        Self::new(pid, true)
    }

    fn new(pid: u32, kill_process_group: bool) -> Self {
        #[cfg(not(unix))]
        let _ = kill_process_group;
        Self {
            armed: Rc::new(ArmedChild {
                pid: Cell::new(Some(pid)),
                #[cfg(windows)]
                process: Cell::new(open_process(pid)),
            }),
            #[cfg(unix)]
            kill_process_group,
            auxiliary_task: None,
        }
    }

    /// Aborts an auxiliary task after signaling on armed drop. Never pass the
    /// task that owns and reaps the child: it must still confirm the exit.
    pub fn abort_on_kill(mut self, handle: AbortHandle) -> Self {
        self.auxiliary_task = Some(handle);
        self
    }

    pub fn disarm_handle(&self) -> ChildKillDisarm {
        ChildKillDisarm(Rc::downgrade(&self.armed))
    }

    /// Disarms the guard when the caller observes the child's exit.
    pub fn disarm(&self) {
        self.armed.disarm();
    }
}

impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        let Some(pid) = self.armed.pid.take() else {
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
        if let Some(process) = self.armed.process.take() {
            // SAFETY: the owned handle still refers to the child opened at arming.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        }
        if let Some(task) = self.auxiliary_task.take() {
            task.abort();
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
    use std::{panic::AssertUnwindSafe, process::Stdio, time::Duration};
    use tokio::{process::Command, sync::oneshot, task::LocalSet, time::timeout};

    const LIMIT: Duration = Duration::from_secs(5);

    #[cfg(unix)]
    #[tokio::test]
    async fn drop_on_panic_kills_child_and_process_group() {
        use std::os::unix::process::ExitStatusExt;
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
    async fn reader_panic_kills_the_child_without_aborting_the_reaper() {
        LocalSet::new()
            .run_until(async {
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
                let stdin = child.stdin.take();
                let auxiliary = tokio::spawn(std::future::pending::<()>());
                let guard = ChildKillGuard::new_process(child.id().unwrap())
                    .abort_on_kill(auxiliary.abort_handle());
                let disarm = guard.disarm_handle();
                let (reaping, started) = oneshot::channel();
                let reaper = tokio::task::spawn_local(async move {
                    reaping.send(()).unwrap();
                    let status = child.wait().await.unwrap();
                    disarm.disarm();
                    status
                });
                timeout(LIMIT, started).await.unwrap().unwrap();
                assert!(!reaper.is_finished());
                panic_while_reading(guard);

                let status = timeout(LIMIT, reaper).await.unwrap().unwrap();
                drop(stdin);
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    assert_eq!(status.signal(), Some(libc::SIGKILL));
                }
                #[cfg(windows)]
                assert_eq!(status.code(), Some(1));
                assert!(
                    timeout(LIMIT, auxiliary)
                        .await
                        .unwrap()
                        .unwrap_err()
                        .is_cancelled()
                );
            })
            .await;
    }

    #[tokio::test]
    async fn reaper_disarms_before_a_later_reader_panic() {
        LocalSet::new()
            .run_until(async {
                #[cfg(unix)]
                let mut command = Command::new("sh");
                #[cfg(unix)]
                command.args(["-c", "exit 0"]);
                #[cfg(windows)]
                let mut command = Command::new("cmd.exe");
                #[cfg(windows)]
                command.args(["/D", "/C", "exit 0"]);
                let mut child = command.kill_on_drop(true).spawn().unwrap();
                let (ready, finish) = oneshot::channel();
                let auxiliary = tokio::spawn(finish);
                let guard = ChildKillGuard::new_process(child.id().unwrap())
                    .abort_on_kill(auxiliary.abort_handle());
                let disarm = guard.disarm_handle();
                let reaper = tokio::task::spawn_local(async move {
                    let status = child.wait().await.unwrap();
                    disarm.disarm();
                    status
                });

                assert!(timeout(LIMIT, reaper).await.unwrap().unwrap().success());
                assert!(guard.armed.pid.get().is_none());
                panic_while_reading(guard);
                ready.send(()).unwrap();
                timeout(LIMIT, auxiliary).await.unwrap().unwrap().unwrap();
            })
            .await;
    }

    fn panic_while_reading(guard: ChildKillGuard) {
        assert!(
            std::panic::catch_unwind(AssertUnwindSafe(move || {
                let _guard = guard;
                panic!("synthetic reader panic");
            }))
            .is_err()
        );
    }
}
