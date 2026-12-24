use std::path::{Path, PathBuf};

pub(crate) fn binary() -> PathBuf {
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../integration-tests/node_modules/.bin/codex");
    assert!(
        binary.is_file(),
        "pinned Codex CLI not found: run bun install --cwd integration-tests --frozen-lockfile"
    );
    binary
}
