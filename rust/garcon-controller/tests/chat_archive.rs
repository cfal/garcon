use std::process::Command;

#[test]
fn publishes_archive_invalidations_after_save_and_only_on_change() {
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/chat-archive-publication.ts"
        ))
        .arg(env!("CARGO_BIN_EXE_garcon-controller"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
