//! Re-runs one test of the current test binary in a child process.

use std::{
    fs::{self, File},
    process::Output,
    time::{Duration, Instant, SystemTime},
};

use tokio::{process::Command, time::timeout};

/// Bounds the whole child, from process start to exit. Starting a test binary
/// can take many seconds on Windows, and the child's own waits come on top, so
/// this is longer than any wait a test makes inside the child.
pub const CHILD_TEST_BUDGET: Duration = Duration::from_secs(60);

/// Runs `command`, a re-execution of this test binary, and returns its output.
///
/// The child writes to files rather than pipes, so one that exceeds the budget
/// is killed and reported with everything it printed. The budget is a real
/// timer: under paused time it would expire while the child runs.
pub async fn run_child_test(command: Command) -> Output {
    run_child_test_within(command, CHILD_TEST_BUDGET).await
}

async fn run_child_test_within(mut command: Command, budget: Duration) -> Output {
    let capture = tempfile::tempdir().expect("a directory for the child's output");
    let stdout_path = capture.path().join("stdout");
    let stderr_path = capture.path().join("stderr");
    let launched_at = SystemTime::now();
    let started = Instant::now();
    let mut child = command
        .stdout(File::create(&stdout_path).expect("the child's stdout file"))
        .stderr(File::create(&stderr_path).expect("the child's stderr file"))
        .kill_on_drop(true)
        .spawn()
        .expect("the child test process starts");
    let waited = timeout(budget, child.wait()).await;
    let kill_error = if waited.is_err() {
        child.start_kill().err()
    } else {
        None
    };
    let stdout = fs::read(&stdout_path).expect("the child's stdout");
    let stderr = fs::read(&stderr_path).expect("the child's stderr");
    let printed = || {
        format!(
            "child stdout:\n{}\nchild stderr:\n{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )
    };
    let status = match waited {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => panic!("could not wait for the child test: {error}\n{}", printed()),
        Err(_) => panic!(
            "the child test launched at {launched_at:?} exceeded {budget:?} after {:?} (kill error: {kill_error:?})\n{}",
            started.elapsed(),
            printed()
        ),
    };
    Output {
        status,
        stdout,
        stderr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "GARCON_CASES_CHILD_TEST";

    fn child(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "child_test::tests::child_process", "--nocapture"])
            .env(CHILD, mode);
        command
    }

    #[test]
    fn child_process() {
        match std::env::var(CHILD).as_deref() {
            Ok("exit") => {
                println!("synthetic stdout");
                eprintln!("synthetic stderr");
            }
            Ok("stall") => {
                eprintln!("synthetic progress before the stall");
                std::thread::sleep(Duration::from_secs(30));
            }
            _ => {}
        }
    }

    #[tokio::test]
    async fn returns_what_a_finished_child_printed() {
        let output = run_child_test(child("exit")).await;
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("synthetic stdout"));
        assert!(String::from_utf8_lossy(&output.stderr).contains("synthetic stderr"));
    }

    #[tokio::test]
    async fn kills_a_child_over_its_budget_and_reports_what_it_printed() {
        let budget = Duration::from_secs(2);
        let stalled = tokio::spawn(run_child_test_within(child("stall"), budget));
        let panic = stalled.await.unwrap_err().into_panic();
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(message.contains("exceeded 2s"), "{message}");
        assert!(
            message.contains("synthetic progress before the stall"),
            "{message}"
        );
    }
}
