use std::future::Future;
use std::process::Command;

use garcon_base::log::LOG_LEVEL_VARIABLE;
use garcon_base::panic_containment::install_panic_hook;

const CHILD: &str = "GARCON_HTTP_PANIC_CHILD";

pub(crate) fn stderr_of(test: &str) -> Option<String> {
    if std::env::var_os(CHILD).is_some() {
        install_panic_hook();
        return None;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .env(LOG_LEVEL_VARIABLE, "error")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success() && stdout.contains(" 1 passed"),
        "{stdout}{stderr}"
    );
    Some(stderr)
}

pub(crate) fn report(message: &str, summary: &str) -> String {
    format!("{message} {{\"error\":\"{summary}\",")
}

pub(crate) fn backtraces(stderr: &str) -> usize {
    stderr.matches("\"backtrace\":").count()
}

pub(crate) fn run_local<F: Future>(future: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, future)
}
