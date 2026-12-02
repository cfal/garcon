use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    future::Future,
    io,
    process::{ExitStatus, Stdio},
    rc::Rc,
};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_base::panic_containment::{
    PanicReport, contain_future, contain_sync, defer, test_fault,
};
use garcon_interface::{host::AgentLogger, resources::ExecutorResult};
use garcon_js::{json as js_json, trim};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    sync::watch,
    task::spawn_local,
};
use tokio_util::sync::CancellationToken;

use super::{
    child_kill_guard::{ChildKillDisarm, ChildKillGuard},
    process_control::{TerminationSignal, spawn_with_child_path},
    process_exit_fence::TerminatingProcess,
    process_input_failure::{PromptInputExitFailure, exit_code_after_input_failure},
};
use crate::{
    shared::single_query_input::capture_single_query_input_failure, spawn_failure::spawn_failure,
};

pub fn spawn_command(
    binary: &str,
    child_path: Option<&OsStr>,
    stdin: fn() -> Stdio,
    configure: impl Fn(&mut Command),
) -> ExecutorResult<Child> {
    spawn_with_child_path(binary, child_path, |command| {
        configure(command);
        command
            .stdin(stdin())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
    })
    .map_err(|error| spawn_failure(binary, error).into())
}

pub async fn collect_output(
    mut child: Child,
    input: Option<&str>,
    provider: &'static str,
    command: &str,
) -> ExecutorResult<String> {
    let mut stdin = child.stdin.take();
    let (output, input_failure) = tokio::join!(child.wait_with_output(), async move {
        capture_single_query_input_failure(stdin.as_mut(), input, provider).await
    });
    let output = output?;
    let stdout = decode_output(
        exit_code(output.status),
        &output.stdout,
        &output.stderr,
        command,
    )?;
    if let Some(error) = input_failure {
        return Err(error);
    }
    Ok(stdout)
}

pub fn decode_output(
    code: i32,
    stdout: &[u8],
    stderr: &[u8],
    command: &str,
) -> ExecutorResult<String> {
    let stdout = String::from_utf8_lossy(stdout);
    let stdout = stdout.strip_prefix('\u{feff}').unwrap_or(&stdout);
    let stderr = String::from_utf8_lossy(stderr);
    check_exit(
        code,
        stdout,
        stderr.strip_prefix('\u{feff}').unwrap_or(&stderr),
        command,
    )?;
    Ok(stdout.to_owned())
}

pub fn check_exit(code: i32, stdout: &str, stderr: &str, command: &str) -> ExecutorResult<()> {
    if code == 0 {
        return Ok(());
    }
    let details = trim(if stderr.is_empty() { stdout } else { stderr });
    Err(if details.is_empty() {
        format!("{command} failed with code {code}")
    } else {
        format!("{command} failed with code {code}: {details}")
    }
    .into())
}

pub struct StreamingCommand {
    kill_on_unwind: Option<ChildKillGuard>,
    child: Child,
}

impl StreamingCommand {
    pub fn new(child: Child) -> Self {
        let kill_on_unwind = child.id().map(ChildKillGuard::new_process);
        Self {
            child,
            kill_on_unwind,
        }
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn supervise(
        mut self,
        missing_stdout: &'static str,
    ) -> ExecutorResult<(Rc<CommandChild>, CommandReaders)> {
        let stdout = self.child.stdout.take().ok_or(missing_stdout)?;
        let stderr = self.child.stderr.take();
        let child = Rc::new(CommandChild::supervise(
            self.child,
            self.kill_on_unwind
                .as_ref()
                .map(ChildKillGuard::disarm_handle),
        ));
        Ok((
            child,
            CommandReaders {
                stdout,
                stderr,
                kill_on_unwind: self.kill_on_unwind,
            },
        ))
    }
}

pub struct CommandDiagnostics {
    pub provider: &'static str,
    pub stdout_site: &'static str,
    pub abandoned_reader_site: &'static str,
    pub termination_site: &'static str,
}

pub struct CommandReaders {
    stdout: ChildStdout,
    stderr: Option<ChildStderr>,
    kill_on_unwind: Option<ChildKillGuard>,
}

impl CommandReaders {
    pub fn start<F: Future<Output = ()> + 'static>(
        self,
        diagnostics: &'static CommandDiagnostics,
        logger: Rc<dyn AgentLogger>,
        reader: impl FnOnce(ChildStdout) -> F + 'static,
        session_id: impl Fn() -> Value + Clone + 'static,
        abandoned: impl FnOnce(Option<&PanicReport>) + 'static,
    ) {
        let Self {
            stdout,
            stderr,
            kill_on_unwind,
        } = self;
        let failure = Rc::new(RefCell::new(None::<PanicReport>));
        let abandoned = defer({
            let failure = failure.clone();
            move || {
                let report = failure.borrow_mut().take();
                let _ = contain_sync(diagnostics.abandoned_reader_site, || {
                    abandoned(report.as_ref())
                });
            }
        });
        // Drops the kill guard before settlement, including when the task is never polled.
        let guards = (kill_on_unwind, abandoned);
        spawn_local({
            let logger = logger.clone();
            let session_id = session_id.clone();
            async move {
                let guards = guards;
                match contain_future(diagnostics.stdout_site, reader(stdout)).await {
                    Ok(()) => {
                        guards.0.iter().for_each(ChildKillGuard::disarm);
                        guards.1.disarm();
                    }
                    Err(report) => {
                        drop(guards.0);
                        failure.replace(Some(report));
                        if let Some(report) = &*failure.borrow() {
                            report.log_agent(
                                logger.as_ref(),
                                &format!("{} stdout reader failed.", diagnostics.provider),
                                &[("sessionId", session_id())],
                            );
                        }
                    }
                }
            }
        });
        if let Some(mut stderr) = stderr {
            // Stderr keeps the launch ID; reader failures name the current ID.
            let session_id = session_id();
            spawn_local(async move {
                let message = format!("{} stderr output.", diagnostics.provider);
                let mut buffer = [0; 4096];
                while let Ok(count @ 1..) = stderr.read(&mut buffer).await {
                    for line in String::from_utf8_lossy(&buffer[..count]).split('\n') {
                        if !trim(line).is_empty() {
                            logger.info(&message, Some(&session_fields(&session_id)));
                        }
                    }
                }
            });
        }
    }
}

pub struct JsonLineReader {
    stdout: BufReader<ChildStdout>,
    bytes: Vec<u8>,
    strip_bom: bool,
}

impl JsonLineReader {
    pub fn new(stdout: ChildStdout) -> Self {
        Self {
            stdout: BufReader::new(stdout),
            bytes: Vec::new(),
            strip_bom: false,
        }
    }

    pub fn strip_initial_bom(mut self) -> Self {
        self.strip_bom = true;
        self
    }

    pub async fn next(&mut self) -> io::Result<Option<serde_json::Result<Value>>> {
        loop {
            self.bytes.clear();
            self.stdout.read_until(b'\n', &mut self.bytes).await?;
            if !self.bytes.ends_with(b"\n") {
                return Ok(None);
            }
            let text = String::from_utf8_lossy(&self.bytes);
            let text = if std::mem::take(&mut self.strip_bom) {
                text.strip_prefix('\u{feff}').unwrap_or(&text)
            } else {
                &text
            };
            if !trim(text).is_empty() {
                return Ok(Some(js_json::parse(text)));
            }
        }
    }
}

/// Terminates on cancellation, but leaves the sender in charge of settling the write.
pub async fn send_prompt<T>(
    signal: Option<&CancellationToken>,
    send: impl Future<Output = T>,
    terminate: impl FnOnce(),
) -> T {
    tokio::pin!(send);
    match signal {
        None => send.await,
        Some(signal) => tokio::select! {
            biased;
            () = signal.cancelled() => {
                terminate();
                send.await
            }
            result = &mut send => result,
        },
    }
}

pub type Termination = Shared<LocalBoxFuture<'static, Result<bool, String>>>;

pub fn start_termination(
    slot: &RefCell<Option<Termination>>,
    settled: impl Future<Output = bool> + 'static,
    diagnostics: &'static CommandDiagnostics,
    logger: Rc<dyn AgentLogger>,
    session_id: String,
) -> Termination {
    // Contains the termination before sharing it so its failure settles every waiter.
    let termination = contain_future(diagnostics.termination_site, {
        let (logger, session_id) = (logger.clone(), session_id.clone());
        async move {
            let exited = settled.await;
            test_fault::maybe_panic(diagnostics.termination_site);
            if !exited {
                logger.error(
                    &format!(
                        "{} process exit unconfirmed after SIGKILL.",
                        diagnostics.provider
                    ),
                    Some(&session_fields(&json!(session_id))),
                );
            }
            exited
        }
    })
    .map(move |contained| {
        contained.map_err(|report| {
            report.log_agent(
                logger.as_ref(),
                &format!("{} process termination failed", diagnostics.provider),
                &[("sessionId", json!(session_id))],
            );
            report.summary()
        })
    })
    .boxed_local()
    .shared();
    slot.replace(Some(termination.clone()));
    spawn_local(termination.clone());
    termination
}

fn session_fields(session_id: &Value) -> indexmap::IndexMap<String, js_json::Opaque> {
    [("sessionId".to_owned(), session_id.clone().into())].into()
}

#[derive(Debug, thiserror::Error)]
#[error("Child exit was not observed")]
pub struct ExitUnobserved;

pub struct CommandChild {
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    kills: tokio::sync::mpsc::UnboundedSender<()>,
    exited: watch::Receiver<Option<i32>>,
}

impl CommandChild {
    pub fn supervise(mut child: Child, disarm: Option<ChildKillDisarm>) -> Self {
        #[cfg(unix)]
        let pid = child.id();
        #[cfg(windows)]
        let (kills, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (sender, exited) = watch::channel(None);
        spawn_local(async move {
            #[cfg(not(windows))]
            let status = child.wait().await;
            #[cfg(windows)]
            let status = loop {
                tokio::select! {
                    status = child.wait() => break status,
                    request = requests.recv() => {
                        if request.is_none() { break child.wait().await; }
                        let _ = child.start_kill();
                    }
                }
            };
            // A failed wait may already have reaped the child; never signal it after that.
            disarm.iter().for_each(ChildKillDisarm::disarm);
            if let Ok(status) = status {
                sender.send_replace(Some(exit_code(status)));
            }
        });
        Self {
            #[cfg(unix)]
            pid,
            #[cfg(windows)]
            kills,
            exited,
        }
    }

    pub async fn wait(&self) -> Result<i32, ExitUnobserved> {
        wait_exit(self.exited.clone()).await
    }

    pub async fn prompt_failure(
        &self,
        provider: &'static str,
        cause: Box<dyn std::error::Error>,
        aborted: &Cell<bool>,
        signal: Option<&CancellationToken>,
    ) -> Box<dyn std::error::Error> {
        if !aborted.get() {
            let code = exit_code_after_input_failure(self.wait()).await;
            if !aborted.get()
                && !signal.is_some_and(CancellationToken::is_cancelled)
                && let Some(code) = code
            {
                return PromptInputExitFailure {
                    provider,
                    code,
                    cause,
                }
                .into();
            }
        }
        cause
    }

    #[cfg(all(unix, any(test, feature = "test-support")))]
    pub fn with_exit_observer(pid: Option<u32>, exited: watch::Receiver<Option<i32>>) -> Self {
        Self { pid, exited }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn exit_observed(&self) -> bool {
        self.exited.borrow().is_some()
    }
}

impl TerminatingProcess for CommandChild {
    fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
        let exit = self.exited.clone();
        async move { wait_exit(exit).await.map(|_| ()).map_err(|_| ()) }.boxed_local()
    }

    fn kill(&self, signal: TerminationSignal) -> io::Result<()> {
        if self.exited.borrow().is_some() || self.exited.has_changed().is_err() {
            return Ok(());
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            super::process_control::signal_process(
                i32::try_from(pid).map_err(io::Error::other)?,
                signal,
            )?;
        }
        #[cfg(windows)]
        {
            let _ = signal;
            let _ = self.kills.send(());
        }
        Ok(())
    }
}

async fn wait_exit(mut exit: watch::Receiver<Option<i32>>) -> Result<i32, ExitUnobserved> {
    exit.wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|exit| *exit)
        .ok_or(ExitUnobserved)
}

pub fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}
