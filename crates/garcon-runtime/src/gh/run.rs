use std::collections::BTreeMap;
use std::ffi::OsString;
use std::future::{Future, pending};
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

use futures::TryStreamExt;
use garcon_base::bounded_text_stream::{read_text_stream_prefix, read_text_stream_with_limit};
use garcon_contract::git_error::{GitServiceError, GitServiceErrorCode as Code};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{json, trim};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::time::{Instant, sleep_until};
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;

use crate::cancellation::check_cancelled;
use crate::git::operation_context::{
    ScopedGitOptions, git_operation_options, mark_git_mutation_dispatched, track_git_process,
};
use crate::git::types::GitCommandOptions;

use super::gh_types::{GhCommandOptions, GhCommandResult, GhProcessError};

const GH_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const GH_DEFAULT_MAX_STDOUT_BYTES: usize = 64 * 1024 * 1024;
const GH_DEFAULT_MAX_STDERR_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("GitHub CLI {stream} exceeded the {max_bytes} byte limit.")]
pub struct GhOutputLimitError {
    pub stream: &'static str,
    pub max_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
enum OutputError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Limit(GhOutputLimitError),
}

fn environment(options: &GitCommandOptions) -> BTreeMap<OsString, OsString> {
    let mut env: BTreeMap<_, _> = options.base_environment.as_ref().map_or_else(
        || std::env::vars_os().collect(),
        |base| base.iter().cloned().collect(),
    );
    for (key, value) in options.env.iter().flatten() {
        if let Some(value) = value {
            env.insert(key.clone(), value.clone());
        } else {
            env.remove(key);
        }
    }
    env
}

fn gh_on_command_path(cwd: &str, env: &BTreeMap<OsString, OsString>) -> bool {
    let path = env
        .iter()
        .find_map(|(key, value)| {
            let name = key.as_encoded_bytes();
            let is_path = if cfg!(windows) {
                name.eq_ignore_ascii_case(b"PATH")
            } else {
                name == b"PATH"
            };
            is_path.then_some(value)
        })
        .filter(|path| !path.is_empty());
    #[cfg(unix)]
    let default = OsString::from("/usr/bin:/bin");
    #[cfg(windows)]
    let default = OsString::new();
    std::env::split_paths(path.unwrap_or(&default))
        .filter(|directory| !directory.as_os_str().is_empty())
        .any(|directory| {
            let directory = Path::new(cwd).join(directory);
            #[cfg(unix)]
            {
                let candidate = directory.join("gh");
                candidate.is_file()
                    && rustix::fs::access(candidate, rustix::fs::Access::EXEC_OK).is_ok()
            }
            #[cfg(windows)]
            {
                ["gh.exe", "gh.com", "gh.cmd", "gh.bat"]
                    .iter()
                    .any(|name| directory.join(name).is_file())
            }
        })
}

async fn spawn_error(
    cwd: String,
    env: BTreeMap<OsString, OsString>,
    error: io::Error,
) -> Box<dyn std::error::Error> {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ENOEXEC) {
        return error.into();
    }
    if !matches!(
        tokio::task::spawn_blocking(move || gh_on_command_path(&cwd, &env)).await,
        Ok(false)
    ) {
        return error.into();
    }
    GhProcessError {
        message: "GitHub CLI (gh) is not installed or not on PATH.".into(),
        stderr: "Executable not found in $PATH: \"gh\"".into(),
        stdout: String::new(),
        code: None,
        timed_out: false,
        aborted: false,
    }
    .into()
}

#[cfg(unix)]
fn signal_group(pid: Option<rustix::process::Pid>, signal: rustix::process::Signal) {
    if let Some(pid) = pid {
        let _ = rustix::process::kill_process_group(pid, signal);
    }
}

fn exit_code(status: ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
    }
    #[cfg(windows)]
    status.code()
}

async fn cancelled(signal: Option<&CancellationToken>) {
    match signal {
        Some(signal) => signal.cancelled().await,
        None => pending().await,
    }
}

async fn read_and_wait(
    mut child: Child,
    args: Vec<String>,
    scoped: ScopedGitOptions,
    stdin: Option<String>,
    deadline: Instant,
) -> ExecutorResult<GhCommandResult> {
    let ScopedGitOptions {
        options,
        context_signal,
    } = scoped;
    let timeout = sleep_until(deadline);
    #[cfg(unix)]
    let pid = child
        .id()
        .and_then(|pid| rustix::process::Pid::from_raw(pid as i32));
    let stdout = child
        .stdout
        .take()
        .map(|pipe| ReaderStream::new(pipe).map_err(OutputError::Io));
    let mut stderr = child.stderr.take().map(ReaderStream::new);
    let mut input = child.stdin.take();
    let write_input = async move {
        if let (Some(pipe), Some(input)) = (input.as_mut(), stdin) {
            let _ = pipe.write_all(input.as_bytes()).await;
        }
    };
    let stdout_limit = options
        .max_stdout_bytes
        .unwrap_or(GH_DEFAULT_MAX_STDOUT_BYTES);
    let stderr_limit = options
        .max_stderr_bytes
        .unwrap_or(GH_DEFAULT_MAX_STDERR_BYTES);
    let read_stdout = async move {
        let mut stdout = stdout;
        read_text_stream_with_limit(stdout.as_mut(), stdout_limit, || {
            OutputError::Limit(GhOutputLimitError {
                stream: "stdout",
                max_bytes: stdout_limit,
            })
        })
        .await
    };
    let read_stderr = read_text_stream_prefix(stderr.as_mut(), stderr_limit, None::<fn() -> _>);
    let caller_abort = async {
        tokio::select! {
            () = cancelled(options.signal.as_ref()) => (),
            () = cancelled(context_signal.as_ref()) => (),
        }
    };
    tokio::pin!(write_input, read_stdout, read_stderr, timeout, caller_abort);
    let (mut stdout, mut stderr, mut status, mut limit) = (None, None, None, None);
    let (mut written, mut timed_out, mut aborted) = (false, false, false);
    let mut escalation = None;
    let mut terminating = false;
    while stdout.is_none() || stderr.is_none() || status.is_none() {
        tokio::select! {
            biased;
            () = &mut timeout, if !timed_out => {
                timed_out = true;
            }
            () = &mut caller_abort, if !aborted => {
                aborted = true;
            }
            result = &mut read_stdout, if stdout.is_none() => {
                stdout = Some(match result {
                    Ok(stdout) => stdout,
                    Err(OutputError::Io(_)) => String::new(),
                    Err(OutputError::Limit(error)) => {
                        limit = Some(error);
                        String::new()
                    }
                });
            }
            result = &mut read_stderr, if stderr.is_none() => stderr = Some(result.unwrap_or_default()),
            result = child.wait(), if status.is_none() && stdout.is_some() && stderr.is_some() && escalation.is_none() => status = Some(result?),
            () = &mut write_input, if !written => written = true,
            () = async {
                match escalation {
                    Some(deadline) => sleep_until(deadline).await,
                    None => pending().await,
                }
            } => {
                escalation = None;
                #[cfg(unix)]
                signal_group(pid, rustix::process::Signal::KILL);
            }
        }
        if !terminating && (timed_out || aborted || limit.is_some()) {
            terminating = true;
            #[cfg(unix)]
            {
                signal_group(pid, rustix::process::Signal::TERM);
                escalation = Some(Instant::now() + Duration::from_millis(250));
            }
            #[cfg(windows)]
            let _ = child.start_kill();
        }
    }
    if let Some(error) = limit {
        return Err(error.into());
    }
    let stdout = stdout.unwrap_or_default();
    let stderr = stderr.unwrap_or_default();
    let code = status.and_then(exit_code);
    if code == Some(0) && !timed_out && !aborted {
        return Ok(GhCommandResult { stdout, stderr });
    }
    let reason = if timed_out {
        "timed out".into()
    } else if aborted {
        "aborted".into()
    } else {
        code.map_or_else(|| "exit null".into(), |code| format!("exit {code}"))
    };
    let detail = [trim(&stderr), trim(&stdout)]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or(&reason);
    Err(GhProcessError {
        message: format!(
            "gh {} failed ({reason}): {detail}",
            args.first().map_or("", String::as_str)
        ),
        code,
        stdout,
        stderr,
        timed_out,
        aborted,
    }
    .into())
}

fn gh_command_timeout(timeout_ms: Option<f64>) -> Duration {
    timeout_ms.map_or(GH_DEFAULT_TIMEOUT, |ms| Duration::from_millis(ms as u64))
}

fn start_gh(
    cwd: &str,
    args: Vec<String>,
    options: GhCommandOptions,
    dispatched: fn(),
) -> impl Future<Output = ExecutorResult<impl Future<Output = ExecutorResult<GhCommandResult>> + use<>>>
+ use<> {
    let cwd = cwd.to_owned();
    let stdin = options.stdin;
    let started = (|| {
        let scoped = git_operation_options(GitCommandOptions {
            timeout_ms: options.timeout_ms,
            signal: options.signal,
            max_stdout_bytes: options.max_stdout_bytes,
            max_stderr_bytes: options.max_stderr_bytes,
            disable_optional_locks: true,
            base_environment: options.base_environment,
            env: options.env,
            ..Default::default()
        })?;
        check_cancelled(scoped.options.signal.as_ref())?;
        check_cancelled(scoped.context_signal.as_ref())?;
        let deadline = Instant::now() + gh_command_timeout(scoped.options.timeout_ms);
        let environment = environment(&scoped.options);
        let mut command = Command::new("gh");
        command
            .args(&args)
            .current_dir(&cwd)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let child = crate::command_spawn::spawn(&mut command, Some(&environment));
        if child.is_ok() {
            dispatched();
        }
        Ok::<_, Box<dyn std::error::Error>>((child, environment, scoped, deadline))
    })();
    async move {
        let (child, environment, scoped, deadline) = started?;
        let child = match child {
            Ok(child) => child,
            Err(error) => return Err(spawn_error(cwd, environment, error).await),
        };
        Ok(read_and_wait(child, args, scoped, stdin, deadline))
    }
}

pub fn run_gh(
    cwd: &str,
    args: Vec<String>,
    options: GhCommandOptions,
) -> impl Future<Output = ExecutorResult<GhCommandResult>> + use<> {
    let command = start_gh(cwd, args, options, || {});
    track_git_process(async move { command.await?.await })
}

static HTTP_REJECTION: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(concat!(
        r"\Agh: [^\r\n]*\(HTTP (4[0-9]{2})\)[\s\x{FEFF}--\x{85}]*",
        r"(?:\z|[\n\r\x{2028}\x{2029}])",
    ))
    .expect("valid HTTP rejection pattern")
});

fn http_rejection_status(stderr: &str) -> Option<&str> {
    let line_starts = stderr
        .char_indices()
        .filter(|(_, character)| matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
        .map(|(index, character)| index + character.len_utf8());
    std::iter::once(0).chain(line_starts).find_map(|start| {
        let captures = HTTP_REJECTION.captures(&stderr[start..])?;
        captures.get(1).map(|status| status.as_str())
    })
}

fn is_definite_http_rejection(error: &(dyn std::error::Error + 'static)) -> bool {
    error.downcast_ref::<GhProcessError>().is_some_and(|error| {
        !error.timed_out
            && !error.aborted
            && http_rejection_status(&error.stderr).is_some_and(|status| status != "408")
    })
}

pub fn run_gh_mutation(
    cwd: &str,
    args: Vec<String>,
    options: GhCommandOptions,
) -> impl Future<Output = ExecutorResult<GhCommandResult>> + use<> {
    let command = start_gh(cwd, args, options, mark_git_mutation_dispatched);
    track_git_process(async move {
        let command = command
            .await
            .map_err(|error| GitServiceError::new(Code::GH_MUTATION_REJECTED, error.to_string()))?;
        command.await.map_err(|error| {
            if is_definite_http_rejection(error.as_ref()) {
                GitServiceError::new(Code::GH_MUTATION_REJECTED, error.to_string()).into()
            } else {
                GitServiceError::new(Code::GIT_MUTATION_OUTCOME_UNKNOWN,
                    "GitHub did not confirm the mutation after dispatch. Check its outcome before trying again.",
                ).into()
            }
        })
    })
}

pub(crate) fn parse_gh_json(stdout: &str, command: &str) -> ExecutorResult<Value> {
    json::from_str(stdout)
        .map_err(|_| format!("gh {command} returned malformed JSON output.").into())
}

pub(crate) async fn run_gh_json(
    cwd: &str,
    args: Vec<String>,
    options: GhCommandOptions,
) -> ExecutorResult<Value> {
    let command = args.first().cloned().unwrap_or_default();
    let result = run_gh(cwd, args, options).await?;
    parse_gh_json(&result.stdout, &command)
}

pub(crate) async fn assert_accessible_directory(project: &str) -> ExecutorResult<()> {
    tokio::fs::metadata(project)
        .await
        .map_err(|_| format!("Unable to access project directory: {project}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_timeout_preserves_default_truncation_and_saturation() {
        for (timeout_ms, expected) in [
            (None, Duration::from_secs(30)),
            (Some(0.0), Duration::ZERO),
            (Some(0.75), Duration::ZERO),
            (Some(1.75), Duration::from_millis(1)),
            (Some(-1.0), Duration::ZERO),
            (Some(f64::NAN), Duration::ZERO),
            (Some(f64::NEG_INFINITY), Duration::ZERO),
            (Some(f64::INFINITY), Duration::from_millis(u64::MAX)),
            (Some(f64::MAX), Duration::from_millis(u64::MAX)),
        ] {
            assert_eq!(gh_command_timeout(timeout_ms), expected, "{timeout_ms:?}");
        }
    }

    #[test]
    fn reads_the_http_rejection_from_any_ecmascript_line() {
        assert_eq!(
            http_rejection_status("warning\u{2028}gh: failed (HTTP 404)\u{FEFF}\r\nmore"),
            Some("404")
        );
        assert_eq!(
            http_rejection_status("gh: a (HTTP 409) b (HTTP 422)  "),
            Some("422")
        );
        assert_eq!(http_rejection_status("gh: failed (HTTP 404)\u{85}"), None);
        assert_eq!(http_rejection_status("x gh: failed (HTTP 404)"), None);
    }
}
