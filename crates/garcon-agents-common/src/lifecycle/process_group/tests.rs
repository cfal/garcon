use std::{os::unix::process::ExitStatusExt, process::Stdio, time::Duration};

use nix::unistd::Pid;
use tokio::time::timeout;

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
