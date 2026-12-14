use std::cell::Cell;
use std::rc::{Rc, Weak};

use super::process_control::{TerminationSignal, signal_group};

#[must_use]
pub struct ChildKillGuard {
    armed: Rc<Cell<Option<u32>>>,
}

pub struct ChildKillDisarm(Weak<Cell<Option<u32>>>);

impl ChildKillDisarm {
    pub fn disarm(&self) {
        if let Some(armed) = self.0.upgrade() {
            armed.set(None);
        }
    }
}

impl ChildKillGuard {
    pub fn new_process_group(pid: u32) -> Self {
        Self {
            armed: Rc::new(Cell::new(Some(pid))),
        }
    }

    pub fn disarm_handle(&self) -> ChildKillDisarm {
        ChildKillDisarm(Rc::downgrade(&self.armed))
    }

    pub fn disarm(&self) {
        self.armed.set(None);
    }
}

impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.armed.take()
            && let Ok(pid) = i32::try_from(pid)
        {
            let _ = signal_group(pid, TerminationSignal::Sigkill);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{panic::AssertUnwindSafe, process::Stdio, time::Duration};
    use tokio::{process::Command, sync::oneshot, task::LocalSet, time::timeout};

    const LIMIT: Duration = Duration::from_secs(5);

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
                let mut command = Command::new("sleep");
                command.arg("60");
                let mut child = command
                    .process_group(0)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                let stdin = child.stdin.take();
                let guard = ChildKillGuard::new_process_group(child.id().unwrap());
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
                {
                    use std::os::unix::process::ExitStatusExt;
                    assert_eq!(status.signal(), Some(libc::SIGKILL));
                }
            })
            .await;
    }

    #[tokio::test]
    async fn reaper_disarms_before_a_later_reader_panic() {
        LocalSet::new()
            .run_until(async {
                let mut command = Command::new("sh");
                command.args(["-c", "exit 0"]);
                let mut child = command.process_group(0).kill_on_drop(true).spawn().unwrap();
                let guard = ChildKillGuard::new_process_group(child.id().unwrap());
                let disarm = guard.disarm_handle();
                let reaper = tokio::task::spawn_local(async move {
                    let status = child.wait().await.unwrap();
                    disarm.disarm();
                    status
                });

                assert!(timeout(LIMIT, reaper).await.unwrap().unwrap().success());
                assert!(guard.armed.get().is_none());
                panic_while_reading(guard);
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
