mod exit;
mod pending;
mod pipe;
mod process;
mod read;
mod write;

use std::cell::{Cell, OnceCell, RefCell};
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
use garcon_js::json::{Opaque, as_number, is_truthy, stringify};
use garcon_js::{is_integer, number_to_string, trim};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::sleep;

use super::errors::{AcpRpcError, boxed, plain_error, shared, shared_error};
use super::protocol::{AcpJsonRpcId, AcpJsonRpcMessage};
use super::shutdown::{AcpChild, AcpShutdown, confirm_exit};
use super::timers::delay;
use exit::deliver_exit;
use garcon_agents_common::lifecycle::process_exit_fence::{
    TerminatingProcess, UnconfirmedProcessExit,
};
use garcon_agents_common::lifecycle::process_group::{
    PreparedProcessGroupChild, ProcessGroupChild,
};
use garcon_agents_common::lifecycle::stdout_frame::{StdoutFrameTooLarge, append_stdout_frame};
use process::TransportProcess;
use read::LineBuffer;

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_OUTPUT_DURING_SEND: usize = 4 * 1024 * 1024;
const READ_CHUNK: usize = 64 * 1024;
const MAX_OUTPUT_LINE_BYTES: usize = 16 * 1024 * 1024;
const STDOUT_EXIT_DRAIN_LIMIT: Duration = Duration::from_millis(100);
const TRANSPORT_CHILD: &str = "ACP transport child";

pub use garcon_agents_common::lifecycle::process_control::TerminationSignal as AcpSignal;
pub use process::{
    AcpCommand, AcpProcess, AcpSpawn, AcpSpawnSpec, AcpStdin, AcpStdinHandle, ExitedFuture,
    StdinReport,
};

#[derive(Clone, Copy)]
pub enum AcpReply<'a> {
    Result(&'a Value),
    Error(&'a (dyn Error + 'static)),
}

pub type SentCallback = Rc<dyn Fn() -> ExecutorResult<()>>;

pub type ReplyCallback = Rc<dyn Fn(AcpReply<'_>) -> ExecutorResult<()>>;

pub type RequestIdCallback = Rc<dyn Fn(AcpJsonRpcId)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpOutputDuringWrite {
    Hold,
    Stream,
}

#[derive(Default)]
pub struct AcpRequestOptions {
    pub strict_json_rpc: bool,
    pub pause_stdout: Option<watch::Receiver<bool>>,
    pub on_sent: Option<SentCallback>,
    pub on_reply: Option<ReplyCallback>,
    pub on_request_id: Option<RequestIdCallback>,
    pub output_during_write: Option<AcpOutputDuringWrite>,
    pub timeout_ms: Option<f64>,
}

#[derive(Default)]
pub struct AcpTransportOptions {
    pub spawn: Option<AcpSpawn>,
    pub request_timeout_ms: Option<f64>,
}

type AcpRpcListener = dyn Fn(&AcpJsonRpcMessage) -> ExecutorResult<()>;
type AcpStderrListener = dyn Fn(&str);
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

type Settled = Result<Value, Rc<dyn Error>>;

struct PendingRequest {
    strict_json_rpc: bool,
    pause_stdout: Option<watch::Receiver<bool>>,
    on_reply: Option<ReplyCallback>,
    settle: oneshot::Sender<Settled>,
    timer: Option<JoinHandle<()>>,
}

struct TransportState {
    process: Option<Rc<TransportProcess>>,
    exit: Option<(process::ProcessExit, String)>,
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

struct RequestTimeout {
    duration: Duration,
    milliseconds: String,
}

impl RequestTimeout {
    fn from_ms(ms: f64) -> Option<Self> {
        (ms > 0.0).then(|| Self {
            duration: delay(ms),
            milliseconds: number_to_string(ms),
        })
    }
}

struct TransportInner {
    me: OnceCell<Weak<TransportInner>>,
    spawn: Option<AcpSpawn>,
    request_timeout: Option<RequestTimeout>,
    write_timeout: Duration,
    max_line_bytes: usize,
    strict_frames: Cell<bool>,
    shutdown: OnceCell<AcpShutdown>,
    state: RefCell<TransportState>,
    listeners: Listeners,
    stdout_lines: RefCell<LineBuffer>,
    stderr_lines: RefCell<LineBuffer>,
    disconnected: Notify,
}

pub struct AcpTransport(Rc<TransportInner>);

impl AcpTransport {
    pub fn new(options: AcpTransportOptions) -> Self {
        Self::with_line_limit(options, MAX_OUTPUT_LINE_BYTES)
    }

    fn with_line_limit(options: AcpTransportOptions, max_line_bytes: usize) -> Self {
        let timeout_ms = options
            .request_timeout_ms
            .unwrap_or(DEFAULT_REQUEST_TIMEOUT.as_millis() as f64);
        let inner = Rc::new(TransportInner {
            me: OnceCell::new(),
            spawn: options.spawn,
            request_timeout: RequestTimeout::from_ms(timeout_ms),
            write_timeout: if timeout_ms == 0.0 || timeout_ms.is_nan() {
                DEFAULT_REQUEST_TIMEOUT
            } else {
                delay(timeout_ms)
            },
            max_line_bytes,
            strict_frames: Cell::new(false),
            shutdown: OnceCell::new(),
            state: RefCell::new(TransportState {
                process: None,
                exit: None,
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
        assert!(inner.me.set(Rc::downgrade(&inner)).is_ok());
        Self(inner)
    }

    pub fn with_strict_frames(self) -> Self {
        self.0.strict_frames.set(true);
        self
    }

    pub fn with_shutdown(self, shutdown: AcpShutdown) -> Self {
        self.0.shutdown.get_or_init(|| shutdown);
        self
    }

    pub fn is_connected(&self) -> bool {
        self.0.state.borrow().process.is_some()
    }

    pub async fn connect(&self, spec: &AcpSpawnSpec) -> ExecutorResult<()> {
        if let Some(shutdown) = self.0.shutdown.get() {
            shutdown.assert_open()?;
        }
        if self.0.state.borrow().process.is_some() {
            return Ok(());
        }
        let _admission = self.0.shutdown.get().map(AcpShutdown::admit).transpose()?;
        let generation = self.0.generation();
        if let Some(spawn) = &self.0.spawn {
            let mut process = spawn(spec)?;
            match self.may_connect(generation) {
                Ok(true) => self.install(process),
                result => {
                    process.kill(AcpSignal::Sigkill);
                    result?;
                }
            }
            return Ok(());
        }
        let prepared = pipe::prepare(spec).await?;
        self.connect_prepared(spec, generation, prepared).await
    }

    fn may_connect(&self, generation: u64) -> ExecutorResult<bool> {
        if let Some(shutdown) = self.0.shutdown.get() {
            shutdown.assert_open()?;
        }
        if self.is_connected() {
            return Ok(false);
        }
        if self.0.generation() != generation {
            return Err(plain_error("ACP transport closed"));
        }
        Ok(true)
    }

    async fn connect_prepared(
        &self,
        spec: &AcpSpawnSpec,
        generation: u64,
        prepared: PreparedProcessGroupChild,
    ) -> ExecutorResult<()> {
        if self.may_connect(generation)? {
            self.install(pipe::activate(spec, prepared).await?);
        }
        Ok(())
    }

    fn install(&self, mut process: Box<dyn AcpProcess>) {
        self.0.state.borrow_mut().exit_code = None;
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
            let key = child.as_ref().map_or(TRANSPORT_CHILD, |child| child.key());
            state.exit = Some((process.exit.clone(), key.to_owned()));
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
    }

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
        if let Some(on_request_id) = &options.on_request_id {
            on_request_id(id.clone());
        }
        let override_timeout = options.timeout_ms.map(RequestTimeout::from_ms);
        let timeout = override_timeout.as_ref().unwrap_or(&self.0.request_timeout);
        let (settle, settled) = oneshot::channel();
        let timer = timeout.as_ref().map(|timeout| {
            let id = id.clone();
            let transport = Rc::downgrade(&self.0);
            let error = shared_error(format!(
                "ACP request timed out after {timeout}ms: {method}",
                timeout = timeout.milliseconds
            ));
            let deadline = sleep(timeout.duration);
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
                if transport.has_pending(&id) {
                    on_sent()?;
                }
                Ok(())
            })
        });
        self.0.state.borrow_mut().pending.push((
            id.clone(),
            PendingRequest {
                strict_json_rpc: options.strict_json_rpc,
                pause_stdout: options.pause_stdout,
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

    pub(crate) fn bind_session(&self, id: &str) {
        if let Some(child) = &self.0.state.borrow().child {
            child.bind_session(id);
        }
    }

    pub fn close(&self) {
        self.0
            .close_with_error(shared_error("ACP transport closed"), AcpSignal::Sigterm);
    }

    pub fn close_confirmed(
        &self,
    ) -> impl Future<Output = Result<(), UnconfirmedProcessExit>> + use<> {
        let closed = self.0.state.borrow().exit.clone();
        self.close();
        async move {
            let Some((exited, child)) = closed else {
                return Ok(());
            };
            confirm_exit(child, exited).await
        }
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

    pub fn on_exit(&self, callback: impl Fn(i32) + 'static) -> Subscription {
        let exit_code = self.0.state.borrow().exit_code;
        if let Some(exit_code) = exit_code {
            let delivery = spawn_local(async move {
                deliver_exit(&callback, exit_code);
            });
            return Subscription::new(move || delivery.abort());
        }
        self.0.listeners.exit.subscribe(Rc::new(callback))
    }
}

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

fn validate_json_rpc_frame(message: &AcpJsonRpcMessage) -> ExecutorResult<()> {
    let invalid = || plain_error("ACP transport received a non-JSON-RPC frame");
    let entries = message.as_object().ok_or_else(invalid)?;
    if entries.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(invalid());
    }
    if entries
        .get("id")
        .is_some_and(|id| AcpJsonRpcId::of(id).is_none())
    {
        return Err(invalid());
    }
    if let Some(method) = entries.get("method") {
        if !method.is_string() || entries.contains_key("result") || entries.contains_key("error") {
            return Err(invalid());
        }
        if entries
            .get("params")
            .is_some_and(|params| !params.is_object() && !params.is_array())
        {
            return Err(invalid());
        }
        return Ok(());
    }
    if !entries.contains_key("id") {
        return Err(invalid());
    }
    let has_result = entries.contains_key("result");
    let has_error = entries.contains_key("error");
    if has_result == has_error {
        return Err(invalid());
    }
    if has_error {
        let error = entries["error"].as_object().ok_or_else(invalid)?;
        if !error
            .get("code")
            .and_then(as_number)
            .is_some_and(is_integer)
            || error.get("message").and_then(Value::as_str).is_none()
        {
            return Err(invalid());
        }
    }
    Ok(())
}

impl TransportInner {
    fn weak(&self) -> Weak<Self> {
        match self.me.get() {
            Some(me) => Weak::clone(me),
            None => unreachable!("the transport's own handle is set at construction"),
        }
    }

    fn generation(&self) -> u64 {
        self.state.borrow().generation
    }

    fn is_process(&self, generation: u64) -> bool {
        let state = self.state.borrow();
        state.generation == generation && state.process.is_some()
    }
}

const TRANSPORT_FAILED: &str = "ACP transport failed";

#[cfg(test)]
mod tests;
