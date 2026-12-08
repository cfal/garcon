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

/// Bounds killing and reaping a child that failed, before its output is read.
const REAP_BUDGET: Duration = Duration::from_secs(5);

/// Runs `command`, a re-execution of this test binary, and returns its output.
///
/// The child writes to files rather than pipes, so one that exceeds the budget
/// is killed and reported with everything it printed. The budget is a real
/// timer: under paused time it would expire while the child runs.
pub async fn run_child_test(command: Command) -> Output {
    run_child_test_within(command, CHILD_TEST_BUDGET).await
}

/// Runs an exact-name child test that must pass. A missing filter match exits
/// successfully in libtest, but does not count as a passing test.
pub async fn run_passing_child_test(command: Command) -> Output {
    let output = run_child_test(command).await;
    assert_one_passing_test(&output);
    output
}

/// Asserts that `output`, from an exact-name child test, reports exactly one
/// passing test. A selector that matches no test exits successfully in libtest.
pub fn assert_one_passing_test(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let summary = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with("test result: "));
    assert!(
        output.status.success()
            && summary.is_some_and(
                |line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")
            ),
        "expected exactly one passing child test ({})\nchild stdout:\n{stdout}\nchild stderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
}

#[cfg(target_os = "linux")]
const FILE_SIZE_LIMIT_TEST_DIR: &str = "GARCON_FILE_SIZE_LIMIT_TEST_DIR";

#[cfg(target_os = "linux")]
pub fn file_size_limited_test_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(FILE_SIZE_LIMIT_TEST_DIR).map(Into::into)
}

/// Runs one Linux test with file growth forbidden but open, sync and rename available.
#[cfg(target_os = "linux")]
pub async fn run_file_size_limited_test(name: &str, directory: &std::path::Path) {
    let mut child = Command::new("/bin/sh");
    child
        .args([
            "-ec",
            "trap '' XFSZ; ulimit -S -f 0; exec \"$@\"",
            "garcon-file-size-limit-test",
        ])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(FILE_SIZE_LIMIT_TEST_DIR, directory)
        .kill_on_drop(true);
    // Regular-file captures would hit the child's limit too.
    let output = timeout(CHILD_TEST_BUDGET, child.output())
        .await
        .expect("the file-size-limited child finishes")
        .expect("the file-size-limited child starts");
    assert_one_passing_test(&output);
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
    let failure = match timeout(budget, child.wait()).await {
        Ok(Ok(status)) => Ok(status),
        Ok(Err(error)) => Err(format!("could not wait for the child test: {error}")),
        Err(_) => Err(format!(
            "the child test launched at {launched_at:?} exceeded {budget:?} after {:?}",
            started.elapsed()
        )),
    };
    // A child that still holds its output files must be gone before they are read.
    let reaped = match failure {
        Ok(_) => String::new(),
        Err(_) => match timeout(REAP_BUDGET, child.kill()).await {
            Ok(Ok(())) => "; killed and reaped".to_owned(),
            Ok(Err(error)) => format!("; could not kill it: {error}"),
            Err(_) => format!("; not reaped within {REAP_BUDGET:?}"),
        },
    };
    let stdout = fs::read(&stdout_path).expect("the child's stdout");
    let stderr = fs::read(&stderr_path).expect("the child's stderr");
    let status = failure.unwrap_or_else(|reason| {
        panic!(
            "{reason}{reaped}\nchild stdout:\n{}\nchild stderr:\n{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )
    });
    Output {
        status,
        stdout,
        stderr,
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use tokio::{io::AsyncReadExt, net::TcpListener};

    use super::*;

    const CHILD: &str = "GARCON_CASES_CHILD_TEST";
    const ADDRESS: &str = "GARCON_CASES_CHILD_TEST_ADDRESS";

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
                // The parent sees this connection close only when the process ends.
                let _held = std::net::TcpStream::connect(std::env::var(ADDRESS).unwrap()).unwrap();
                std::thread::sleep(Duration::from_secs(30));
            }
            _ => {}
        }
    }

    #[tokio::test]
    async fn returns_what_a_finished_child_printed() {
        let output = run_passing_child_test(child("exit")).await;
        assert!(String::from_utf8_lossy(&output.stdout).contains("synthetic stdout"));
        assert!(String::from_utf8_lossy(&output.stderr).contains("synthetic stderr"));
    }

    #[tokio::test]
    async fn kills_a_child_over_its_budget_and_reports_what_it_printed() {
        // A cold first start of this binary, slow on Windows, counts against the full budget here.
        assert!(run_child_test(child("exit")).await.status.success());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut stalled = child("stall");
        stalled.env(ADDRESS, listener.local_addr().unwrap().to_string());
        let stalled = tokio::spawn(run_child_test_within(stalled, Duration::from_secs(3)));
        let (mut held, _) = timeout(CHILD_TEST_BUDGET, listener.accept())
            .await
            .expect("the stalled child connects")
            .unwrap();
        let panic = stalled.await.unwrap_err().into_panic();
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(message.contains("exceeded 3s"), "{message}");
        assert!(message.contains("killed and reaped"), "{message}");
        assert!(
            message.contains("synthetic progress before the stall"),
            "{message}"
        );
        let mut byte = [0; 1];
        let closed = timeout(REAP_BUDGET, held.read(&mut byte))
            .await
            .expect("the stalled child outlived the helper");
        assert!(
            matches!(closed, Ok(0))
                || closed
                    .as_ref()
                    .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionReset),
            "{closed:?}"
        );
    }
}
