//! Launch diagnostic cases on a synthetic Unix PATH.

#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Stdio},
};

use garcon_agents_common::spawn_failure::spawn_failure_in;
use garcon_base::errors::{ErrorInput, has_node_error_code};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    label: String,
    name: String,
    cwd: String,
    expected: Option<Reply>,
}

#[derive(Deserialize)]
struct Reply {
    code: String,
    message: String,
}

#[test]
fn launch_failures_keep_the_expected_code_and_message() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    make_layout(root);
    let path = env::join_paths([root.join("a"), root.join("b")]).unwrap();
    let expand = |value: &str| value.replace("@ROOT@", root.to_str().unwrap());
    let mut count = 0;
    for line in include_str!("../cases/spawn-failure/matrix.jsonl").lines() {
        let Case {
            label,
            name,
            cwd,
            expected,
        } = garcon_js::json::from_str(line).unwrap();
        let name = expand(&name);
        let result = Command::new(&name)
            .current_dir(expand(&cwd))
            .env("PATH", &path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match expected {
            None => assert!(result.unwrap().success(), "{label}"),
            Some(expected) => {
                let error = spawn_failure_in(&name, Some(&path), result.expect_err(&label));
                assert!(
                    has_node_error_code(ErrorInput::Error(&error), &expected.code),
                    "{label}: expected {}, got {error:?}",
                    expected.code,
                );
                assert_eq!(error.to_string(), expand(&expected.message), "{label}");
            }
        }
        count += 1;
    }
    assert_eq!(count, 27);
}

fn make_layout(root: &Path) {
    for directory in ["a/sub", "b", "cwd"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    for (file, mode) in [("a/tool", 0o755), ("b/tool", 0o755), ("a/noexec", 0o644)] {
        let file = root.join(file);
        fs::write(&file, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
    }
    symlink(root.join("a/missing-target"), root.join("a/broken")).unwrap();
    symlink(root.join("a/tool"), root.join("a/link")).unwrap();
    fs::write(root.join("not-a-directory"), "file").unwrap();
}
