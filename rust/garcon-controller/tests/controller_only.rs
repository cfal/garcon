use std::process::Command;

#[path = "controller_only/cli_runtime_startup.rs"]
mod cli_runtime_startup;

#[test]
fn controller_only_binary_serves_its_workspace_without_starting_an_executor() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/controller-only.ts"
        ))
        .arg(env!("CARGO_BIN_EXE_garcon-controller"))
        .arg(root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
