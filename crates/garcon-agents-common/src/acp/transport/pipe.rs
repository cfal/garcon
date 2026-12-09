//! The process `defaultSpawn` starts, with Bun's pipes.
//!
//! The child gets three pipes and, unlike under Bun, leads a session of its
//! own on Unix, so a kill and its exit reach its descendants. Its environment
//! is the one it is given (leaving out a variable whose value is
//! `undefined`), and `exited` resolves to 128 plus the signal.

#[cfg(unix)]
use std::cell::Cell;
use std::cell::RefCell;
use std::ffi::OsStr;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use futures::FutureExt;
use futures::future::{LocalBoxFuture, Shared};
use garcon_interface::resources::ExecutorResult;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::ChildStdin;
#[cfg(windows)]
use tokio_util::sync::CancellationToken;

use super::{
    AcpProcess, AcpSignal, AcpSpawnSpec, AcpStdin, AcpStdinHandle, ExitedFuture, StdinReport,
};
use crate::acp::errors::boxed;
#[cfg(unix)]
use crate::lifecycle::process_group::signal_unreaped_tree;
use crate::lifecycle::process_group::{ProcessGroupChild, warn_sweep_failure};
use crate::spawn_failure::spawn_failure_in_async;

type Waited = Shared<LocalBoxFuture<'static, Result<i32, Rc<io::Error>>>>;
const BUN_STDIN_CHUNK: usize = 4096;

/// `defaultSpawn`: the command over three pipes, in its working directory
/// and environment.
pub(super) async fn spawn(spec: &AcpSpawnSpec) -> ExecutorResult<Box<dyn AcpProcess>> {
    let child = match spawn_child(spec) {
        Ok(child) => child,
        Err(error) => {
            let path = path_entry(spec, "PATH").or_else(|| path_entry(spec, "Path"));
            return Err(spawn_failure_in_async(&spec.command, path, error)
                .await
                .into());
        }
    };
    Ok(from_child(child))
}

fn path_entry<'a>(spec: &'a AcpSpawnSpec, name: &str) -> Option<&'a OsStr> {
    spec.env
        .get(name)
        .and_then(Option::as_deref)
        .map(OsStr::new)
}

pub(super) fn spawn_child(spec: &AcpSpawnSpec) -> io::Result<ProcessGroupChild> {
    ProcessGroupChild::spawn_with_child_path(&spec.command, path_entry(spec, "PATH"), |command| {
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_clear();
        for (name, value) in &spec.env {
            if let Some(value) = value {
                command.env(name, value);
            }
        }
    })
}

pub(super) fn from_child(mut child: ProcessGroupChild) -> Box<dyn AcpProcess> {
    #[cfg(unix)]
    let pid = Rc::new(Cell::new(Some(child.pid())));
    #[cfg(windows)]
    let terminate = CancellationToken::new();
    let stdout = child
        .take_stdout()
        .map(|stdout| Box::new(stdout) as Box<dyn AsyncRead + Unpin>);
    let stderr = child
        .take_stderr()
        .map(|stderr| Box::new(stderr) as Box<dyn AsyncRead + Unpin>);
    let stdin = Rc::new(RefCell::new(PipeStdin {
        stdin: child.take_stdin().map(PipeWriter::new),
        buffer: Vec::new(),
        head: 0,
        written: 0,
        closed: false,
        waiters: Vec::new(),
        flush_error: None,
    }));
    let waited: Waited = {
        #[cfg(unix)]
        let pid = Rc::clone(&pid);
        #[cfg(windows)]
        let terminate = terminate.clone();
        let waited = Rc::clone(&stdin);
        let waiting: LocalBoxFuture<'static, Result<i32, Rc<io::Error>>> = Box::pin(async move {
            #[cfg(unix)]
            let status = child.reap(warn_sweep_failure).await;
            #[cfg(unix)]
            pid.set(None);
            #[cfg(windows)]
            let status = tokio::select! {
                biased;
                status = child.reap(warn_sweep_failure) => status,
                () = terminate.cancelled() => {
                    wait_after_kill(child.start_kill(), child.reap(warn_sweep_failure)).await
                }
            };
            {
                let mut stdin = waited.borrow_mut();
                stdin.closed = true;
                // Bun's sink keeps nothing for a child that exited: what it still
                // held is dropped, and its pending writes fail with EPIPE.
                stdin.buffer.clear();
                stdin.head = 0;
                for waiter in stdin.waiters.drain(..) {
                    waiter.wake();
                }
            }
            status.map(exit_code).map_err(Rc::new)
        });
        waiting.shared()
    };
    Box::new(SpawnedProcess {
        #[cfg(unix)]
        pid,
        #[cfg(windows)]
        terminate,
        stdin: Some(Rc::new(RefCell::new(PipeStdinHandle(stdin))) as AcpStdinHandle),
        stdout,
        stderr,
        waited,
    })
}

#[cfg(any(windows, test))]
async fn wait_after_kill<T>(
    kill: io::Result<()>,
    wait: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    // The child can exit between the wait poll and the signal attempt.
    let _ = kill;
    wait.await
}

struct SpawnedProcess {
    #[cfg(unix)]
    pid: Rc<Cell<Option<u32>>>,
    #[cfg(windows)]
    terminate: CancellationToken,
    stdin: Option<AcpStdinHandle>,
    stdout: Option<Box<dyn AsyncRead + Unpin>>,
    stderr: Option<Box<dyn AsyncRead + Unpin>>,
    waited: Waited,
}

impl AcpProcess for SpawnedProcess {
    fn stdin(&self) -> Option<AcpStdinHandle> {
        self.stdin.clone()
    }

    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin>> {
        self.stdout.take()
    }

    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin>> {
        self.stderr.take()
    }

    fn exited(&self) -> ExitedFuture {
        let waited = self.waited.clone();
        Box::pin(async move {
            waited
                .await
                .map_err(|error| error as Rc<dyn std::error::Error>)
                .map_err(|error| boxed(&error))
        })
    }

    fn kill(&mut self, signal: AcpSignal) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.get() {
            let _ = signal_unreaped_tree(pid, signal);
        }
        #[cfg(windows)]
        {
            let _ = signal;
            self.terminate.cancel();
        }
    }
}

/// Bun's exit status: the code, or 128 plus the signal.
fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        // INFALLIBLE: a reaped child exited by a code or by a signal.
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .expect("an exit status")
    }
    #[cfg(windows)]
    {
        // INFALLIBLE: a reaped child on Windows always exited by a code.
        status.code().expect("an exit status")
    }
}

struct PipeWriter(ChildStdin);

#[cfg(unix)]
impl PipeWriter {
    fn new(stdin: ChildStdin) -> Self {
        #[cfg(test)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: F_GETFL reads flags from the live descriptor owned by the File.
            let flags = unsafe { libc::fcntl(stdin.as_raw_fd(), libc::F_GETFL) };
            assert!(
                flags >= 0 && flags & libc::O_NONBLOCK != 0,
                "ACP stdin must not block"
            );
        }
        Self(stdin)
    }

    fn write(
        &mut self,
        bytes: &[u8],
        context: Option<&mut Context<'_>>,
    ) -> Poll<io::Result<usize>> {
        let Some(context) = context else {
            // Tokio may not have polled the reactor for the pipe's initial
            // writable event yet. The nonblocking write can still succeed.
            return match nix::unistd::write(&self.0, bytes).map_err(io::Error::from) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
                result => Poll::Ready(result),
            };
        };
        Pin::new(&mut self.0).poll_write(context, bytes)
    }
}

#[cfg(windows)]
impl PipeWriter {
    fn new(stdin: ChildStdin) -> Self {
        Self(stdin)
    }

    fn write(
        &mut self,
        bytes: &[u8],
        context: Option<&mut Context<'_>>,
    ) -> Poll<io::Result<usize>> {
        let Some(context) = context else {
            return Poll::Pending;
        };
        Pin::new(&mut self.0).poll_write(context, bytes)
    }
}

/// The write end of the child's stdin, buffered as `FileSink` is.
struct PipeStdin {
    stdin: Option<PipeWriter>,
    buffer: Vec<u8>,
    head: usize,
    written: u64,
    /// The child exited, after which Bun's sink reports `true` for a write.
    closed: bool,
    waiters: Vec<Waker>,
    flush_error: Option<io::Error>,
}

impl PipeStdin {
    /// Hands the buffered bytes to the child until it would block.
    fn push(&mut self, mut context: Option<&mut Context<'_>>) -> io::Result<()> {
        let previous = self.written;
        let result = self.push_bytes(&mut context);
        if self.written != previous || result.is_err() {
            for waiter in self.waiters.drain(..) {
                waiter.wake();
            }
        }
        result
    }

    fn push_bytes(&mut self, context: &mut Option<&mut Context<'_>>) -> io::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Ok(());
        };
        while self.head < self.buffer.len() {
            match stdin.write(&self.buffer[self.head..], context.as_deref_mut()) {
                Poll::Ready(Ok(0)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write whole buffer",
                    ));
                }
                Poll::Ready(Ok(count)) => {
                    self.head += count;
                    self.written += count as u64;
                }
                Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {}
                Poll::Ready(Err(error)) => return Err(error),
                Poll::Pending => return Ok(()),
            }
        }
        self.buffer.clear();
        self.head = 0;
        Ok(())
    }

    /// The count of bytes written once everything buffered is handed over.
    fn target(&self) -> u64 {
        self.written + (self.buffer.len() - self.head) as u64
    }
}

/// A write to the pipe, once it was accepted: its byte count, or the flush.
struct PipeWrite {
    stdin: Rc<RefCell<PipeStdin>>,
    target: u64,
    reported: Option<usize>,
}

impl Future for PipeWrite {
    type Output = io::Result<Option<usize>>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let mut stdin = self.stdin.borrow_mut();
        if stdin.written >= self.target {
            return Poll::Ready(Ok(self.reported));
        }
        if stdin.closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "broken pipe, write",
            )));
        }
        let pushed = stdin.push(Some(context));
        if stdin.written >= self.target {
            return Poll::Ready(Ok(self.reported));
        }
        pushed?;
        if !stdin
            .waiters
            .iter()
            .any(|waiter| waiter.will_wake(context.waker()))
        {
            stdin.waiters.push(context.waker().clone());
        }
        Poll::Pending
    }
}

/// `process.stdin` as the transport sees it.
struct PipeStdinHandle(Rc<RefCell<PipeStdin>>);

impl AcpStdin for PipeStdinHandle {
    fn write(&mut self, data: &[u8]) -> io::Result<StdinReport> {
        let (target, taken) = {
            let mut stdin = self.0.borrow_mut();
            if stdin.closed {
                return Ok(StdinReport::Closed);
            }
            let previous = stdin.buffer.len();
            stdin.buffer.extend_from_slice(data);
            let target = stdin.target();
            if let Err(error) = stdin.push(None) {
                let kept = previous.max(stdin.head);
                stdin.buffer.truncate(kept);
                // FileSink leaves small writes for the caller to flush.
                if data.len() < BUN_STDIN_CHUNK {
                    stdin.flush_error = Some(error);
                    return Ok(StdinReport::Accepted(Some(data.len())));
                }
                return Ok(StdinReport::Pending(Box::pin(async { Err(error) })));
            }
            (target, stdin.written >= target)
        };
        self.report(target, taken, Some(data.len()))
    }

    fn flush(&mut self) -> io::Result<StdinReport> {
        let (target, taken) = {
            let mut stdin = self.0.borrow_mut();
            if stdin.closed {
                return Ok(StdinReport::Accepted(None));
            }
            if let Some(error) = stdin.flush_error.take() {
                return Err(error);
            }
            let target = stdin.target();
            stdin.push(None)?;
            (target, stdin.written >= target)
        };
        self.report(target, taken, Some(0))
    }
}

impl PipeStdinHandle {
    /// The sink's answer once it tried to hand over the bytes up to
    /// `target`: the count `accepted`, or a future for the rest.
    fn report(&self, target: u64, taken: bool, accepted: Option<usize>) -> io::Result<StdinReport> {
        Ok(if taken {
            StdinReport::Accepted(accepted)
        } else {
            StdinReport::Pending(Box::pin(PipeWrite {
                stdin: Rc::clone(&self.0),
                target,
                reported: accepted,
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_failed_termination_still_joins_the_exit_wait() {
        let (exited, wait) = tokio::sync::oneshot::channel();
        let mut result = std::pin::pin!(wait_after_kill(
            Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            async { Ok(wait.await.unwrap()) },
        ));
        assert!(futures::poll!(&mut result).is_pending());
        exited.send(0).unwrap();
        assert_eq!(result.await.unwrap(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_an_unobserved_acp_child_kills_it() {
        use std::time::Duration;
        use tokio::{
            io::{AsyncBufReadExt, AsyncReadExt, BufReader},
            time::timeout,
        };

        let spec = AcpSpawnSpec {
            command: "sh".into(),
            args: vec!["-c".into(), "printf '%s\\n' \"$$\"; exec sleep 60".into()],
            cwd: env!("CARGO_MANIFEST_DIR").into(),
            env: std::env::vars()
                .map(|(key, value)| (key, Some(value)))
                .collect(),
        };
        let mut process = spawn(&spec).await.unwrap();
        let mut stdout = BufReader::new(process.take_stdout().unwrap());
        let mut pid = String::new();
        timeout(Duration::from_secs(3), stdout.read_line(&mut pid))
            .await
            .unwrap()
            .unwrap();
        let pid = pid.trim().parse().unwrap();
        drop(process);

        let closed = timeout(Duration::from_secs(3), stdout.read_u8()).await;
        if closed.is_err() {
            let _ = crate::lifecycle::process_control::signal_process(pid, AcpSignal::Sigkill);
        }
        assert_eq!(
            closed.unwrap().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_exit_observer_keeps_ownership_after_the_transport_drops_its_handle() {
        use std::time::Duration;
        use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

        let mut child = ProcessGroupChild::spawn(
            Command::new("sh")
                .args(["-c", "read -r line && exit 7"])
                .stdin(Stdio::piped())
                .kill_on_drop(true),
        )
        .unwrap();
        let mut stdin = child.take_stdin().unwrap();
        let process = from_child(child);
        let exit = process.exited();
        drop(process);

        stdin.write_all(b"finish\n").await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(3), exit)
                .await
                .unwrap()
                .unwrap(),
            7
        );
    }

    #[test]
    fn a_sink_whose_process_exited_reports_a_closed_write() {
        let mut handle = PipeStdinHandle(Rc::new(RefCell::new(PipeStdin {
            stdin: None,
            buffer: Vec::new(),
            head: 0,
            written: 0,
            closed: true,
            waiters: Vec::new(),
            flush_error: None,
        })));
        assert!(matches!(
            AcpStdin::write(&mut handle, b"frame\n"),
            Ok(StdinReport::Closed)
        ));
        assert!(matches!(
            AcpStdin::flush(&mut handle),
            Ok(StdinReport::Accepted(None))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pending_write_fails_with_a_broken_pipe_once_the_child_exited() {
        use std::time::Duration;
        use tokio::io::AsyncReadExt;

        // The first stage signals that it inherited stdin before the shell is killed.
        let spec = AcpSpawnSpec {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "exec 3>&1; (printf R >&3; sleep 5) | sleep 5".into(),
            ],
            cwd: std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            env: std::env::vars()
                .map(|(name, value)| (name, Some(value)))
                .collect(),
        };
        let mut process = spawn(&spec).await.unwrap();
        let mut stdout = process.take_stdout().unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), stdout.read_u8())
                .await
                .expect("the stdin holder did not start")
                .unwrap(),
            b'R',
        );
        let stdin = process.stdin().unwrap();
        // Wider than the pipe, so the sink cannot hand it over at once.
        let StdinReport::Pending(written) = stdin.borrow_mut().write(&[b'x'; 600_000]).unwrap()
        else {
            panic!("expected a pending write");
        };
        process.kill(AcpSignal::Sigterm);
        process.exited().await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(3), written)
            .await
            .expect("the pending write outlived the child")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[cfg(unix)]
    mod owned_grandchild {
        use std::time::Duration;

        use tokio::{process::Command, task::LocalSet, time::timeout};

        use super::*;
        use crate::acp::{
            shutdown::AcpShutdown,
            transport::{AcpCommand, AcpTransport, AcpTransportOptions},
        };
        use crate::test_support::{GrandchildTerm, OwnedGrandchild};

        const LIMIT: Duration = Duration::from_secs(10);

        fn shell_spec(script: &str) -> AcpSpawnSpec {
            AcpSpawnSpec {
                command: "sh".into(),
                args: vec!["-c".into(), script.into()],
                cwd: env!("CARGO_MANIFEST_DIR").into(),
                env: std::env::vars()
                    .map(|(key, value)| (key, Some(value)))
                    .collect(),
            }
        }

        #[tokio::test]
        async fn closing_a_transport_sweeps_a_term_ignoring_grandchild() {
            LocalSet::new()
                .run_until(async {
                    let grandchild = OwnedGrandchild::default();
                    let transport = AcpTransport::new(AcpTransportOptions::default())
                        .with_shutdown(AcpShutdown::default());
                    let script = grandchild.script(GrandchildTerm::Ignore, "cat > /dev/null");
                    transport.connect(&shell_spec(&script)).await.unwrap();
                    grandchild.assert_running().await;
                    transport.close();
                    grandchild.assert_gone().await;
                })
                .await;
        }

        #[tokio::test]
        async fn terminating_a_command_sweeps_a_term_ignoring_grandchild() {
            LocalSet::new()
                .run_until(async {
                    let grandchild = OwnedGrandchild::default();
                    let shutdown = AcpShutdown::default();
                    let mut command = Command::new("sh");
                    command
                        .args([
                            "-c",
                            &grandchild.script(GrandchildTerm::Ignore, "exec sleep 30"),
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    let running =
                        AcpCommand::spawn(&mut command, Some(&shutdown), Into::into).unwrap();
                    grandchild.assert_running().await;
                    running.terminate();
                    let code = timeout(LIMIT, running.wait()).await.unwrap().unwrap();
                    assert_eq!(code, 128 + libc::SIGTERM);
                    grandchild.assert_gone().await;
                })
                .await;
        }

        #[tokio::test]
        async fn dropping_an_unobserved_acp_child_kills_its_group() {
            let grandchild = OwnedGrandchild::default();
            let script = grandchild.script(GrandchildTerm::Ignore, "exec sleep 30");
            let process = spawn(&shell_spec(&script)).await.unwrap();
            grandchild.assert_running().await;
            drop(process);
            grandchild.assert_gone().await;
        }
    }
}
