#![cfg(unix)]

use std::{
    ffi::OsStr,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

use futures::FutureExt;
use garcon_agent_shell::{
    catalog::{SHELL_FAMILIES, ShellFamily},
    process::{
        ShellProcessOptions, ShellProcessResult, ShellWorkingDirectory, WORKFLOW_INPUT_VARIABLE,
        execute_shell,
    },
    source::parse_submission,
};
use garcon_agents_common::which::which;
use garcon_base::errors::ErrorInput;
use garcon_contract::{
    chat_types::{CommandOutputChannel, CommandOutputFormat},
    command_output::CommandWorkingDirectory,
};
use garcon_interface::{
    diagnostics::has_node_error_code, execution_v5::WorkflowInputJson, resources::ExecutorResult,
};
use indexmap::IndexMap;
use tokio::{fs, time::timeout};
use tokio_util::sync::CancellationToken;

struct Captured {
    result: ShellProcessResult,
    stdout: String,
    stderr: String,
}

async fn directory() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::Builder::new()
        .prefix("garcon-shell-'test-")
        .tempdir()
        .unwrap();
    let root = fs::canonicalize(directory.path()).await.unwrap();
    fs::create_dir(root.join("space and\nnewline"))
        .await
        .unwrap();
    (directory, root)
}

fn environment(root: &Path) -> IndexMap<String, String> {
    let mut environment: IndexMap<String, String> = std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let root = root.to_string_lossy().into_owned();
    for (key, value) in [
        ("HOME", root.clone()),
        ("XDG_CONFIG_HOME", root.clone()),
        ("ZDOTDIR", root.clone()),
        ("ENV", format!("{root}/profile")),
        ("TERM", "dumb".to_owned()),
    ] {
        environment.insert(key.to_owned(), value);
    }
    environment
}

async fn capture(
    family: ShellFamily,
    executable: &Path,
    root: &Path,
    source: &str,
    signal: &CancellationToken,
    output: &mut dyn FnMut(CommandOutputChannel, String) -> ExecutorResult<()>,
) -> ExecutorResult<ShellProcessResult> {
    let root_text = root.to_str().unwrap();
    let variables = environment(root);
    execute_shell(ShellProcessOptions {
        family,
        executable,
        source,
        cwd: root_text,
        temporary_root: root_text,
        signal,
        environment: Some(&variables),
        workflow_input: None,
        output,
    })
    .await
}

async fn run(
    family: ShellFamily,
    executable: &Path,
    root: &Path,
    source: &str,
    signal: &CancellationToken,
) -> ExecutorResult<Captured> {
    let mut stdout = String::new();
    let mut stderr = String::new();
    let result = capture(
        family,
        executable,
        root,
        source,
        signal,
        &mut |channel, text| {
            match channel {
                CommandOutputChannel::Stdout => stdout.push_str(&text),
                CommandOutputChannel::Stderr => stderr.push_str(&text),
            }
            Ok(())
        },
    )
    .await?;
    Ok(Captured {
        result,
        stdout,
        stderr,
    })
}

const REQUIRE_ALL_SHELLS: &str = "GARCON_TEST_REQUIRE_ALL_SHELLS";

fn available() -> Vec<(ShellFamily, PathBuf)> {
    let require_all = std::env::var_os(REQUIRE_ALL_SHELLS).is_some_and(|value| !value.is_empty());
    SHELL_FAMILIES
        .into_iter()
        .filter_map(|family| {
            let executable = which(OsStr::new(family.as_str()));
            assert!(
                executable.is_some() || (family != ShellFamily::Sh && !require_all),
                "{} is not on PATH{}",
                family.as_str(),
                if require_all {
                    format!(" and {REQUIRE_ALL_SHELLS} requires every shell")
                } else {
                    String::new()
                }
            );
            executable.map(|executable| (family, executable))
        })
        .collect()
}

fn report_skipped(family: ShellFamily) {
    let test = std::thread::current()
        .name()
        .unwrap_or("unnamed test")
        .to_owned();
    let _ = writeln!(
        std::io::stderr().lock(),
        "SKIPPED {test} for {}: not on PATH",
        family.as_str()
    );
}

fn reported(path: &Path) -> ShellWorkingDirectory {
    ShellWorkingDirectory::Outcome(CommandWorkingDirectory::Reported {
        path: path.to_str().unwrap().to_owned(),
    })
}

macro_rules! each_family {
    ($families:expr, |$family:ident, $executable:ident, $root:ident| $body:expr) => {{
        let families: &[ShellFamily] = $families;
        let available = available();
        for &requested in families {
            let Some(($family, $executable)) = available
                .iter()
                .find(|(family, _)| *family == requested)
                .cloned()
            else {
                report_skipped(requested);
                continue;
            };
            let (_directory, $root) = directory().await;
            $body.await;
        }
    }};
}

#[test]
fn parses_only_executor_owned_markdown_prefixes_without_trimming_source() {
    fn parse(
        source: &str,
    ) -> Result<(&str, CommandOutputFormat), garcon_interface::errors::AgentIntegrationError> {
        parse_submission(source).map(|submission| (submission.source, submission.format))
    }
    assert_eq!(
        parse("/md\n  echo text\n").unwrap(),
        ("  echo text\n", CommandOutputFormat::Markdown)
    );
    assert_eq!(
        parse("/markdown echo text ").unwrap(),
        ("echo text ", CommandOutputFormat::Markdown)
    );
    for source in ["/mdtool", "/usr/bin/true", "command /md", "  echo text\n"] {
        assert_eq!(parse(source).unwrap(), (source, CommandOutputFormat::Plain));
    }
    assert!(parse("/md").is_err());
    assert_eq!(
        parse("printf \"\u{1f600}\"").unwrap().0,
        "printf \"\u{1f600}\""
    );
}

#[tokio::test]
async fn separates_streams_and_observes_cwd_after_same_scope_execution() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "cd 'space and\nnewline'\nprintf output\nprintf error >&2",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(captured.stdout.ends_with("output"), "{family:?}");
        assert!(captured.stderr.contains("error"), "{family:?}");
        assert_eq!(captured.result.exit_code, Some(0), "{family:?}");
        assert_eq!(
            captured.result.cwd,
            reported(&root.join("space and\nnewline"))
        );
        assert!(captured.result.complete, "{family:?}");
    });
}

async fn run_with_workflow_input(
    family: ShellFamily,
    executable: &Path,
    root: &Path,
    source: &str,
    workflow_input: Option<&WorkflowInputJson>,
) -> Captured {
    let root_text = root.to_str().unwrap();
    let mut variables = environment(root);
    variables.insert(WORKFLOW_INPUT_VARIABLE.into(), r#"{"stale":true}"#.into());
    variables.insert("GARCON_TEST_INHERITED".into(), "kept".into());
    let mut stdout = String::new();
    let mut stderr = String::new();
    let result = execute_shell(ShellProcessOptions {
        family,
        executable,
        source,
        cwd: root_text,
        temporary_root: root_text,
        signal: &CancellationToken::new(),
        environment: Some(&variables),
        workflow_input,
        output: &mut |channel, text| {
            match channel {
                CommandOutputChannel::Stdout => stdout.push_str(&text),
                CommandOutputChannel::Stderr => stderr.push_str(&text),
            }
            Ok(())
        },
    })
    .await
    .unwrap();
    Captured {
        result,
        stdout,
        stderr,
    }
}

#[tokio::test]
async fn passes_workflow_input_as_one_inert_environment_value() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let record = r#"{"a":"$(touch substituted)","b":"`touch backquoted`","c":"'; touch quoted; '","d":"\" ; touch escaped \\","e":"*","f":"\u0000 \n"}"#;
        let input = WorkflowInputJson::parse(record).unwrap();
        let captured = run_with_workflow_input(
            family,
            &executable,
            &root,
            "printf '%s|%s' \"$GARCON_WORKFLOW_INPUT_JSON\" \"$GARCON_TEST_INHERITED\"",
            Some(&input),
        )
        .await;
        assert_eq!(
            captured.stdout,
            format!("{record}|kept"),
            "{family:?}: {}",
            captured.stderr
        );
        assert_eq!(captured.result.exit_code, Some(0), "{family:?}");
        for marker in ["substituted", "backquoted", "quoted", "escaped"] {
            assert!(!root.join(marker).exists(), "{family:?} ran {marker}");
        }
    });
}

#[tokio::test]
async fn removes_an_inherited_workflow_input_from_an_ordinary_command() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let captured = run_with_workflow_input(
            family,
            &executable,
            &root,
            "printenv GARCON_WORKFLOW_INPUT_JSON || printf unset; printf '|'; printenv GARCON_TEST_INHERITED",
            None,
        )
        .await;
        assert_eq!(
            captured.stdout, "unset|kept\n",
            "{family:?}: {}",
            captured.stderr
        );
    });
}

#[tokio::test]
async fn preserves_nonzero_status_and_reports_cwd_even_on_failure() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "false",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(captured.result.exit_code, Some(1), "{family:?}");
        assert_eq!(captured.result.cwd, reported(&root));
    });
}

#[tokio::test]
async fn does_not_expose_wrapper_arguments_to_submitted_source() {
    each_family!(
        &[ShellFamily::Sh, ShellFamily::Bash, ShellFamily::Zsh],
        |family, executable, root| async {
            let captured = run(
                family,
                &executable,
                &root,
                "printf \"%s|%s|%s\" \"$#\" \"${1-unset}\" \"${2-unset}\"",
                &CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(captured.stdout, "0|unset|unset", "{family:?}");
            assert_eq!(captured.result.exit_code, Some(0), "{family:?}");
        }
    );
}

#[tokio::test]
async fn retains_unknown_cwd_when_exit_bypasses_the_footer() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "exec /bin/sh -c 'exit 7'",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(captured.result.exit_code, Some(7), "{family:?}");
        assert!(
            matches!(
                captured.result.cwd,
                ShellWorkingDirectory::Outcome(CommandWorkingDirectory::Unavailable { .. })
            ),
            "{family:?}"
        );
    });
}

#[tokio::test]
async fn drains_fast_large_output_before_completion() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "head -c 262144 /dev/zero | tr '\\0' x\nhead -c 262144 /dev/zero | tr '\\0' y >&2",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(captured.stdout.ends_with(&"x".repeat(262144)), "{family:?}");
        assert!(captured.stderr.ends_with(&"y".repeat(262144)), "{family:?}");
        assert!(captured.result.complete, "{family:?}");
    });
}

#[tokio::test]
async fn stops_a_command_blocked_on_ordinary_stdin() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let cancellation = CancellationToken::new();
        let command = run(family, &executable, &root, "cat", &cancellation);
        tokio::pin!(command);
        assert!(
            timeout(Duration::from_secs(1), command.as_mut())
                .await
                .is_err(),
            "{family:?}"
        );
        cancellation.cancel();
        assert!(command.await.unwrap().result.interrupted, "{family:?}");
    });
}

fn process_exists(pid: i32) -> bool {
    // SAFETY: signal zero probes for the worker without touching it, and the
    // pid is the one the command wrote.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn wait_for_shell_reap(pid: i32) -> bool {
    let started = std::time::Instant::now();
    while process_exists(pid) {
        if started.elapsed() >= Duration::from_secs(10) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

#[tokio::test]
async fn stops_a_blocked_command_with_a_term_it_can_handle_before_escalating() {
    each_family!(
        &[ShellFamily::Sh, ShellFamily::Bash, ShellFamily::Zsh],
        |family, executable, root| async {
            let cancellation = CancellationToken::new();
            let source =
                "trap 'echo seen > term-seen; exit 0' TERM\necho $$ > shell.pid\ncat shell.pid -";
            let (ready, waiting) = tokio::sync::oneshot::channel();
            let mut ready = Some(ready);
            let mut stdout = String::new();
            let mut output = |channel, text: String| {
                if channel == CommandOutputChannel::Stdout {
                    stdout.push_str(&text);
                    if let Some((line, _)) = stdout.split_once('\n')
                        && let Some(sender) = ready.take()
                    {
                        sender.send(line.parse::<i32>().unwrap()).unwrap();
                    }
                }
                Ok(())
            };
            let command = capture(
                family,
                &executable,
                &root,
                source,
                &cancellation,
                &mut output,
            );
            tokio::pin!(command);
            let pid = tokio::select! {
                result = &mut command => {
                    let result = result.unwrap();
                    panic!("{family:?} exited before cat was ready: exit={:?} signal={:?} escalation=not requested", result.exit_code, result.signal);
                }
                ready = timeout(Duration::from_secs(10), waiting) => ready.expect("cat did not report the shell pid").unwrap(),
            };
            assert!(pid > 0);
            tokio::time::pause();
            let reap = tokio::task::spawn_blocking(move || wait_for_shell_reap(pid));
            let start = tokio::time::Instant::now();
            cancellation.cancel();
            let (result, reaped) = tokio::join!(command, reap);
            let elapsed = start.elapsed();
            tokio::time::resume();
            let result = result.unwrap();
            let grace = Duration::from_millis(500);
            let outcome = format!(
                "{family:?} exit={:?} signal={:?} group KILL sent (inferred)={} shell killed={} elapsed={elapsed:?}",
                result.exit_code,
                result.signal,
                result.interrupted && elapsed >= grace,
                result.signal.as_deref() == Some("SIGKILL"),
            );
            let marker = fs::read_to_string(root.join("term-seen"))
                .await
                .unwrap_or_else(|error| panic!("{outcome}: cannot read term-seen: {error}"));
            assert_eq!(
                marker, "seen\n",
                "{outcome} stopped without a graceful TERM"
            );
            assert!(result.interrupted, "{outcome}");
            assert_eq!(result.exit_code, Some(0), "{outcome}");
            assert!(reaped.unwrap(), "{outcome}");
            assert!(elapsed >= grace, "{outcome}");
        }
    );
}

#[tokio::test]
async fn restores_cwd_after_the_usual_profile_changes_it_and_captures_profile_output() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let profile = match family {
            ShellFamily::Sh => "profile",
            ShellFamily::Bash => ".bashrc",
            ShellFamily::Zsh => ".zshrc",
            ShellFamily::Fish => {
                fs::create_dir(root.join("fish")).await.unwrap();
                "fish/config.fish"
            }
        };
        let file = root.join(profile);
        fs::write(&file, "cd /\nprintf startup\n").await.unwrap();
        let captured = run(
            family,
            &executable,
            &root,
            "printf command",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        fs::remove_file(&file).await.unwrap();
        assert!(captured.stdout.ends_with("startupcommand"), "{family:?}");
        assert_eq!(captured.result.cwd, reported(&root), "{family:?}");
    });
}

#[tokio::test]
async fn fails_on_capture_errors_instead_of_reporting_success() {
    each_family!(&SHELL_FAMILIES, |family, executable, root| async {
        let error = capture(
            family,
            &executable,
            &root,
            "printf output",
            &CancellationToken::new(),
            &mut |_, _| Err("Synthetic capture failure".into()),
        )
        .await
        .err()
        .unwrap_or_else(|| panic!("a failing capture fails the command"));
        assert_eq!(error.to_string(), "Synthetic capture failure");
    });
}

#[tokio::test]
async fn lets_descendants_finish_term_cleanup_after_their_shell_exits() {
    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        let bun = which(OsStr::new("bun")).expect("bun runs the descendant");
        fs::write(
            root.join("cleanup.cjs"),
            r#"
          const fs = require('node:fs');
          process.on('SIGHUP', () => {});
          process.once('SIGTERM', () => setTimeout(() => {
            fs.writeFileSync('child-cleaned', '');
            process.exit(0);
          }, 200));
          setInterval(() => {}, 1000);
          fs.writeFileSync('child-ready', '');
        "#,
        )
        .await
        .unwrap();
        let cancellation = CancellationToken::new();
        let source = format!("{} cleanup.cjs >/dev/null 2>&1 & wait", json_string(&bun));
        let command = run(family, &executable, &root, &source, &cancellation);
        tokio::pin!(command);
        let (result, ()) = tokio::join!(command, async {
            wait_for(root.join("child-ready")).await;
            cancellation.cancel();
        });
        let result = result.unwrap().result;
        assert!(result.interrupted);
        assert!(root.join("child-cleaned").exists());
    });
}

#[tokio::test]
async fn preserves_a_trailing_backslash_without_adding_a_newline() {
    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "printf x\\\\",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(captured.stdout, "x\\");
    });
}

#[tokio::test]
async fn fails_sourced_syntax_errors_without_falling_back_to_interactive_stdin() {
    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        let captured = timeout(
            Duration::from_secs(2),
            run(
                family,
                &executable,
                &root,
                "echo )",
                &CancellationToken::new(),
            ),
        )
        .await
        .expect("a syntax error ends the command")
        .unwrap();
        assert!(!captured.result.interrupted);
        assert_ne!(captured.result.exit_code, Some(0));
    });
}

#[tokio::test]
async fn decodes_split_utf_8_independently_and_preserves_terminal_controls_as_inert_text() {
    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "printf '\\342'; sleep 0.02; printf '\\202\\254\\033[31mred\\033[0m\\r\\b'",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(captured.stdout, "\u{20ac}\x1b[31mred\x1b[0m\r\x08");
        assert!(captured.result.complete);
    });
}

#[tokio::test]
async fn preserves_a_leading_unicode_bom() {
    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        for source in [
            "printf '\\357\\273\\277X'",
            "printf '\\357'; sleep 0.02; printf '\\273\\277X'",
        ] {
            let captured = run(
                family,
                &executable,
                &root,
                source,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(captured.stdout, "\u{feff}X", "{source}");
            assert!(captured.result.complete, "{source}");
        }
    });
}

#[tokio::test]
async fn continues_execution_beyond_the_former_output_limit() {
    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        let bytes = 17 * 1024 * 1024;
        let captured = run(
            family,
            &executable,
            &root,
            &format!("head -c {bytes} /dev/zero | tr '\\0' x; printf finished"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(captured.stdout.len(), bytes + "finished".len());
        assert!(captured.stdout.ends_with("finished"));
        assert!(captured.result.complete);
        assert_eq!(captured.result.exit_code, Some(0));
    });
}

#[tokio::test]
async fn bounds_background_held_pipes_and_marks_incomplete_capture() {
    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "sleep 60 &\nprintf foreground",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(captured.stdout, "foreground");
        assert!(!captured.result.complete);
    });
}

#[tokio::test]
async fn loads_noninteractive_configuration_without_terminal_warnings_or_hiding_stderr() {
    each_family!(&[ShellFamily::Bash], |family, executable, root| async {
        let file = root.join(".bashrc");
        fs::write(
            &file,
            "printf \"profile diagnostic\\n\" >&2\nalias configured_command=\"printf configured\"\n",
        )
        .await
        .unwrap();
        let captured = run(
            family,
            &executable,
            &root,
            "configured_command; printf \"command diagnostic\\n\" >&2",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        fs::remove_file(&file).await.unwrap();
        assert_eq!(captured.stdout, "configured");
        assert_eq!(captured.stderr, "profile diagnostic\ncommand diagnostic\n");
        assert_eq!(captured.result.exit_code, Some(0));
    });
}

#[tokio::test]
async fn loads_the_bash_profile_once_for_a_worker_started_over_ssh() {
    each_family!(&[ShellFamily::Bash], |family, executable, root| async {
        fs::write(
            root.join(".bashrc"),
            "printf \"profile diagnostic\\n\" >&2\n",
        )
        .await
        .unwrap();
        let mut variables = environment(&root);
        variables.insert("SSH_CLIENT".into(), "192.0.2.1 50000 22".into());
        variables.shift_remove("SHLVL");
        let mut stderr = String::new();
        let root_text = root.to_str().unwrap();
        let result = execute_shell(ShellProcessOptions {
            family,
            executable: &executable,
            source: "printf done",
            cwd: root_text,
            temporary_root: root_text,
            signal: &CancellationToken::new(),
            environment: Some(&variables),
            workflow_input: None,
            output: &mut |channel, text| {
                if let CommandOutputChannel::Stderr = channel {
                    stderr.push_str(&text);
                }
                Ok(())
            },
        })
        .await
        .unwrap();
        assert_eq!(stderr, "profile diagnostic\n");
        assert_eq!(result.exit_code, Some(0));
    });
}

#[tokio::test]
async fn runs_without_a_terminal_or_startup_diagnostics() {
    each_family!(&[ShellFamily::Bash], |family, executable, root| async {
        let captured = run(
            family,
            &executable,
            &root,
            "printf ready",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(captured.stdout, "ready");
        assert_eq!(captured.stderr, "");
        assert_eq!(captured.result.exit_code, Some(0));
    });
}

#[tokio::test]
async fn distinguishes_an_invalid_cwd_report_from_a_missing_footer() {
    each_family!(&[ShellFamily::Bash], |family, executable, root| async {
        for replace in [
            "rm \"$report\"; mkfifo \"$report\"",
            "rm \"$report\"; ln -s /dev/null \"$report\"",
            "rm \"$report\"",
            ": > \"$report\"",
            "printf relative > \"$report\"",
            "printf \"\\377\" > \"$report\"",
            "head -c 65538 /dev/zero > \"$report\"",
        ] {
            let captured = run(
                family,
                &executable,
                &root,
                &format!("report=\"$(dirname \"${{BASH_SOURCE[0]}}\")/cwd\"; {replace}; exit 0"),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(captured.result.exit_code, Some(0), "{replace}");
            assert!(
                matches!(captured.result.cwd, ShellWorkingDirectory::Invalid { .. }),
                "{replace}"
            );
            assert!(captured.result.complete, "{replace}");
        }
    });
}

#[tokio::test]
async fn disables_profile_job_control_so_stop_reaches_foreground_children() {
    each_family!(
        &[ShellFamily::Bash, ShellFamily::Fish],
        |family, executable, root| async {
            let profile = match family {
                ShellFamily::Bash => ".bashrc",
                _ => {
                    fs::create_dir(root.join("fish")).await.unwrap();
                    "fish/config.fish"
                }
            };
            let file = root.join(profile);
            fs::write(
                &file,
                if family == ShellFamily::Bash {
                    "set -m\n"
                } else {
                    "status job-control full\n"
                },
            )
            .await
            .unwrap();
            let worker = root.join("worker.pid");
            let cancellation = CancellationToken::new();
            let command = run(
                family,
                &executable,
                &root,
                "/bin/sh -c 'echo $$ > worker.pid; exec sleep 60'",
                &cancellation,
            );
            tokio::pin!(command);
            let mut pid = 0;
            for _ in 0..300 {
                let written = fs::read_to_string(&worker)
                    .await
                    .ok()
                    .and_then(|written| written.trim().parse::<i32>().ok());
                if let Some(written) = written {
                    pid = written;
                    break;
                }
                assert!(
                    command.as_mut().now_or_never().is_none(),
                    "the command ended before its worker started"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(pid > 0);
            cancellation.cancel();
            let result = command.await.unwrap();
            fs::remove_file(&file).await.unwrap();
            let _ = fs::remove_file(&worker).await;
            assert!(result.result.interrupted);
            assert!(!process_exists(pid), "the worker survived Stop");
        }
    );
}

fn json_string(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for character in path.to_string_lossy().chars() {
        if character == '"' || character == '\\' {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted
}

async fn wait_for(path: impl AsRef<Path>) {
    for _ in 0..2_000 {
        if path.as_ref().exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{} did not appear", path.as_ref().display());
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
        workflow_input: None,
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

fn report(result: ShellProcessResult, stdout: String) -> serde_json::Value {
    let cwd = match result.cwd {
        ShellWorkingDirectory::Outcome(value) => serde_json::json!(value),
        ShellWorkingDirectory::Invalid { reason } => {
            serde_json::json!({ "kind": "invalid", "reason": reason })
        }
    };
    serde_json::json!({
        "exitCode": result.exit_code, "signal": result.signal, "cwd": cwd,
        "interrupted": result.interrupted, "complete": result.complete, "stdout": stdout,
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
    let (result, stdout, stderr) = run_shell(
        &root,
        Path::new("/bin/sh"),
        source,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.exit_code, Some(1));
    assert_eq!(stdout, "\u{20ac}\x1b[31mred\x1b[0m\r\x08");
    let warning = stderr
        .strip_suffix("diagnostic")
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(warning.contains("job control"), "{stderr}");
    assert_eq!(
        report(result, stdout),
        serde_json::json!({
            "exitCode": 1, "signal": null,
            "cwd": {"kind": "reported", "path": root.join("space and\nnewline")},
            "interrupted": false, "complete": true,
            "stdout": "\u{20ac}\x1b[31mred\x1b[0m\r\x08",
        })
    );
}

#[tokio::test]
async fn a_shell_that_cannot_be_started_is_reported_as_bun_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).await.unwrap();
    let shell = root.join("missing-shell");
    let Err(failure) = run_shell(&root, &shell, "true", &CancellationToken::new()).await else {
        panic!("a shell that cannot be started must fail");
    };
    assert!(has_node_error_code(
        ErrorInput::Error(failure.as_ref()),
        "ENOENT"
    ));
    assert_eq!(
        failure.to_string(),
        format!(
            "ENOENT: no such file or directory, posix_spawn '{}'",
            shell.display()
        )
    );
}

#[cfg(target_os = "linux")]
fn process_running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, fields)| !fields.starts_with('Z'))
    })
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn kills_the_command_session_only_when_its_run_unwinds() {
    use garcon_base::panic_containment::contain_future;

    each_family!(&[ShellFamily::Sh], |family, executable, root| async {
        let source = "(sleep 60 >/dev/null 2>&1 & echo $! > descendant); echo ready";
        let descendant = || async {
            fs::read_to_string(root.join("descendant"))
                .await
                .unwrap()
                .trim()
                .parse::<i32>()
                .unwrap()
        };

        run(
            family,
            &executable,
            &root,
            source,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        let survivor = descendant().await;
        assert!(process_running(survivor));
        garcon_agents_common::lifecycle::process_control::signal_process(
            survivor,
            garcon_agents_common::lifecycle::process_control::TerminationSignal::Sigkill,
        )
        .unwrap();

        let signal = CancellationToken::new();
        let unwound = contain_future(
            "shell_test.output",
            capture(
                family,
                &executable,
                &root,
                source,
                &signal,
                &mut |_, text| {
                    if text.contains("ready") {
                        let orphan = std::fs::read_to_string(root.join("descendant"))
                            .unwrap()
                            .trim()
                            .parse()
                            .unwrap();
                        assert!(process_running(orphan));
                        panic!("planted output panic");
                    }
                    Ok(())
                },
            ),
        )
        .await;
        assert!(unwound.is_err());
        let orphan = descendant().await;
        assert_ne!(orphan, survivor);
        timeout(Duration::from_secs(5), async {
            while process_running(orphan) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the unwound run left its descendant running");
    });
}
