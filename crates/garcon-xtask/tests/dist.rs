use std::process::Command;

#[test]
fn rejects_missing_and_unknown_tasks() {
    for args in [vec![], vec!["build"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_garcon-xtask"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("cargo xtask dist aarch64-musl --executor-only")
        );
    }
}

#[cfg(unix)]
#[test]
fn dist_forwards_arguments_from_the_workspace_and_propagates_failure() {
    use std::path::Path;

    let dir = tempfile::tempdir().unwrap();
    let bash = dir.path().join("bash");
    garcon_cases::fixtures::write_executable(
        &bash,
        "#!/bin/sh\npwd\nprintf '%s\\n' \"$@\"\nexit \"${RESULT}\"\n",
        0o755,
    )
    .unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    for (args, code) in [
        (&[][..], "0"),
        (&["glibc"][..], "0"),
        (&["musl", "--executor-only"][..], "1"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_garcon-xtask"))
            .current_dir(dir.path())
            .env("PATH", dir.path())
            .env("RESULT", code)
            .arg("dist")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), code == "0");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let mut lines = stdout.lines();
        assert_eq!(lines.next(), root.to_str());
        assert_eq!(lines.next(), Some("scripts/build-linux.sh"));
        assert!(lines.eq(args.iter().copied()));
    }
}

#[cfg(unix)]
#[test]
fn windows_dist_bypasses_the_bash_stub_on_path() {
    let dir = tempfile::tempdir().unwrap();
    let git_bash = dir.path().join("Git Bash.exe");
    garcon_cases::fixtures::write_executable(
        &dir.path().join("bash"),
        "#!/bin/sh\nexit 99\n",
        0o755,
    )
    .unwrap();
    garcon_cases::fixtures::write_executable(
        &git_bash,
        "#!/bin/sh\nprintf '%s\\n' \"$@\"\n",
        0o755,
    )
    .unwrap();
    let dist = |bash: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_garcon-xtask"))
            .env("PATH", dir.path())
            .env("GARCON_XTASK_BASH", bash)
            .args(["dist", "windows-x64"])
            .output()
            .unwrap()
    };
    let output = dist(&git_bash);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"scripts/build-windows.sh\nwindows-x64\n");
    let relative = dist(std::path::Path::new("bash"));
    assert!(String::from_utf8_lossy(&relative.stderr).contains("absolute path"));
}
