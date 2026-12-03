use std::process::Command;

#[test]
fn publishes_tag_and_parent_invalidations_only_after_a_changed_save() {
    let output = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/chat-metadata-publication.ts"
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
