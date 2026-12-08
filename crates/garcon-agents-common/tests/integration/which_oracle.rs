//! Path spelling and permission cases on a synthetic Unix PATH.

#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use garcon_agents_common::which::{which, which_in};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    label: String,
    name: String,
    path: Option<String>,
    cwd: String,
    // A directory the case holds at mode 0000 while it runs.
    #[serde(default)]
    hold_directory: Option<String>,
    expected: Option<String>,
}

// Restores the directory's mode even when the case's assertion fails.
struct Unsearchable<'a>(&'a Path);

impl<'a> Unsearchable<'a> {
    fn new(directory: &'a Path) -> Self {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o000))
            .expect("the directory mode");
        Self(directory)
    }
}

impl Drop for Unsearchable<'_> {
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn which_respects_path_spelling_and_permissions() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let root = directory.path().to_str().unwrap();
    let has_fifo = make_layout(directory.path());
    let mut count = 0;
    for line in include_str!("../cases/which/matrix.jsonl").lines() {
        let case: Case = garcon_js::json::from_str(line).unwrap();
        if case.label == "fifo" && !has_fifo {
            continue;
        }
        count += 1;
        let expand = |value: &str| {
            value
                .replace("@ROOT@", root)
                .replace("@RELATIVE_ROOT@", &root[1..])
        };
        let hold_directory = case
            .hold_directory
            .as_deref()
            .map(expand)
            .map(PathBuf::from);
        let _hold = hold_directory.as_deref().map(Unsearchable::new);
        let actual = which_in(
            OsStr::new(&expand(&case.name)),
            case.path.as_deref().map(expand).as_deref().map(OsStr::new),
            Path::new(&expand(&case.cwd)),
        );
        // The three absolute leading-slash cases record the native spelling:
        // which_in strips one leading slash, resolving to the same file.
        let expected = case.expected.as_deref().map(expand);
        assert_eq!(
            actual.as_deref().map(Path::as_os_str),
            expected.as_deref().map(OsStr::new),
            "{}",
            case.label
        );
    }
    assert_eq!(count, 111 + usize::from(has_fifo));
}

fn make_layout(root: &Path) -> bool {
    use std::os::unix::fs::symlink;

    for directory in ["a/sub", "b", "cwd", "space dir", "locked"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    let executable = |name: &str, mode| {
        let file = root.join(name);
        fs::write(&file, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    };
    for name in [
        "a/tool",
        "a/onlya",
        "b/tool",
        "b/onlyb",
        "b/both",
        "cwd/tool",
        "cwd/cwdexec",
        "a/sub/tool",
        "space dir/with space",
        "space dir/line1\nline2",
        "space dir/\u{fc}n\u{ef}c\u{f6}d\u{e9}",
        "a/a\\tool",
        "a/ leading",
        "a/TOOL",
        "locked/tool",
    ] {
        executable(name, 0o755);
    }
    for (name, mode) in [
        ("a/noexec", 0o644),
        ("a/both", 0o600),
        ("a/tool.exe", 0o644),
    ] {
        executable(name, mode);
    }
    for octal in [
        "010", "001", "011", "110", "101", "111", "711", "700", "400", "444", "644", "750", "751",
        "550", "510", "000", "4755", "2755", "1777", "100",
    ] {
        executable(
            &format!("a/m{octal}"),
            u32::from_str_radix(octal, 8).unwrap(),
        );
    }
    for (target, name) in [
        ("a/tool", "a/link"),
        ("a/missing-target", "a/broken"),
        ("a/loop", "a/loop"),
        ("a", "linked"),
    ] {
        symlink(root.join(target), root.join(name)).unwrap();
    }
    Command::new("mkfifo")
        .arg(root.join("a/fifo"))
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn finds_a_shell_on_the_live_path() {
    let shell = which(OsStr::new("sh")).expect("sh is on the PATH of a test machine");
    let metadata = fs::metadata(&shell).expect("the shell exists");
    assert!(metadata.is_file() && metadata.mode() & 0o100 != 0);
}
