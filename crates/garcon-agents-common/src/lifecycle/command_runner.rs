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
    io::AsyncReadExt,
    process::{ChildStderr, ChildStdout, Command},
    sync::watch,
    task::spawn_local,
};
use tokio_util::sync::CancellationToken;

use super::{
    child_kill_guard::{ChildKillDisarm, ChildKillGuard},
    process_control::TerminationSignal,
    process_exit_fence::TerminatingProcess,
    process_group::{ProcessGroupChild, warn_sweep_failure},
    process_input_failure::{PromptInputExitFailure, exit_code_after_input_failure},
};
use crate::{
    shared::single_query_input::capture_single_query_input_failure,
    spawn_failure::spawn_failure_async,
};

#[derive(Clone, Copy)]
pub enum CommandStdin {
    Piped,
    Null,
}

pub async fn spawn_command(
    binary: &str,
    child_path: Option<&OsStr>,
    stdin: CommandStdin,
    configure: impl Fn(&mut Command),
) -> ExecutorResult<ProcessGroupChild> {
    match ProcessGroupChild::spawn_with_child_path(binary, child_path, |command| {
        configure(command);
        command
            .stdin(match stdin {
                CommandStdin::Piped => Stdio::piped(),
                CommandStdin::Null => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
    }) {
        Ok(child) => Ok(child),
        Err(error) => Err(spawn_failure_async(binary, error).await.into()),
    }
}

pub async fn collect_output(
    mut child: ProcessGroupChild,
    input: Option<&str>,
    provider: &'static str,
    command: &str,
) -> ExecutorResult<String> {
    let mut stdin = child.take_stdin();
    let output = child.wait_with_output(warn_sweep_failure);
    let (output, input_failure) = tokio::join!(output, async move {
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

pub struct CommandDiagnostics {
    pub provider: &'static str,
    pub stdout_site: &'static str,
    pub abandoned_reader_site: &'static str,
    pub termination_site: &'static str,
}

#[must_use]
pub struct CommandReaders {
    stdout: ChildStdout,
    stderr: Option<ChildStderr>,
    kill_on_unwind: ChildKillGuard,
}

impl CommandReaders {
    pub fn supervise(
        mut child: ProcessGroupChild,
        missing_stdout: &'static str,
    ) -> ExecutorResult<(Rc<CommandChild>, Self)> {
        let readers = Self {
            stdout: child.take_stdout().ok_or(missing_stdout)?,
            stderr: child.take_stderr(),
            kill_on_unwind: ChildKillGuard::new_process_group(child.pid()),
        };
        let disarm = readers.kill_on_unwind.disarm_handle();
        Ok((
            Rc::new(CommandChild::supervise(child, Some(disarm))),
            readers,
        ))
    }

    pub fn start<F: Future<Output = ()> + 'static>(
        self,
        diagnostics: &'static CommandDiagnostics,
        logger: Rc<dyn AgentLogger>,
        reader: impl FnOnce(ChildStdout) -> F + 'static,
        session_id: impl FnOnce() -> String + Clone + 'static,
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
                        guards.0.disarm();
                        guards.1.disarm();
                    }
                    Err(report) => {
                        drop(guards.0);
                        failure.replace(Some(report));
                        if let Some(report) = &*failure.borrow() {
                            report.log_agent(
                                logger.as_ref(),
                                &format!("{} stdout reader failed.", diagnostics.provider),
                                &[("sessionId", Value::String(session_id()))],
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

pub type Termination = Shared<LocalBoxFuture<'static, Result<bool, String>>>;

pub fn start_termination<F: Future<Output = bool> + 'static>(
    slot: &RefCell<Option<Termination>>,
    diagnostics: &'static CommandDiagnostics,
    logger: Rc<dyn AgentLogger>,
    begin: impl FnOnce() -> Option<(String, F)>,
) -> Termination {
    if let Some(termination) = slot.borrow().clone() {
        return termination;
    }
    let Some((session_id, settled)) = begin() else {
        return async { Ok(true) }.boxed_local().shared();
    };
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
                    Some(&session_fields(&session_id)),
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
                &[("sessionId", Value::String(session_id))],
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

fn session_fields(session_id: &str) -> indexmap::IndexMap<String, js_json::Opaque> {
    [("sessionId".to_owned(), json!(session_id).into())].into()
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
    pub fn supervise(mut child: ProcessGroupChild, disarm: Option<ChildKillDisarm>) -> Self {
        #[cfg(unix)]
        let pid = Some(child.pid());
        #[cfg(windows)]
        let (kills, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (sender, exited) = watch::channel(None);
        spawn_local(async move {
            #[cfg(not(windows))]
            let status = child.reap(warn_sweep_failure).await;
            #[cfg(windows)]
            let status = loop {
                tokio::select! {
                    status = child.reap(warn_sweep_failure) => break status,
                    request = requests.recv() => {
                        if request.is_none() { break child.reap(warn_sweep_failure).await; }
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

    /// `pid` must lead its own process group.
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
            super::process_group::signal_unreaped_tree(pid, signal)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::lifecycle::process_exit_fence::{ProcessExitFence, TerminationTimings};
    use crate::test_support::RecordingLogger;
    #[cfg(unix)]
    use crate::test_support::{GrandchildTerm, OwnedGrandchild};
    use std::{future::ready, time::Duration};
    use tokio::{sync::oneshot, task::LocalSet, time::timeout};

    const LIMIT: Duration = Duration::from_secs(5);
    const DIAGNOSTICS: CommandDiagnostics = CommandDiagnostics {
        provider: "Synthetic CLI",
        stdout_site: "command_runner.reader",
        abandoned_reader_site: "command_runner.abandoned",
        termination_site: "command_runner.termination",
    };

    #[cfg(unix)]
    async fn spawn_shell(script: &str) -> ProcessGroupChild {
        let path = std::env::var_os("PATH");
        spawn_command("sh", path.as_deref(), CommandStdin::Piped, |command| {
            command.args(["-c", script]).envs(std::env::vars_os());
        })
        .await
        .unwrap()
    }

    #[cfg(unix)]
    async fn parked_child(
        grandchild: &OwnedGrandchild,
    ) -> (
        ProcessGroupChild,
        tokio::process::ChildStdin,
        CommandReaders,
    ) {
        let mut child = spawn_shell(&grandchild.script(GrandchildTerm::Ignore, "read line")).await;
        let stdin = child.take_stdin().unwrap();
        let readers = CommandReaders {
            stdout: child.take_stdout().unwrap(),
            stderr: None,
            kill_on_unwind: ChildKillGuard::new_process_group(child.pid()),
        };
        (child, stdin, readers)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unpolled_reader_drop_kills_the_child() {
        // Keeping the child outside the LocalSet isolates the reader's kill guard.
        let grandchild = OwnedGrandchild::default();
        let (mut child, _stdin, readers) = parked_child(&grandchild).await;
        grandchild.assert_running().await;
        let (polled, started) = oneshot::channel();
        let local = LocalSet::new();
        local
            .run_until(async {
                readers.start(
                    &DIAGNOSTICS,
                    Rc::new(RecordingLogger::default()),
                    |_| async { polled.send(()).unwrap() },
                    String::new,
                    |_| {},
                );
            })
            .await;
        drop(local);

        assert!(
            timeout(LIMIT, started).await.unwrap().is_err(),
            "reader was already polled"
        );
        let status = timeout(LIMIT, child.reap(warn_sweep_failure))
            .await
            .expect("reader left the child running")
            .unwrap();
        assert_eq!(exit_code(status), 128 + libc::SIGKILL);
        grandchild.assert_gone().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn suspended_reader_drop_settles_the_turn() {
        let grandchild = OwnedGrandchild::default();
        let (_child, _stdin, readers) = parked_child(&grandchild).await;
        let (polled, started) = oneshot::channel();
        let (settle, settled) = oneshot::channel();
        let local = LocalSet::new();
        local
            .run_until(async {
                readers.start(
                    &DIAGNOSTICS,
                    Rc::new(RecordingLogger::default()),
                    |_| async {
                        polled.send(()).unwrap();
                        std::future::pending::<()>().await;
                    },
                    String::new,
                    |report| {
                        settle.send(report.is_none()).unwrap();
                    },
                );
                timeout(LIMIT, started).await.unwrap().unwrap();
            })
            .await;
        drop(local);

        assert!(
            timeout(LIMIT, settled)
                .await
                .unwrap()
                .expect("dropped reader must settle without a panic report")
        );
    }

    #[tokio::test]
    async fn termination_contains_a_panic_before_sharing() {
        LocalSet::new()
            .run_until(async {
                let slot = RefCell::new(None);
                let logger = Rc::new(RecordingLogger::default());
                let (release, parked) = oneshot::channel();
                let first = start_termination(&slot, &DIAGNOSTICS, logger.clone(), || {
                    Some(("synthetic".to_owned(), async {
                        parked.await.unwrap();
                        panic!("synthetic exit panic");
                    }))
                });
                let second = start_termination(&slot, &DIAGNOSTICS, logger.clone(), || {
                    Some(("unexpected restart".to_owned(), ready(true)))
                });
                release.send(()).unwrap();

                let (first, second) = timeout(LIMIT, async { tokio::join!(first, second) })
                    .await
                    .unwrap();
                assert_eq!(
                    first,
                    Err("command_runner.termination panicked: synthetic exit panic".to_owned())
                );
                assert_eq!(second, first);
                assert!(logger.has(|message, fields| message
                    == "Synthetic CLI process termination failed"
                    && fields["sessionId"] == "synthetic"));
            })
            .await;
    }

    #[cfg(unix)]
    async fn terminate_session(script: String, grandchild: &OwnedGrandchild, term_ms: u64) -> bool {
        let child = Rc::new(CommandChild::supervise(spawn_shell(&script).await, None));
        grandchild.assert_running().await;
        let exits = ProcessExitFence::new(TerminationTimings {
            term_ms,
            kill_ms: 5_000,
        });
        timeout(LIMIT, exits.terminate("synthetic session", child, || {}))
            .await
            .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminating_a_session_sweeps_a_term_ignoring_grandchild() {
        LocalSet::new()
            .run_until(async {
                let grandchild = OwnedGrandchild::default();
                let script = grandchild.script(GrandchildTerm::Ignore, "read line");
                assert!(terminate_session(script, &grandchild, 5_000).await);
                grandchild.assert_gone().await;
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_term_ignoring_session_group_is_killed_after_the_grace() {
        LocalSet::new()
            .run_until(async {
                let grandchild = OwnedGrandchild::default();
                let script = format!(
                    "trap '' TERM\n{}",
                    grandchild.script(GrandchildTerm::Default, "read line")
                );
                assert!(terminate_session(script, &grandchild, 200).await);
                grandchild.assert_gone().await;
            })
            .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn collected_output_ends_with_the_leader_and_sweeps_its_group() {
        let grandchild = OwnedGrandchild::default();
        let child = spawn_shell(&grandchild.script(
            GrandchildTerm::Ignore,
            "IFS= read -r input; printf '%s' \"$input\"",
        ))
        .await;
        let output = timeout(
            LIMIT,
            collect_output(
                child,
                Some("synthetic input\n"),
                "Synthetic",
                "Synthetic CLI",
            ),
        )
        .await
        .expect("a grandchild kept the output open")
        .unwrap();
        assert_eq!(output, "synthetic input");
        grandchild.assert_gone().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_collection_kills_the_group() {
        let grandchild = OwnedGrandchild::default();
        let child = spawn_shell(&grandchild.script(GrandchildTerm::Ignore, "exec sleep 30")).await;
        grandchild.assert_running().await;
        let collected = timeout(
            Duration::from_millis(200),
            collect_output(child, None, "Synthetic", "Synthetic CLI"),
        )
        .await;
        assert!(collected.is_err());
        grandchild.assert_gone().await;
    }
}
