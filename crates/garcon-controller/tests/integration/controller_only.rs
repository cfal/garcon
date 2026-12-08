use std::process::Command;

#[path = "controller_only/cli_runtime_startup.rs"]
mod cli_runtime_startup;

#[test]
fn controller_only_binary_serves_its_workspace_without_starting_an_executor() {
    run_controller_fixture(&[]);
}

#[cfg(unix)]
#[tokio::test]
async fn hangup_and_quit_shut_down_the_controller_and_release_its_workspace() {
    garcon_cases::shutdown_process::assert_signal_shutdown(
        env!("CARGO_BIN_EXE_garcon-controller"),
        "controller",
    )
    .await;
}

#[cfg(unix)]
#[test]
fn returns_nonzero_when_shutdown_cannot_flush_the_registry() {
    run_controller_fixture(&["fail-shutdown"]);
}

fn run_controller_fixture(args: &[&str]) {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/controller-only.ts"
        ))
        .arg(env!("CARGO_BIN_EXE_garcon-controller"))
        .arg(root.path())
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
