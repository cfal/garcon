//! Ports `server-agents/shell/src/process.ts` (TypeScript reference).

use std::path::Path;

use garcon_contract::{chat_types::CommandOutputChannel, command_output::CommandWorkingDirectory};
use garcon_interface::resources::ExecutorResult;
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

use crate::catalog::ShellFamily;

pub const OUTPUT_BATCH_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum ShellWorkingDirectory {
    Outcome(CommandWorkingDirectory),
    Invalid { reason: String },
}

pub struct ShellProcessResult {
    pub exit_code: Option<u64>,
    pub signal: Option<String>,
    pub cwd: ShellWorkingDirectory,
    pub interrupted: bool,
    pub complete: bool,
}

pub struct ShellProcessOptions<'a> {
    pub family: ShellFamily,
    pub executable: &'a Path,
    pub source: &'a str,
    pub cwd: &'a str,
    pub temporary_root: &'a str,
    pub signal: &'a CancellationToken,
    pub environment: Option<&'a IndexMap<String, String>>,
    pub output: &'a mut dyn FnMut(CommandOutputChannel, String) -> ExecutorResult<()>,
}

#[cfg(unix)]
pub use unix::execute_shell;

#[cfg(not(unix))]
pub async fn execute_shell(options: ShellProcessOptions<'_>) -> ExecutorResult<ShellProcessResult> {
    crate::check_signal(Some(options.signal))?;
    Err("Shell execution is unavailable on this platform.".into())
}

#[cfg(unix)]
mod unix {
    use std::{
        cell::RefCell, future::pending, io, os::unix::fs::PermissionsExt, process::Stdio,
        time::Duration,
    };

    use garcon_agents_common::{
        lifecycle::{
            child_kill_guard::ChildKillGuard,
            process_control::{
                TerminationSignal, exit_signal_name, signal_group, spawn_in_own_session,
            },
        },
        spawn_failure::spawn_failure_async,
    };
    use tokio::{
        fs,
        io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
        process::{Child, Command},
        time::{Instant, sleep_until},
    };

    use super::*;
    use crate::source::shell_invocation;

    const DRAIN_TIMEOUT: Duration = Duration::from_millis(1500);
    const KILL_GRACE: Duration = Duration::from_millis(500);
    const CWD_REPORT_MAX_BYTES: usize = 65_537;
    const CWD_REPORT_PENDING: &str = "Garcon cwd report pending\n";

    pub async fn execute_shell(
        options: ShellProcessOptions<'_>,
    ) -> ExecutorResult<ShellProcessResult> {
        crate::check_signal(Some(options.signal))?;
        let directory = tempfile::Builder::new()
            .prefix("command-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(options.temporary_root)?;
        let result = run(options, directory.path()).await;
        let directory = directory.keep();
        match fs::remove_dir_all(directory).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => result,
        }
    }

    async fn run(
        options: ShellProcessOptions<'_>,
        directory: &Path,
    ) -> ExecutorResult<ShellProcessResult> {
        let source_path = directory.join("source");
        let cwd_path = directory.join("cwd");
        write_private(&source_path, options.source).await?;
        write_private(&cwd_path, CWD_REPORT_PENDING).await?;
        crate::check_signal(Some(options.signal))?;
        let mut command = Command::new(options.executable);
        command
            .args(shell_invocation(
                options.family,
                &source_path.to_string_lossy(),
                options.cwd,
                &cwd_path.to_string_lossy(),
            ))
            .current_dir(options.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(environment) = options.environment {
            command.env_clear().envs(environment);
        }
        let mut child = match spawn_in_own_session(&mut command) {
            Ok(child) => child,
            Err(error) => return Err(spawn_failure_async(options.executable, error).await.into()),
        };
        // Only an unwind kills the session; every settled return disarms this after the
        // post-exit escalation below. It stays armed past the leader's reap because
        // descendants keep the group alive through the output drain, the working-directory
        // read and the TERM grace, the same exposure that escalation accepts to reach them.
        let kill_on_unwind = child.id().map(ChildKillGuard::new_process_group);
        let pid = child.id().and_then(|pid| i32::try_from(pid).ok());
        let output = RefCell::new(options.output);
        let mut escalation = Escalation::default();
        let captured = supervise(&mut child, pid, options.signal, &output, &mut escalation).await;
        let result = match captured {
            Ok((status, complete)) => Ok(ShellProcessResult {
                exit_code: status.code().and_then(|code| u64::try_from(code).ok()),
                signal: exit_signal_name(status).map(str::to_owned),
                cwd: tokio::select! {
                    biased;
                    _ = options.signal.cancelled(), if escalation.deadline.is_none() => {
                        terminate(pid, &mut escalation);
                        read_working_directory(&cwd_path).await
                    }
                    cwd = read_working_directory(&cwd_path) => cwd,
                },
                interrupted: options.signal.is_cancelled(),
                complete,
            }),
            Err(error) => Err(error),
        };
        // Descendants retain their termination grace even if the shell exits first.
        if let Some(deadline) = escalation.deadline.filter(|_| !escalation.sent) {
            sleep_until(deadline).await;
            signal_session(pid, TerminationSignal::Sigkill);
        }
        if let Some(guard) = &kill_on_unwind {
            guard.disarm();
        }
        result
    }

    type Output<'a> =
        RefCell<&'a mut dyn FnMut(CommandOutputChannel, String) -> ExecutorResult<()>>;

    #[derive(Default)]
    struct Escalation {
        deadline: Option<Instant>,
        sent: bool,
    }

    async fn supervise(
        child: &mut Child,
        pid: Option<i32>,
        signal: &CancellationToken,
        output: &Output<'_>,
        escalation: &mut Escalation,
    ) -> ExecutorResult<(std::process::ExitStatus, bool)> {
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("Shell stdout is unavailable")?;
        let stderr = child.stderr.take().ok_or("Shell stderr is unavailable")?;
        let first_error = RefCell::new(None);
        let failed = CancellationToken::new();
        let consume = |result| {
            if let Err(error) = result {
                first_error.borrow_mut().get_or_insert(error);
                failed.cancel();
            }
        };
        let readers = async {
            tokio::join!(
                async {
                    consume(read_output(stdout, CommandOutputChannel::Stdout, output).await);
                },
                async {
                    consume(read_output(stderr, CommandOutputChannel::Stderr, output).await);
                },
            );
        };
        tokio::pin!(readers);
        let mut status = None;
        let mut drain_deadline = None;
        let mut drained = false;
        let mut complete = true;
        let mut cancelled = false;
        let mut failure_observed = false;
        loop {
            if let (Some(status), true) = (status, drained) {
                if let Some(error) = first_error.borrow_mut().take() {
                    if !failure_observed {
                        terminate(pid, escalation);
                    }
                    return Err(error);
                }
                return Ok((status, complete));
            }
            tokio::select! {
                biased;
                _ = signal.cancelled(), if !cancelled => {
                    cancelled = true;
                    terminate(pid, escalation);
                }
                _ = failed.cancelled(), if !failure_observed => {
                    failure_observed = true;
                    terminate(pid, escalation);
                }
                _ = wait_for(escalation.deadline), if !escalation.sent => {
                    signal_session(pid, TerminationSignal::Sigkill);
                    escalation.sent = true;
                }
                exit = child.wait(), if status.is_none() => {
                    status = Some(exit?);
                    drop(stdin.take());
                    drain_deadline = Some(Instant::now() + DRAIN_TIMEOUT);
                }
                () = &mut readers, if !drained => drained = true,
                _ = wait_for(drain_deadline), if !drained => {
                    complete = false;
                    drained = true;
                    signal_session(pid, TerminationSignal::Sigkill);
                }
            }
        }
    }

    fn terminate(pid: Option<i32>, escalation: &mut Escalation) {
        signal_session(pid, TerminationSignal::Sigterm);
        escalation
            .deadline
            .get_or_insert_with(|| Instant::now() + KILL_GRACE);
    }

    fn signal_session(pid: Option<i32>, signal: TerminationSignal) {
        if let Some(pid) = pid {
            let _ = signal_group(pid, signal);
        }
    }

    async fn wait_for(deadline: Option<Instant>) {
        if let Some(deadline) = deadline {
            sleep_until(deadline).await;
        } else {
            pending::<()>().await;
        }
    }

    async fn write_private(path: &Path, content: &str) -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .await?;
        file.write_all(content.as_bytes()).await?;
        file.shutdown().await
    }

    async fn read_output(
        mut stream: impl AsyncRead + Unpin,
        channel: CommandOutputChannel,
        output: &Output<'_>,
    ) -> ExecutorResult<()> {
        let mut chunk = vec![0; OUTPUT_BATCH_BYTES];
        let mut pending = Vec::new();
        loop {
            let size = stream.read(&mut chunk).await?;
            if size == 0 {
                if !pending.is_empty() {
                    output.borrow_mut()(channel, String::from_utf8_lossy(&pending).into_owned())?;
                }
                return Ok(());
            }
            pending.extend_from_slice(&chunk[..size]);
            let mut source = pending.as_slice();
            let mut text = String::with_capacity(source.len());
            let remainder = loop {
                match std::str::from_utf8(source) {
                    Ok(valid) => {
                        text.push_str(valid);
                        break Vec::new();
                    }
                    Err(error) => {
                        let (valid, invalid) = source.split_at(error.valid_up_to());
                        text.push_str(&String::from_utf8_lossy(valid));
                        let Some(invalid_length) = error.error_len() else {
                            break invalid.to_vec();
                        };
                        text.push('\u{fffd}');
                        source = &invalid[invalid_length..];
                    }
                }
            };
            pending = remainder;
            if !text.is_empty() {
                output.borrow_mut()(channel, text)?;
            }
        }
    }

    async fn read_working_directory(path: &Path) -> ShellWorkingDirectory {
        if let Ok(Some(cwd)) = read_cwd_report(path).await {
            return ShellWorkingDirectory::Outcome(cwd);
        }
        ShellWorkingDirectory::Invalid {
            reason: "The working directory report is invalid or unreadable; the previous directory was retained.".to_owned(),
        }
    }

    async fn read_cwd_report(path: &Path) -> io::Result<Option<CommandWorkingDirectory>> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .await?;
        let info = file.metadata().await?;
        if !info.is_file() || info.len() > CWD_REPORT_MAX_BYTES as u64 {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(CWD_REPORT_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > CWD_REPORT_MAX_BYTES {
            return Ok(None);
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(None);
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        if text == CWD_REPORT_PENDING {
            return Ok(Some(CommandWorkingDirectory::Unavailable {
                reason: "The command did not report a filesystem directory.".to_owned(),
            }));
        }
        let directory = text.strip_suffix('\n').unwrap_or(text);
        Ok(
            (directory.starts_with('/') && !directory.contains('\0')).then(|| {
                CommandWorkingDirectory::Reported {
                    path: directory.to_owned(),
                }
            }),
        )
    }
}
