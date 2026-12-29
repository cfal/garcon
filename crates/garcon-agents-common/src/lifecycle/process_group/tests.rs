use std::{os::unix::process::ExitStatusExt, process::Stdio, time::Duration};

#[cfg(target_os = "linux")]
use garcon_cases::fixtures::write_executable;
use nix::unistd::Pid;
#[cfg(target_os = "linux")]
use nix::{errno::Errno, sys::signal::kill};
#[cfg(target_os = "linux")]
use tokio::time::Instant;
use tokio::time::{sleep, timeout};

use super::*;
use crate::test_support::{GrandchildTerm, OwnedGrandchild};

const LIMIT: Duration = Duration::from_secs(10);

async fn leader(
    grandchild: &OwnedGrandchild,
    term: GrandchildTerm,
    then: &str,
) -> ProcessGroupChild {
    let path = std::env::var_os("PATH");
    ProcessGroupChild::spawn_with_child_path("sh", path.as_deref(), |command| {
        command
            .args(["-c", &grandchild.script(term, then)])
            .envs(std::env::vars_os())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_child_path_launch_leads_its_own_session() {
    let grandchild = OwnedGrandchild::default();
    let mut child = leader(&grandchild, GrandchildTerm::Default, "exec sleep 30").await;
    let pid = Pid::from_raw(i32::try_from(child.pid()).unwrap());
    assert_eq!(nix::unistd::getsid(Some(pid)), Ok(pid));
    assert_eq!(nix::unistd::getpgid(Some(pid)), Ok(pid));
    let grandchild_pid = Pid::from_raw(grandchild.pid().await);
    assert_eq!(nix::unistd::getpgid(Some(grandchild_pid)), Ok(pid));
    child.signal_group(TerminationSignal::Sigterm).unwrap();
    let status = timeout(LIMIT, child.reap(warn_sweep_failure))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.signal(), Some(libc::SIGTERM));
    grandchild.assert_gone().await;
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[tokio::test]
async fn a_child_path_launch_keeps_the_strict_exec_check() {
    let directory = tempfile::tempdir().unwrap();
    let tool = directory.path().join("shebangless-tool");
    garcon_cases::fixtures::write_executable(&tool, b"/usr/bin/touch marker\n", 0o755).unwrap();
    let error = ProcessGroupChild::spawn_with_child_path(
        "shebangless-tool",
        Some(directory.path().as_os_str()),
        |command| {
            command.current_dir(directory.path());
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.raw_os_error(), Some(libc::ENOEXEC));
    assert!(!directory.path().join("marker").exists());
}

#[tokio::test]
async fn the_leader_exit_sweeps_a_term_ignoring_grandchild() {
    let grandchild = OwnedGrandchild::default();
    let mut child = leader(&grandchild, GrandchildTerm::Ignore, "exit 3").await;
    let status = timeout(LIMIT, child.reap(warn_sweep_failure))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.code(), Some(3));
    grandchild.assert_gone().await;
}

#[tokio::test]
async fn dropping_an_unreaped_leader_kills_its_group() {
    let grandchild = OwnedGrandchild::default();
    let child = leader(&grandchild, GrandchildTerm::Ignore, "exec sleep 30").await;
    grandchild.assert_running().await;
    drop(child);
    grandchild.assert_gone().await;
}

#[tokio::test]
async fn output_completes_while_a_grandchild_holds_the_pipes() {
    let grandchild = OwnedGrandchild::default();
    let child = leader(
        &grandchild,
        GrandchildTerm::Ignore,
        "printf out; printf err >&2; exit 4",
    )
    .await;
    let output = timeout(LIMIT, child.wait_with_output(warn_sweep_failure))
        .await
        .expect("a grandchild kept the output open")
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(output.stdout, b"out");
    assert_eq!(output.stderr, b"err");
    grandchild.assert_gone().await;
}

#[tokio::test]
async fn cancelling_output_collection_kills_the_group() {
    let grandchild = OwnedGrandchild::default();
    let child = leader(&grandchild, GrandchildTerm::Ignore, "exec sleep 30").await;
    grandchild.assert_running().await;
    let collected = timeout(
        Duration::from_millis(200),
        child.wait_with_output(warn_sweep_failure),
    )
    .await;
    assert!(collected.is_err());
    grandchild.assert_gone().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn output_timeout_kills_and_reaps_the_process_group() {
    let grandchild = OwnedGrandchild::default();
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("trap-term");
    let script = format!(
        "#!/bin/sh\ntrap 'printf trapped > \"$0.trapped\"' TERM\n{}",
        grandchild.script(GrandchildTerm::Ignore, "while :; do sleep 30 & wait; done")
    );
    write_executable(&binary, script.as_bytes(), 0o700).unwrap();
    let mut command = Command::new(&binary);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = ProcessGroupChild::spawn(command).await.unwrap();
    grandchild.assert_running().await;
    let leader_pid = child.pid() as i32;
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        child.wait_with_output_timeout(
            Duration::from_millis(100),
            Duration::from_millis(50),
            Duration::from_secs(1),
            warn_sweep_failure,
        ),
    )
    .await
    .expect("output timeout did not reap the process group")
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(binary.with_extension("trapped").exists());
    assert!(!std::path::Path::new(&format!("/proc/{leader_pid}/stat")).exists());
    grandchild.assert_gone().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dropping_output_timeout_kills_the_process_group() {
    let grandchild = OwnedGrandchild::default();
    let child = leader(&grandchild, GrandchildTerm::Ignore, "exec sleep 30").await;
    grandchild.assert_running().await;
    let mut output = Box::pin(child.wait_with_output_timeout(
        Duration::from_secs(30),
        Duration::from_millis(50),
        Duration::from_secs(1),
        warn_sweep_failure,
    ));
    assert!(futures::poll!(output.as_mut()).is_pending());
    drop(output);
    grandchild.assert_gone().await;
}

#[cfg(target_os = "linux")]
struct KillDetachedOnDrop(Option<i32>);

#[cfg(target_os = "linux")]
impl Drop for KillDetachedOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = process_control::signal_process(pid, TerminationSignal::Sigkill);
        }
    }
}

#[cfg(target_os = "linux")]
async fn detached_pid(path: &std::path::Path) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(pid) = text.strip_suffix('\n').and_then(|pid| pid.parse().ok())
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "detached process did not start");
        sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(target_os = "linux")]
async fn assert_process_gone(pid: i32) {
    let deadline = Instant::now() + Duration::from_millis(2500);
    loop {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => panic!("could not inspect process {pid}: {error}"),
            Ok(_) => {}
        }
        assert!(Instant::now() < deadline, "process {pid} was not reaped");
        sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(target_os = "linux")]
fn process_exited(pid: i32) -> bool {
    if kill(Pid::from_raw(pid), None) == Err(Errno::ESRCH) {
        return true;
    }
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
        Err(error) => panic!("could not inspect detached process {pid}: {error}"),
    };
    stat.rsplit_once(") ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        == Some("Z")
}

#[cfg(target_os = "linux")]
async fn assert_detached_exit(pid: i32) {
    let deadline = Instant::now() + Duration::from_millis(2500);
    while !process_exited(pid) {
        assert!(
            Instant::now() < deadline,
            "detached process {pid} did not exit"
        );
        sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn reaped_leader_disables_group_signaling_while_detached_pipes_are_bounded() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("detached-output");
    write_executable(
        &binary,
        br#"#!/bin/sh
setsid sh -c 'trap "" TERM; : > "$1.ready"; exec sleep 30' sh "$0" &
printf '%s\n' "$!" > "$0.child"
printf '%s\n' "$$" > "$0.leader"
while [ ! -f "$0.ready" ]; do sleep 0.01; done
printf '%s\n' 'detached output'
"#,
        0o700,
    )
    .unwrap();
    let mut command = Command::new(&binary);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = ProcessGroupChild::spawn(command).await.unwrap();
    let output = child.wait_with_output_timeout(
        Duration::from_millis(100),
        Duration::from_millis(50),
        Duration::from_millis(100),
        warn_sweep_failure,
    );
    tokio::pin!(output);
    let leader_pid = detached_pid(&binary.with_extension("leader")).await;
    let detached = detached_pid(&binary.with_extension("child")).await;
    let cleanup = KillDetachedOnDrop(Some(detached));
    let error = tokio::time::timeout(Duration::from_secs(5), output)
        .await
        .expect("detached output pipes were not bounded")
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert_process_gone(leader_pid).await;
    assert!(std::path::Path::new(&format!("/proc/{detached}/stat")).exists());
    drop(cleanup);
    assert_detached_exit(detached).await;
}
