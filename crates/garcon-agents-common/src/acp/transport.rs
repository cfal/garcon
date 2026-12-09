//! Ports `server-agents/common/src/acp/transport.ts` (TypeScript reference).
//!
//! The child process sits behind [`AcpProcess`], which reports a write to the
//! child's stdin as Bun's `FileSink` does: the bytes it took at once, or a
//! promise for the rest. The transport keeps the original's order of sends,
//! replies, output held during a confirmed send, and exit.

mod pipe;

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::future::Future;
use std::io;
use std::rc::{Rc, Weak};
use std::time::Duration;

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_base::{
    listener_set::ListenerSet,
    log::create_logger,
    panic_containment::{ScopeGuard, contain_future, contain_sync, test_fault},
    subscription::Subscription,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::json::{Opaque, is_truthy, stringify};
use garcon_js::{number_to_string, trim};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Notify, oneshot};
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::sleep;

use super::errors::{AcpRpcError, boxed, plain_error, shared, shared_error};
use super::protocol::{AcpJsonRpcId, AcpJsonRpcMessage};
use super::shutdown::{AcpChild, AcpShutdown};
use super::timers::delay;
use crate::lifecycle::process_exit_fence::TerminatingProcess;
use crate::lifecycle::process_group::ProcessGroupChild;
use crate::lifecycle::stdout_frame::{StdoutFrameTooLarge, append_stdout_frame};

const DEFAULT_REQUEST_TIMEOUT_MS: f64 = 120_000.0;
const MAX_OUTPUT_DURING_SEND: usize = 4 * 1024 * 1024;
const READ_CHUNK: usize = 64 * 1024;
const MAX_OUTPUT_LINE_BYTES: usize = 16 * 1024 * 1024;
const STDOUT_EXIT_DRAIN_LIMIT: Duration = Duration::from_millis(100);

pub use crate::lifecycle::process_control::TerminationSignal as AcpSignal;

/// What the child's stdin reported for a write or a flush, as Bun's `FileSink`
/// reports it.
pub enum StdinReport {
    /// The sink took the bytes at once: their count, or nothing.
    Accepted(Option<usize>),
    /// The input closed with the process, and the sink reports success
    /// without a count.
    Closed,
    /// The sink took the bytes and reports when it wrote them.
    Pending(LocalBoxFuture<'static, io::Result<Option<usize>>>),
}

/// The stdin of an ACP process.
pub trait AcpStdin {
    /// `stdin.write(data)`.
    fn write(&mut self, data: &[u8]) -> io::Result<StdinReport>;
    /// `stdin.flush()`; a flush that throws does so here.
    fn flush(&mut self) -> io::Result<StdinReport>;
}

pub type AcpStdinHandle = Rc<RefCell<dyn AcpStdin>>;

/// `exited`: the process's exit code, 128 plus the signal for a signal exit.
pub type ExitedFuture = LocalBoxFuture<'static, ExecutorResult<i32>>;

/// A child process speaking ACP on its standard streams.
pub trait AcpProcess {
    /// The pipe to the process's stdin, for as long as it has one.
    fn stdin(&self) -> Option<AcpStdinHandle>;
    /// Takes the process's stdout, once.
    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin>>;
    /// Takes the process's stderr, once.
    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin>>;
    fn exited(&self) -> ExitedFuture;
    fn kill(&mut self, signal: AcpSignal);
}

type ProcessExit = Shared<LocalBoxFuture<'static, Result<i32, Rc<dyn Error>>>>;

const EXIT_SITE: &str = "acp.transport.exit";
const EXIT_OBSERVE_SITE: &str = "acp.transport.exit.observe";

struct TransportProcess {
    process: RefCell<Box<dyn AcpProcess>>,
    exit: ProcessExit,
}

impl TransportProcess {
    fn new(process: Box<dyn AcpProcess>) -> Rc<Self> {
        // The exit is contained before it is shared, so a panic while it is
        // observed reaches every waiter as a failed wait instead of poisoning
        // the exit for all of them.
        let exited = process.exited();
        let exit = contain_future(EXIT_SITE, async move {
            test_fault::maybe_panic(EXIT_OBSERVE_SITE);
            let result = exited.await;
            test_fault::maybe_panic(EXIT_SITE);
            result
        })
        .map(|contained| {
            contained
                .unwrap_or_else(|report| {
                    report.log(
                        &create_logger("acp:transport"),
                        "ACP process exit observation panicked",
                    );
                    Err(report.summary().into())
                })
                .map_err(Rc::<dyn Error>::from)
        })
        .boxed_local()
        .shared();
        Rc::new(Self {
            process: RefCell::new(process),
            exit,
        })
    }

    fn wait(&self) -> ExitedFuture {
        Box::pin(
            self.exit
                .clone()
                .map(|result| result.map_err(|error| boxed(&error))),
        )
    }

    fn stdin(&self) -> Option<AcpStdinHandle> {
        self.process.borrow().stdin()
    }
}

impl TerminatingProcess for TransportProcess {
    fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
        let exited = self.exit.clone();
        Box::pin(async move { exited.await.map(|_| ()).map_err(|_| ()) })
    }

    fn kill(&self, signal: AcpSignal) -> io::Result<()> {
        self.process.borrow_mut().kill(signal);
        Ok(())
    }
}

pub struct AcpCommand {
    process: Rc<TransportProcess>,
    child: Option<Rc<AcpChild>>,
}

impl AcpCommand {
    pub fn spawn(
        command: &mut Command,
        shutdown: Option<&AcpShutdown>,
        spawn_error: impl FnOnce(io::Error) -> Box<dyn Error>,
    ) -> ExecutorResult<Self> {
        if let Some(shutdown) = shutdown {
            shutdown.assert_open()?;
        }
        let spawned = ProcessGroupChild::spawn(command).map_err(spawn_error)?;
        let process = TransportProcess::new(pipe::from_child(spawned));
        let child = shutdown.map(|scope| scope.register(process.clone()));
        Ok(Self { process, child })
    }

    pub fn take_stdout(&self) -> Option<Box<dyn AsyncRead + Unpin>> {
        self.process.process.borrow_mut().take_stdout()
    }

    pub fn take_stderr(&self) -> Option<Box<dyn AsyncRead + Unpin>> {
        self.process.process.borrow_mut().take_stderr()
    }

    pub fn wait(&self) -> ExitedFuture {
        self.process.wait()
    }

    pub fn terminate(&self) {
        if let Some(child) = &self.child {
            child.terminate(AcpSignal::Sigterm);
        } else {
            let _ = self.process.kill(AcpSignal::Sigterm);
        }
    }
}

impl Drop for AcpCommand {
    fn drop(&mut self) {
        // Only an observed exit spares the child; a failed observation did
        // not confirm one.
        if let Some(child) = &self.child
            && !matches!(self.process.exit.peek(), Some(Ok(_)))
        {
            child.terminate(AcpSignal::Sigterm);
        }
    }
}

/// How to start the agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpSpawnSpec {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    /// The process's whole environment; `None` leaves a variable out.
    pub env: BTreeMap<String, Option<String>>,
}

pub type AcpSpawn = Rc<dyn Fn(&AcpSpawnSpec) -> ExecutorResult<Box<dyn AcpProcess>>>;

/// The answer to a request: its result, or the error it failed with.
#[derive(Clone, Copy)]
pub enum AcpReply<'a> {
    Result(&'a Value),
    Error(&'a (dyn Error + 'static)),
}

/// Runs once the request's frame is written.
pub type SentCallback = Rc<dyn Fn() -> ExecutorResult<()>>;

/// Runs at the wire boundary, before later frames in the same read can change
/// session state.
pub type ReplyCallback = Rc<dyn Fn(AcpReply<'_>) -> ExecutorResult<()>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpOutputDuringWrite {
    Hold,
    Stream,
}

#[derive(Default)]
pub struct AcpRequestOptions {
    pub on_sent: Option<SentCallback>,
    pub on_reply: Option<ReplyCallback>,
    pub output_during_write: Option<AcpOutputDuringWrite>,
    /// Overrides the transport default for one request; 0 disables it.
    pub timeout_ms: Option<f64>,
}

#[derive(Default)]
pub struct AcpTransportOptions {
    pub spawn: Option<AcpSpawn>,
    pub request_timeout_ms: Option<f64>,
}

/// A listener to the process's messages.
type AcpRpcListener = dyn Fn(&AcpJsonRpcMessage) -> ExecutorResult<()>;
/// A listener to the process's stderr and to the transport's own diagnostics.
type AcpStderrListener = dyn Fn(&str);
/// A listener to the process's exit.
type AcpExitListener = dyn Fn(i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    Stdout,
    Stderr,
}

struct HeldOutput {
    stream: Stream,
    value: Option<Vec<u8>>,
}

/// The answer to a request, once it settles.
type Settled = Result<Value, Rc<dyn Error>>;

struct PendingRequest {
    on_reply: Option<ReplyCallback>,
    settle: oneshot::Sender<Settled>,
    timer: Option<JoinHandle<()>>,
}

struct TransportState {
    process: Option<Rc<TransportProcess>>,
    child: Option<Rc<AcpChild>>,
    generation: u64,
    next_id: u64,
    pending: Vec<(AcpJsonRpcId, PendingRequest)>,
    send_timers: Vec<(u64, JoinHandle<()>)>,
    output_holds: usize,
    held_output: Vec<HeldOutput>,
    held_bytes: usize,
    release_exit: Option<oneshot::Sender<()>>,
    exit_code: Option<i32>,
    next_timer: u64,
}

#[derive(Default)]
struct Listeners {
    rpc: ListenerSet<AcpRpcListener>,
    stderr: ListenerSet<AcpStderrListener>,
    exit: ListenerSet<AcpExitListener>,
}

struct TransportInner {
    /// The transport's own handle, for the tasks it starts.
    me: OnceCell<Weak<TransportInner>>,
    spawn: Option<AcpSpawn>,
    request_timeout_ms: f64,
    max_line_bytes: usize,
    shutdown: OnceCell<AcpShutdown>,
    state: RefCell<TransportState>,
    listeners: Listeners,
    stdout_lines: RefCell<LineBuffer>,
    stderr_lines: RefCell<LineBuffer>,
    /// Wakes the exit drain each time the transport disconnects.
    disconnected: Notify,
}

/// A JSON-RPC connection to one agent process over its standard streams.
pub struct AcpTransport(Rc<TransportInner>);

impl AcpTransport {
    pub fn new(options: AcpTransportOptions) -> Self {
        Self::with_line_limit(options, MAX_OUTPUT_LINE_BYTES)
    }

    fn with_line_limit(options: AcpTransportOptions, max_line_bytes: usize) -> Self {
        let inner = Rc::new(TransportInner {
            me: OnceCell::new(),
            spawn: options.spawn,
            request_timeout_ms: options
                .request_timeout_ms
                .unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS),
            max_line_bytes,
            shutdown: OnceCell::new(),
            state: RefCell::new(TransportState {
                process: None,
                child: None,
                generation: 0,
                next_id: 1,
                pending: Vec::new(),
                send_timers: Vec::new(),
                output_holds: 0,
                held_output: Vec::new(),
                held_bytes: 0,
                release_exit: None,
                exit_code: None,
                next_timer: 0,
            }),
            listeners: Listeners::default(),
            stdout_lines: RefCell::new(LineBuffer::new()),
            stderr_lines: RefCell::new(LineBuffer::new()),
            disconnected: Notify::new(),
        });
        // INFALLIBLE: the handle is set once, before anyone else holds the transport.
        assert!(inner.me.set(Rc::downgrade(&inner)).is_ok());
        Self(inner)
    }

    pub fn with_shutdown(self, shutdown: AcpShutdown) -> Self {
        self.0.shutdown.get_or_init(|| shutdown);
        self
    }

    pub fn is_connected(&self) -> bool {
        self.0.state.borrow().process.is_some()
    }

    /// Starts the process and its readers; a connected transport ignores a
    /// second call.
    pub async fn connect(&self, spec: &AcpSpawnSpec) -> ExecutorResult<()> {
        if let Some(shutdown) = self.0.shutdown.get() {
            shutdown.assert_open()?;
        }
        if self.0.state.borrow().process.is_some() {
            return Ok(());
        }
        self.0.state.borrow_mut().exit_code = None;
        let mut process = match &self.0.spawn {
            Some(spawn) => spawn(spec)?,
            None => pipe::spawn(spec).await?,
        };
        self.0.stdout_lines.replace(LineBuffer::new());
        self.0.stderr_lines.replace(LineBuffer::new());
        let stdout = process.take_stdout();
        let stderr = process.take_stderr();
        let process = TransportProcess::new(process);
        let exited = process.wait();
        let child = self
            .0
            .shutdown
            .get()
            .map(|scope| scope.register(process.clone()));
        let generation = {
            let mut state = self.0.state.borrow_mut();
            state.generation += 1;
            state.process = Some(process);
            state.child = child;
            state.generation
        };
        let stdout =
            stdout.map(|reader| self.0.spawn_read_lines(Stream::Stdout, reader, generation));
        if let Some(reader) = stderr {
            drop(self.0.spawn_read_lines(Stream::Stderr, reader, generation));
        }
        self.0.spawn_watch_exit(exited, generation, stdout);
        Ok(())
    }

    /// Sends a request and returns the answer of its reply. The frame is
    /// written when this is called; `timeoutMs` overrides the transport default
    /// for one request, and 0 disables it.
    pub fn request(
        &self,
        method: &str,
        params: Option<Value>,
        options: AcpRequestOptions,
    ) -> impl Future<Output = ExecutorResult<Value>> + use<> {
        let id = {
            let mut state = self.0.state.borrow_mut();
            let id = AcpJsonRpcId::Number(state.next_id as f64);
            state.next_id += 1;
            id
        };
        let timeout_ms = options.timeout_ms.unwrap_or(self.0.request_timeout_ms);
        let (settle, settled) = oneshot::channel();
        let timer = (timeout_ms > 0.0).then(|| {
            let id = id.clone();
            let transport = Rc::downgrade(&self.0);
            let error = shared_error(format!(
                "ACP request timed out after {timeout}ms: {method}",
                timeout = number_to_string(timeout_ms)
            ));
            let deadline = sleep(delay(timeout_ms));
            spawn_local(async move {
                deadline.await;
                if let Some(transport) = transport.upgrade() {
                    transport.settle_pending(&id, Err(error));
                }
            })
        });
        let sent = options.on_sent.map(|on_sent| -> SentCallback {
            let id = id.clone();
            let transport = Rc::downgrade(&self.0);
            Rc::new(move || {
                let Some(transport) = transport.upgrade() else {
                    return Ok(());
                };
                // A request that timed out before its flush is no longer sent.
                if transport.has_pending(&id) {
                    on_sent()?;
                }
                Ok(())
            })
        });
        self.0.state.borrow_mut().pending.push((
            id.clone(),
            PendingRequest {
                on_reply: options.on_reply,
                settle,
                timer,
            },
        ));
        let mut message = vec![
            ("jsonrpc", Value::String("2.0".to_owned())),
            ("id", id_value(&id)),
            ("method", Value::String(method.to_owned())),
        ];
        if let Some(params) = params {
            message.push(("params", params));
        }
        let written = self.0.write(
            frame(message),
            sent,
            options
                .output_during_write
                .unwrap_or(AcpOutputDuringWrite::Hold),
        );
        if let Err(error) = written {
            self.0.settle_pending(&id, Err(Rc::from(error)));
        }
        async move {
            match settled.await {
                Ok(Ok(result)) => Ok(result),
                Ok(Err(error)) => Err(boxed(&error)),
                // The transport is gone with the request unanswered.
                Err(_) => Err(plain_error("ACP transport closed")),
            }
        }
    }

    pub fn notify(&self, method: &str, params: Option<Value>) -> ExecutorResult<()> {
        let mut message = vec![
            ("jsonrpc", Value::String("2.0".to_owned())),
            ("method", Value::String(method.to_owned())),
        ];
        if let Some(params) = params {
            message.push(("params", params));
        }
        self.0
            .write(frame(message), None, AcpOutputDuringWrite::Hold)
    }

    pub fn respond(&self, id: AcpJsonRpcId, result: Value) -> ExecutorResult<()> {
        self.0.write(
            frame(vec![
                ("jsonrpc", Value::String("2.0".to_owned())),
                ("id", id_value(&id)),
                ("result", result),
            ]),
            None,
            AcpOutputDuringWrite::Hold,
        )
    }

    pub fn respond_error(
        &self,
        id: AcpJsonRpcId,
        code: f64,
        message: &str,
        data: Option<Value>,
    ) -> ExecutorResult<()> {
        let mut error = vec![
            ("code", Value::from(code)),
            ("message", Value::String(message.to_owned())),
        ];
        if let Some(data) = data {
            error.push(("data", data));
        }
        self.0.write(
            frame(vec![
                ("jsonrpc", Value::String("2.0".to_owned())),
                ("id", id_value(&id)),
                ("error", object(error)),
            ]),
            None,
            AcpOutputDuringWrite::Hold,
        )
    }

    /// Closes the transport with `ACP transport closed` and terminates the
    /// process.
    pub fn close(&self) {
        self.0
            .close_with_error(shared_error("ACP transport closed"), AcpSignal::Sigterm);
    }

    pub fn on_rpc_message(
        &self,
        callback: impl Fn(&AcpJsonRpcMessage) -> ExecutorResult<()> + 'static,
    ) -> Subscription {
        self.0.listeners.rpc.subscribe(Rc::new(callback))
    }

    pub fn on_stderr(&self, callback: impl Fn(&str) + 'static) -> Subscription {
        self.0.listeners.stderr.subscribe(Rc::new(callback))
    }

    /// A listener attached after the process exited still hears of it, so a
    /// watcher added after the last awaited reply cannot miss a death.
    pub fn on_exit(&self, callback: impl Fn(i32) + 'static) -> Subscription {
        let exit_code = self.0.state.borrow().exit_code;
        if let Some(exit_code) = exit_code {
            // The task is the original's microtask: it runs from the local
            // queue without a turn of the I/O driver ahead of it.
            let delivery = spawn_local(async move {
                deliver_exit(&callback, exit_code);
            });
            return Subscription::new(move || delivery.abort());
        }
        self.0.listeners.exit.subscribe(Rc::new(callback))
    }
}

/// `JSON.stringify(payload)` followed by the frame's newline.
fn frame(message: Vec<(&str, Value)>) -> Vec<u8> {
    let payload = object(message);
    let mut frame = stringify(&payload).into_bytes();
    frame.push(b'\n');
    frame
}

fn object(entries: Vec<(&str, Value)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn id_value(id: &AcpJsonRpcId) -> Value {
    match id {
        AcpJsonRpcId::Number(number) => Value::from(*number),
        AcpJsonRpcId::String(text) => Value::String(text.clone()),
    }
}

impl TransportInner {
    /// The transport's own weak handle, for a task that outlives a call.
    fn weak(&self) -> Weak<Self> {
        match self.me.get() {
            Some(me) => Weak::clone(me),
            // INFALLIBLE: the constructor sets the handle before any task can start.
            None => unreachable!("the transport's own handle is set at construction"),
        }
    }

    fn generation(&self) -> u64 {
        self.state.borrow().generation
    }

    /// Whether `generation` names the process the transport is connected to.
    fn is_process(&self, generation: u64) -> bool {
        let state = self.state.borrow();
        state.generation == generation && state.process.is_some()
    }

    fn has_pending(&self, id: &AcpJsonRpcId) -> bool {
        self.state
            .borrow()
            .pending
            .iter()
            .any(|(pending, _)| pending == id)
    }

    fn settle_pending(&self, id: &AcpJsonRpcId, reply: Settled) {
        let entry = {
            let mut state = self.state.borrow_mut();
            let index = state.pending.iter().position(|(pending, _)| pending == id);
            index.map(|index| state.pending.remove(index))
        };
        let Some((_, pending)) = entry else {
            return;
        };
        let PendingRequest {
            on_reply,
            settle,
            timer,
        } = pending;
        if let Some(timer) = timer {
            timer.abort();
        }
        let mut panicked = None;
        let reply = match on_reply {
            None => reply,
            Some(on_reply) => {
                // A reply callback that throws settles the request with its error.
                let delivered = contain_sync("acp.transport.on_reply", || match &reply {
                    Ok(result) => on_reply(AcpReply::Result(result)),
                    Err(error) => on_reply(AcpReply::Error(error.as_ref())),
                });
                match delivered {
                    Ok(Ok(())) => reply,
                    Ok(Err(error)) => Err(Rc::from(error)),
                    Err(report) => {
                        panicked = Some(report);
                        Err(shared_error(REPLY_FAILED))
                    }
                }
            }
        };
        let _ = settle.send(reply);
        if let Some(report) = panicked {
            report.log_with(&create_logger("acp:transport"), REPLY_FAILED, &[]);
        }
    }

    fn reject_all_pending(&self, error: &Rc<dyn Error>) {
        let ids: Vec<_> = self
            .state
            .borrow()
            .pending
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.settle_pending(&id, Err(Rc::clone(error)));
        }
    }

    fn take_held_output(&self) -> Vec<HeldOutput> {
        let mut state = self.state.borrow_mut();
        let output = std::mem::take(&mut state.held_output);
        state.held_bytes = 0;
        if let Some(release) = state.release_exit.take() {
            let _ = release.send(());
        }
        output
    }

    fn disconnect(&self, error: Rc<dyn Error>) {
        {
            let mut state = self.state.borrow_mut();
            for (_, timer) in state.send_timers.drain(..) {
                timer.abort();
            }
            state.output_holds = 0;
        }
        drop(self.take_held_output());
        self.stdout_lines.replace(LineBuffer::new());
        self.stderr_lines.replace(LineBuffer::new());
        self.reject_all_pending(&error);
        {
            let mut state = self.state.borrow_mut();
            state.process = None;
            state.child = None;
        }
        self.disconnected.notify_one();
    }

    fn close_with_error(&self, error: Rc<dyn Error>, signal: AcpSignal) {
        let (process, child) = {
            let mut state = self.state.borrow_mut();
            (state.process.take(), state.child.take())
        };
        self.disconnect(error);
        if let Some(child) = child {
            child.terminate(signal);
        } else if let Some(process) = process {
            let _ = process.kill(signal);
        }
    }

    /// `onFailure`: ends the process `generation` names, unless the transport
    /// moved on from it.
    fn fail(&self, generation: u64, error: Rc<dyn Error>) {
        if self.is_process(generation) {
            self.close_with_error(error, AcpSignal::Sigkill);
        }
    }

    fn send_timer_finished(&self, id: u64) {
        let mut state = self.state.borrow_mut();
        if let Some(index) = state.send_timers.iter().position(|(timer, _)| *timer == id) {
            let (_, timer) = state.send_timers.remove(index);
            timer.abort();
        }
    }

    /// `#write`: writes one frame, and confirms a send only once the pipe
    /// took it. A confirmed send holds what the process writes until then.
    fn write(
        &self,
        frame: Vec<u8>,
        on_sent: Option<SentCallback>,
        output_during_write: AcpOutputDuringWrite,
    ) -> ExecutorResult<()> {
        let write = self.shutdown.get().map(AcpShutdown::admit).transpose()?;
        let (stdin, generation) = {
            let state = self.state.borrow();
            let generation = state.generation;
            let stdin = state.process.as_ref().and_then(|process| process.stdin());
            (stdin, generation)
        };
        let Some(stdin) = stdin else {
            return Err(plain_error(STDIN_UNAVAILABLE));
        };
        let flushed = match write_frame(&stdin, &frame, on_sent.is_some()) {
            Ok(flushed) => flushed,
            Err(error) => {
                self.fail(generation, Rc::clone(&error));
                return Err(boxed(&error));
            }
        };
        match flushed {
            FrameFlush::Settled => {
                if let Some(on_sent) = on_sent {
                    on_sent()?;
                }
                Ok(())
            }
            FrameFlush::Pending(flushed) => {
                let Some(on_sent) = on_sent else {
                    let transport = self.weak();
                    spawn_local(async move {
                        let _write = write;
                        if let Err(error) = flushed.await
                            && let Some(inner) = transport.upgrade()
                        {
                            inner.fail(generation, error);
                        }
                    });
                    return Ok(());
                };
                let hold = output_during_write == AcpOutputDuringWrite::Hold;
                let timeout_ms = self.request_timeout_ms;
                let timeout_ms = if timeout_ms == 0.0 || timeout_ms.is_nan() {
                    DEFAULT_REQUEST_TIMEOUT_MS
                } else {
                    timeout_ms
                };
                let deadline = sleep(delay(timeout_ms));
                let timer = spawn_local({
                    let transport = self.weak();
                    let error = shared_error("ACP frame write timed out");
                    async move {
                        deadline.await;
                        if let Some(inner) = transport.upgrade() {
                            inner.fail(generation, error);
                        }
                    }
                });
                let timer_id = {
                    let mut state = self.state.borrow_mut();
                    state.next_timer += 1;
                    let timer_id = state.next_timer;
                    state.send_timers.push((timer_id, timer));
                    if hold {
                        state.output_holds += 1;
                    }
                    timer_id
                };
                let transport = self.weak();
                spawn_local(async move {
                    let _write = write;
                    let flushed = flushed.await;
                    let Some(inner) = transport.upgrade() else {
                        return;
                    };
                    if !inner.is_process(generation) {
                        return;
                    }
                    let mut panicked = None;
                    let delivered: Result<(), Rc<dyn Error>> = match flushed {
                        Err(error) => Err(error),
                        Ok(()) => match contain_sync(
                            "acp.transport.confirmed_send",
                            || -> ExecutorResult<()> {
                                inner.send_timer_finished(timer_id);
                                if hold {
                                    inner.state.borrow_mut().output_holds -= 1;
                                }
                                on_sent()?;
                                if inner.state.borrow().output_holds > 0 {
                                    return Ok(());
                                }
                                for held in inner.take_held_output() {
                                    if !inner.is_process(generation) {
                                        break;
                                    }
                                    inner.consume(
                                        held.stream,
                                        held.value.as_deref(),
                                        generation,
                                    )?;
                                }
                                Ok(())
                            },
                        ) {
                            Ok(delivered) => delivered.map_err(Rc::<dyn Error>::from),
                            Err(report) => {
                                panicked = Some(report);
                                Err(shared_error(TRANSPORT_FAILED))
                            }
                        },
                    };
                    if let Err(error) = delivered {
                        inner.fail(generation, error);
                    }
                    if let Some(report) = panicked {
                        report.log_with(&create_logger("acp:transport"), TRANSPORT_FAILED, &[]);
                    }
                });
                Ok(())
            }
        }
    }
}

const STDIN_UNAVAILABLE: &str = "ACP transport stdin is unavailable";
const TRANSPORT_FAILED: &str = "ACP transport failed";
const REPLY_FAILED: &str = "ACP reply handler failed";

/// Tells one exit listener; a listener that panics does not keep the exit from
/// the others.
fn deliver_exit(listener: &dyn Fn(i32), exit_code: i32) {
    if let Err(report) = contain_sync("acp.transport.on_exit", || listener(exit_code)) {
        report.log_with(
            &create_logger("acp:transport"),
            "ACP exit listener failed",
            &[],
        );
    }
}

/// Closes a reader's process generation when the reader is dropped before it
/// settled: by an unwind, by an outer boundary after a panic, or with its
/// LocalSet. The exit watcher disarms it before aborting a reader whose
/// generation it reports itself.
type ReadFailure = ScopeGuard<Box<dyn FnOnce()>>;

fn close_generation(transport: &Weak<TransportInner>, generation: u64, error: Rc<dyn Error>) {
    if let Some(inner) = transport.upgrade()
        && inner.is_process(generation)
    {
        inner.close_with_error(error, AcpSignal::Sigkill);
    }
}

/// A running reader, which the exit watcher can stop without closing its
/// generation.
struct ReadTask {
    task: JoinHandle<()>,
    failure: Weak<ReadFailure>,
}

impl ReadTask {
    fn abandon(&self) {
        if let Some(failure) = self.failure.upgrade() {
            failure.disarm();
        }
        self.task.abort();
    }
}

impl TransportInner {
    /// `consume`: decodes what a read returned, delivers the lines it
    /// completes, and ends the transport when stdout ends.
    fn consume(
        &self,
        stream: Stream,
        value: Option<&[u8]>,
        generation: u64,
    ) -> ExecutorResult<usize> {
        let lines = match stream {
            Stream::Stdout => &self.stdout_lines,
            Stream::Stderr => &self.stderr_lines,
        };
        let mut received = Vec::new();
        let received_all = lines
            .borrow_mut()
            .receive(value, self.max_line_bytes, &mut received);
        for line in &received {
            match stream {
                Stream::Stdout => self.handle_stdout_line(line)?,
                Stream::Stderr => self.emit_stderr(line),
            }
        }
        received_all.map_err(|_| AcpLineTooLarge::new(stream, self.max_line_bytes))?;
        if value.is_none() && stream == Stream::Stdout && self.is_process(generation) {
            self.close_with_error(
                shared_error("ACP transport stdout closed"),
                AcpSignal::Sigkill,
            );
        }
        Ok(lines.borrow().pending.len())
    }

    fn handle_stdout_line(&self, line: &str) -> ExecutorResult<()> {
        // The suffix is this port's parse error text; the original prints
        // JavaScriptCore's.
        let message = match Opaque::parse(line) {
            Ok(json) => AcpJsonRpcMessage::new(json),
            Err(error) => {
                self.emit_stderr(&format!("ACP transport received invalid JSON: {error}"));
                return Ok(());
            }
        };
        if let Some(id) = message.read_id()? {
            let error = message.get("error");
            if message.has("error") && error.is_some_and(is_truthy) {
                let rpc = AcpRpcError::new(
                    error.and_then(|error| error.get("message")),
                    error.and_then(|error| error.get("code")).cloned(),
                    error.and_then(|error| error.get("data")).cloned(),
                );
                self.settle_pending(&id, Err(shared(rpc)));
                return Ok(());
            }
            if message.has("result") {
                self.settle_pending(&id, Ok(message["result"].clone()));
                return Ok(());
            }
        }
        self.emit_rpc_message(&message)
    }

    fn emit_rpc_message(&self, message: &AcpJsonRpcMessage) -> ExecutorResult<()> {
        for listener in self.listeners.rpc.snapshot() {
            listener(message)?;
        }
        Ok(())
    }

    fn emit_stderr(&self, line: &str) {
        for listener in self.listeners.stderr.snapshot() {
            listener(line);
        }
    }

    fn emit_exit(&self, exit_code: i32) {
        for listener in self.listeners.exit.snapshot() {
            deliver_exit(listener.as_ref(), exit_code);
        }
    }

    fn spawn_read_lines(
        &self,
        stream: Stream,
        mut reader: Box<dyn AsyncRead + Unpin>,
        generation: u64,
    ) -> ReadTask {
        let transport = self.weak();
        let max_line_bytes = self.max_line_bytes;
        let failure: Rc<ReadFailure> = Rc::new(ScopeGuard::new(Box::new({
            let transport = Weak::clone(&transport);
            move || {
                if let Err(report) = contain_sync("acp.transport.read_dropped", || {
                    close_generation(&transport, generation, shared_error(TRANSPORT_FAILED));
                }) {
                    report.log_with(&create_logger("acp:transport"), TRANSPORT_FAILED, &[]);
                }
            }
        })));
        let abandon = Rc::downgrade(&failure);
        let task = spawn_local(async move {
            let read = contain_future(
                "acp.transport.read_lines",
                read_lines(
                    &transport,
                    stream,
                    reader.as_mut(),
                    generation,
                    max_line_bytes,
                ),
            )
            .await;
            test_fault::maybe_panic("acp.transport.read_settled");
            failure.disarm();
            match read {
                Ok(Ok(())) => {}
                Ok(Err(error)) => close_generation(&transport, generation, Rc::from(error)),
                Err(report) => {
                    close_generation(&transport, generation, shared_error(TRANSPORT_FAILED));
                    report.log_with(&create_logger("acp:transport"), TRANSPORT_FAILED, &[]);
                }
            }
        });
        ReadTask {
            task,
            failure: abandon,
        }
    }

    /// Drains stdout before rejecting unanswered requests or reporting exit.
    fn spawn_watch_exit(&self, exited: ExitedFuture, generation: u64, stdout: Option<ReadTask>) {
        let transport = self.weak();
        spawn_local(async move {
            let exit_code = match exited.await {
                Ok(exit_code) => exit_code,
                Err(error) => {
                    // The original's `exited` never rejects; a wait that
                    // fails ends the pipe here.
                    if let Some(inner) = transport.upgrade()
                        && inner.is_process(generation)
                    {
                        inner.close_with_error(Rc::<dyn Error>::from(error), AcpSignal::Sigkill);
                    }
                    return;
                }
            };
            // Tokio may deliver child exit before waking the reader for
            // buffered bytes and EOF. A descendant can keep stdout open. The
            // drain ends at EOF, at its limit, or as soon as the transport
            // closes, so nothing a descendant writes after that is consumed.
            if let Some(mut stdout) = stdout {
                let cap =
                    tokio::time::sleep_until(tokio::time::Instant::now() + STDOUT_EXIT_DRAIN_LIMIT);
                tokio::pin!(cap);
                let drained = loop {
                    let Some(inner) = transport
                        .upgrade()
                        .filter(|inner| inner.is_process(generation))
                    else {
                        break false;
                    };
                    tokio::select! {
                        _ = &mut stdout.task => break true,
                        _ = &mut cap => break false,
                        _ = inner.disconnected.notified() => {}
                    }
                };
                if !drained {
                    stdout.abandon();
                }
            }
            let Some(inner) = transport.upgrade() else {
                return;
            };
            if inner.generation() != generation {
                return;
            }
            if !inner.state.borrow().held_output.is_empty() {
                let released = {
                    let mut state = inner.state.borrow_mut();
                    let (release, released) = oneshot::channel();
                    state.release_exit = Some(release);
                    released
                };
                let _ = released.await;
                let Some(inner) = transport.upgrade() else {
                    return;
                };
                if inner.generation() != generation {
                    return;
                }
            }
            inner.state.borrow_mut().exit_code = Some(exit_code);
            inner.disconnect(shared_error(format!(
                "ACP transport process exited with code {exit_code}"
            )));
            inner.emit_exit(exit_code);
        });
    }
}

#[derive(Debug, thiserror::Error)]
#[error("ACP {pipe} line exceeds {limit} bytes")]
struct AcpLineTooLarge {
    pipe: &'static str,
    limit: usize,
}

impl AcpLineTooLarge {
    fn new(stream: Stream, limit: usize) -> Self {
        Self {
            pipe: match stream {
                Stream::Stdout => "stdout",
                Stream::Stderr => "stderr",
            },
            limit,
        }
    }
}

// Held output cannot be decoded yet, but must still be checked on arrival.
fn count_held_line_bytes(
    bytes: &[u8],
    line_bytes: &mut usize,
    limit: usize,
) -> Result<(), StdoutFrameTooLarge> {
    for part in bytes.split_inclusive(|byte| *byte == b'\n') {
        let lf = part.ends_with(b"\n");
        let len = *line_bytes + part.len() - usize::from(lf);
        if len > limit {
            return Err(StdoutFrameTooLarge);
        }
        *line_bytes = if lf { 0 } else { len };
    }
    Ok(())
}

/// Reads a pipe to its end, one chunk at a time, and hands each chunk to
/// `consume`; output that arrives during a confirmed send is held for the
/// send to publish in order.
async fn read_lines(
    transport: &Weak<TransportInner>,
    stream: Stream,
    reader: &mut (dyn AsyncRead + Unpin),
    generation: u64,
    max_line_bytes: usize,
) -> ExecutorResult<()> {
    let mut chunk = vec![0u8; READ_CHUNK];
    let mut line_bytes = 0;
    loop {
        {
            let Some(inner) = transport.upgrade() else {
                return Ok(());
            };
            if !inner.is_process(generation) {
                return Ok(());
            }
        }
        let count = reader.read(&mut chunk).await?;
        let Some(inner) = transport.upgrade() else {
            return Ok(());
        };
        if !inner.is_process(generation) {
            return Ok(());
        }
        let value = (count > 0).then(|| &chunk[..count]);
        let held = inner.state.borrow().output_holds > 0;
        if held {
            count_held_line_bytes(&chunk[..count], &mut line_bytes, max_line_bytes)
                .map_err(|_| AcpLineTooLarge::new(stream, max_line_bytes))?;
            let mut state = inner.state.borrow_mut();
            state.held_bytes += value.map_or(0, <[u8]>::len).max(64);
            if state.held_bytes > MAX_OUTPUT_DURING_SEND {
                return Err(plain_error("ACP output exceeded the pending send buffer"));
            }
            state.held_output.push(HeldOutput {
                stream,
                value: value.map(<[u8]>::to_vec),
            });
        } else {
            line_bytes = inner.consume(stream, value, generation)?;
        }
        if count == 0 {
            return Ok(());
        }
    }
}

/// What `writeFrame` returned: a sink that needs no confirming, or the flush
/// that confirms the send.
enum FrameFlush {
    Settled,
    Pending(LocalBoxFuture<'static, Result<(), Rc<dyn Error>>>),
}

const INCOMPLETE_FRAME_WRITE: &str = "Incomplete ACP frame write";

fn io_shared<T>(result: io::Result<T>) -> Result<T, Rc<dyn Error>> {
    result.map_err(|error| {
        if error.kind() == io::ErrorKind::BrokenPipe {
            return shared(garcon_base::errors::NamedError {
                name: "Error".to_owned(),
                message: "EPIPE: broken pipe, write".to_owned(),
                code: Some("EPIPE".to_owned()),
            });
        }
        Rc::new(error) as Rc<dyn Error>
    })
}

/// `writeFrame`: writes one frame and, when the send is confirmed, flushes
/// it. A write that took fewer bytes than the frame, or that found the input
/// closed, is incomplete.
fn write_frame(
    stdin: &AcpStdinHandle,
    frame: &[u8],
    confirm: bool,
) -> Result<FrameFlush, Rc<dyn Error>> {
    let written = io_shared(stdin.borrow_mut().write(frame))?;
    if !confirm {
        return Ok(match written {
            StdinReport::Accepted(_) | StdinReport::Closed => FrameFlush::Settled,
            StdinReport::Pending(written) => {
                FrameFlush::Pending(Box::pin(
                    async move { io_shared(written.await).map(|_| ()) },
                ))
            }
        });
    }
    match written {
        StdinReport::Accepted(bytes) => flush(stdin, bytes, false, frame.len()),
        // The sink's `true` is neither the count nor `undefined`.
        StdinReport::Closed => flush(stdin, None, true, frame.len()),
        StdinReport::Pending(written) => {
            let stdin = Rc::clone(stdin);
            let length = frame.len();
            Ok(FrameFlush::Pending(Box::pin(async move {
                let bytes = io_shared(written.await)?;
                match flush(&stdin, bytes, false, length)? {
                    FrameFlush::Settled => Ok(()),
                    FrameFlush::Pending(flushed) => flushed.await,
                }
            })))
        }
    }
}

fn flush(
    stdin: &AcpStdinHandle,
    bytes: Option<usize>,
    incomplete: bool,
    length: usize,
) -> Result<FrameFlush, Rc<dyn Error>> {
    if incomplete || bytes.is_some_and(|bytes| bytes != length) {
        return Err(shared_error(INCOMPLETE_FRAME_WRITE));
    }
    Ok(match io_shared(stdin.borrow_mut().flush())? {
        StdinReport::Accepted(_) | StdinReport::Closed => FrameFlush::Settled,
        StdinReport::Pending(flushed) => {
            FrameFlush::Pending(Box::pin(
                async move { io_shared(flushed.await).map(|_| ()) },
            ))
        }
    })
}

/// One pipe's bounded pending line. UTF-8 decoding waits for LF or EOF.
struct LineBuffer {
    pending: Vec<u8>,
}

impl LineBuffer {
    fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    /// Appends what a read returned and records the lines it completes;
    /// `None` ends the stream, which completes an unterminated last line.
    fn receive(
        &mut self,
        value: Option<&[u8]>,
        limit: usize,
        lines: &mut Vec<String>,
    ) -> Result<(), StdoutFrameTooLarge> {
        let Some(bytes) = value else {
            lines.extend(decode_line(&std::mem::take(&mut self.pending)));
            return Ok(());
        };
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            append_stdout_frame(&mut self.pending, part, limit)?;
            if part.ends_with(b"\n") {
                lines.extend(decode_line(&self.pending));
                self.pending.clear();
            }
        }
        Ok(())
    }
}

fn decode_line(bytes: &[u8]) -> Option<String> {
    let decoded = String::from_utf8_lossy(bytes);
    let line = trim(&decoded);
    (!line.is_empty()).then(|| line.to_owned())
}

#[cfg(test)]
mod tests;
