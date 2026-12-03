use tokio::process::Command;

use crate::child_test::CHILD_TEST_BUDGET;

pub async fn assert_signal_shutdown(binary: &str, role: &str) {
    let root = tempfile::tempdir().unwrap();
    let output = tokio::time::timeout(
        CHILD_TEST_BUDGET,
        Command::new("bun")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/shutdown-process.ts"
            ))
            .args([binary, role])
            .arg(root.path())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("the signal fixture completed")
    .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
