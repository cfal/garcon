#![cfg(unix)]

use std::path::Path;
use std::time::Duration;

use garcon_agent_shell::{
    catalog::ShellFamily,
    process::{ShellProcessOptions, ShellProcessResult, ShellWorkingDirectory, execute_shell},
};
use garcon_base::errors::{ErrorInput, has_node_error_code};
use garcon_contract::{chat_types::CommandOutputChannel, command_output::CommandWorkingDirectory};
use garcon_interface::resources::ExecutorResult;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{fs, process::Command, time::timeout};
use tokio_util::sync::CancellationToken;

async fn run(
    directory: &Path,
    source: &str,
    signal: &CancellationToken,
) -> ExecutorResult<(ShellProcessResult, String, String)> {
    run_shell(directory, Path::new("/bin/sh"), source, signal).await
}

async fn run_shell(
    directory: &Path,
    executable: &Path,
    source: &str,
    signal: &CancellationToken,
) -> ExecutorResult<(ShellProcessResult, String, String)> {
    let root = directory.to_str().unwrap();
    let environment = IndexMap::from_iter([
        ("HOME".to_owned(), root.to_owned()),
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("TERM".to_owned(), "dumb".to_owned()),
    ]);
    let mut stdout = String::new();
    let mut stderr = String::new();
    let result = execute_shell(ShellProcessOptions {
        family: ShellFamily::Sh,
        executable,
        source,
        cwd: root,
        temporary_root: root,
        signal,
        environment: Some(&environment),
        output: &mut |channel, chunk| {
            match channel {
                CommandOutputChannel::Stdout => stdout.push_str(&chunk),
                CommandOutputChannel::Stderr => stderr.push_str(&chunk),
            }
            Ok(())
        },
    })
    .await?;
    Ok((result, stdout, stderr))
}

fn report(result: ShellProcessResult, stdout: String, stderr: String) -> Value {
    let cwd = match result.cwd {
        ShellWorkingDirectory::Outcome(value) => json!(value),
        ShellWorkingDirectory::Invalid { reason } => json!({ "kind": "invalid", "reason": reason }),
    };
    json!({
        "exitCode": result.exit_code, "signal": result.signal, "cwd": cwd,
        "interrupted": result.interrupted, "complete": result.complete, "stdout": stdout, "stderr": stderr,
    })
}

#[tokio::test]
async fn captured_streams_and_cwd_match_bun_on_the_same_source() {
    let dir = tempfile::Builder::new()
        .prefix("garcon-shell-'fixture-")
        .tempdir()
        .unwrap();
    let root = fs::canonicalize(dir.path()).await.unwrap();
    fs::create_dir(root.join("space and\nnewline"))
        .await
        .unwrap();
    let source = "cd 'space and\nnewline'\nprintf '\\342'; sleep 0.02; printf '\\202\\254\\033[31mred\\033[0m\\r\\b'\nprintf diagnostic >&2\nfalse";
    let original = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/process.ts"
        ))
        .arg(&root)
        .arg(source)
        .output()
        .await
        .unwrap();
    assert!(
        original.status.success(),
        "{}",
        String::from_utf8_lossy(&original.stderr)
    );
    let (result, stdout, stderr) = run(&root, source, &CancellationToken::new()).await.unwrap();
    assert_eq!(result.exit_code, Some(1));
    assert_eq!(stdout, "\u{20ac}\x1b[31mred\x1b[0m\r\x08");
    assert_eq!(
        serde_json::to_vec(&report(result, stdout, stderr)).unwrap(),
        original.stdout
    );
}

#[tokio::test]
async fn a_shell_that_cannot_be_started_is_reported_as_bun_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).await.unwrap();
    let shell = root.join("missing-shell");
    let original = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/process.ts"
        ))
        .arg(&root)
        .arg("true")
        .arg(&shell)
        .output()
        .await
        .unwrap();
    assert!(
        original.status.success(),
        "{}",
        String::from_utf8_lossy(&original.stderr)
    );
    let Err(failure) = run_shell(&root, &shell, "true", &CancellationToken::new()).await else {
        panic!("a shell that cannot be started must fail");
    };
    assert_eq!(
        serde_json::to_vec(&json!({ "failure": {
            "code": has_node_error_code(ErrorInput::Error(failure.as_ref()), "ENOENT").then_some("ENOENT"),
            "message": failure.to_string(),
        } }))
        .unwrap(),
        original.stdout
    );
    assert_eq!(
        failure.to_string(),
        format!(
            "ENOENT: no such file or directory, posix_spawn '{}'",
            shell.display()
        )
    );
}

#[tokio::test]
async fn bounds_background_held_pipes_and_marks_capture_incomplete() {
    let directory = tempfile::tempdir().unwrap();
    let (result, stdout, _) = timeout(
        Duration::from_secs(5),
        run(
            directory.path(),
            "sleep 30 &\nprintf foreground",
            &CancellationToken::new(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(stdout, "foreground");
    assert_eq!(result.exit_code, Some(0));
    assert!(!result.complete);
}

#[tokio::test]
async fn interruption_terminates_stdin_wait_and_never_fabricates_a_cwd() {
    let directory = tempfile::tempdir().unwrap();
    let signal = CancellationToken::new();
    let (result, ()) = tokio::join!(run(directory.path(), "touch ready; cat", &signal), async {
        timeout(Duration::from_secs(5), async {
            while !fs::try_exists(directory.path().join("ready"))
                .await
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        signal.cancel();
    });
    let (result, _, _) = result.unwrap();
    assert!(result.interrupted);
    assert_eq!(result.signal.as_deref(), Some("SIGTERM"));
    assert!(matches!(
        result.cwd,
        ShellWorkingDirectory::Outcome(CommandWorkingDirectory::Unavailable { .. })
    ));
}
