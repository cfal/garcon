use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use nix::{
    errno::Errno,
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use tokio::time::{Instant, sleep};

const SETTLE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug)]
pub enum GrandchildTerm {
    Default,
    Ignore,
}

/// A background `sleep 30` that a fixture leader starts in its own process
/// group and records, so a test can assert that cleanup reached it.
pub struct OwnedGrandchild {
    directory: tempfile::TempDir,
}

impl Default for OwnedGrandchild {
    fn default() -> Self {
        Self {
            directory: tempfile::tempdir().unwrap(),
        }
    }
}

impl OwnedGrandchild {
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    fn pid_file(&self) -> PathBuf {
        self.directory.path().join("grandchild.pid")
    }

    /// Shell source for a leader that starts and records the grandchild,
    /// then runs `then`. The grandchild inherits the leader's standard streams.
    pub fn script(&self, term: GrandchildTerm, then: &str) -> String {
        let start = match term {
            GrandchildTerm::Default => "sleep 30 &",
            GrandchildTerm::Ignore => "(trap '' TERM; exec sleep 30) &",
        };
        let pid_file = self.pid_file();
        let pid_file = pid_file.to_str().unwrap().replace('\'', r"'\''");
        format!("{start}\nprintf '%s\\n' \"$!\" > '{pid_file}'\n{then}\n")
    }

    /// Waits until the leader has recorded the grandchild.
    pub async fn pid(&self) -> i32 {
        let deadline = Instant::now() + SETTLE;
        loop {
            if let Ok(text) = std::fs::read_to_string(self.pid_file())
                && let Some(pid) = text.strip_suffix('\n')
            {
                return pid.parse().unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "the fixture leader never recorded its grandchild"
            );
            sleep(POLL).await;
        }
    }

    /// Asserts that the grandchild exits; a zombie awaiting its reaper has exited.
    pub async fn assert_gone(&self) {
        let pid = self.pid().await;
        let deadline = Instant::now() + SETTLE;
        while !exited(pid) {
            if Instant::now() >= deadline {
                let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
                panic!("grandchild {pid} outlived its owner");
            }
            sleep(POLL).await;
        }
    }

    pub async fn assert_running(&self) {
        let pid = self.pid().await;
        assert!(!exited(pid), "grandchild {pid} exited early");
    }
}

fn exited(pid: i32) -> bool {
    if kill(Pid::from_raw(pid), None::<Signal>) == Err(Errno::ESRCH) {
        return true;
    }
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, fields)| fields.starts_with('Z'))
    })
}
