#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::io::ErrorKind;
use std::rc::Rc;
use std::time::Duration;

use garcon_agents_common::{
    execution::runtime_events::panic_error,
    lifecycle::stdout_frame::{StdoutFrameReadError, read_stdout_frame},
};
use garcon_base::log::create_logger;
use garcon_base::panic_containment::{contain_sync, test_fault};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{
    json::{self, Opaque},
    trim,
};
use indexmap::IndexMap;
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;

const DIALOG_WRITE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq)]
pub struct PiRpcResponse {
    pub id: String,
    pub command: String,
    pub success: bool,
    pub error: Option<String>,
    pub data: Option<Opaque>,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct PiRpcCommandError {
    pub command: String,
    message: String,
}

impl PiRpcCommandError {
    fn new(response: PiRpcResponse) -> Self {
        let command = response.command;
        let message = response
            .error
            .unwrap_or_else(|| format!("Pi rejected the {command} command"));
        Self { command, message }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct PiRpcTransportError {
    message: String,
    pub write_attempted: bool,
}

impl PiRpcTransportError {
    pub fn new(message: impl Into<String>, write_attempted: bool) -> Self {
        Self {
            message: message.into(),
            write_attempted,
        }
    }
}

pub type ResponseObserver = Box<dyn FnOnce(&PiRpcResponse) -> ExecutorResult<()>>;

struct PendingRequest {
    command: String,
    observe: Option<ResponseObserver>,
    response: oneshot::Sender<ExecutorResult<PiRpcResponse>>,
    timer: Option<AbortHandle>,
    write_attempted: bool,
}

pub struct PiRpcClientOptions {
    pub on_event: Rc<dyn Fn(Opaque)>,
    pub on_malformed: Rc<dyn Fn(&str)>,
    pub on_stdout_overflow: Rc<dyn Fn(&str)>,
}

struct State {
    options: PiRpcClientOptions,
    pending: RefCell<IndexMap<String, PendingRequest>>,
    next_id: Cell<u64>,
    disposed: Cell<bool>,
    stdout_overflow: Cell<bool>,
    killed: Rc<Cell<bool>>,
}

enum WriteTarget {
    Request(String),
    Dialog(oneshot::Sender<Result<(), PiRpcTransportError>>),
}

struct WriteLine {
    target: WriteTarget,
    bytes: Vec<u8>,
    timeout_ms: Option<u64>,
}

#[derive(Clone)]
pub struct PiRpcClient {
    state: Rc<State>,
    writes: mpsc::UnboundedSender<WriteLine>,
    writer: AbortHandle,
    exited: watch::Receiver<Option<i32>>,
}

impl PiRpcClient {
    pub fn new(
        stdin: Option<Box<dyn AsyncWrite + Unpin>>,
        stdout: Option<Box<dyn AsyncRead + Unpin>>,
        exited: watch::Receiver<Option<i32>>,
        killed: Rc<Cell<bool>>,
        options: PiRpcClientOptions,
    ) -> Self {
        Self::new_with_stdout_cap(
            stdin,
            stdout,
            exited,
            killed,
            options,
            MAX_STDOUT_FRAME_BYTES,
        )
    }

    pub(super) fn new_with_stdout_cap(
        stdin: Option<Box<dyn AsyncWrite + Unpin>>,
        stdout: Option<Box<dyn AsyncRead + Unpin>>,
        exited: watch::Receiver<Option<i32>>,
        killed: Rc<Cell<bool>>,
        options: PiRpcClientOptions,
        max_bytes: usize,
    ) -> Self {
        let state = Rc::new(State {
            options,
            pending: RefCell::default(),
            next_id: Cell::new(0),
            disposed: Cell::new(false),
            stdout_overflow: Cell::new(false),
            killed,
        });
        let (writes, lines) = mpsc::unbounded_channel();
        {
            let state = state.clone();
            let mut exited = exited.clone();
            tokio::task::spawn_local(async move {
                let exit = exited.wait_for(|exit| exit.is_some()).await;
                if let Some(code) = exit.ok().and_then(|exit| *exit) {
                    state.dispose(&format!("Pi process exited with code {code}"));
                } else {
                    state.dispose("Pi process exit unavailable");
                }
            });
        }
        let writer =
            tokio::task::spawn_local(write_lines(state.clone(), stdin, lines)).abort_handle();
        if let Some(stdout) = stdout {
            tokio::task::spawn_local(read_stdout(state.clone(), stdout, max_bytes));
        }
        Self {
            state,
            writes,
            writer,
            exited,
        }
    }

    pub async fn exited(&self) -> Option<i32> {
        self.exited
            .clone()
            .wait_for(|exit| exit.is_some())
            .await
            .ok()
            .and_then(|exit| *exit)
    }

    pub fn send(
        &self,
        command: Map<String, Value>,
        timeout_ms: u64,
        observe: Option<ResponseObserver>,
    ) -> impl Future<Output = ExecutorResult<PiRpcResponse>> + use<> {
        self.send_inner(command, Some(timeout_ms), observe)
    }

    pub fn send_unbounded(
        &self,
        command: Map<String, Value>,
        observe: Option<ResponseObserver>,
    ) -> impl Future<Output = ExecutorResult<PiRpcResponse>> + use<> {
        self.send_inner(command, None, observe)
    }

    pub(crate) fn answer_dialog(
        &self,
        id: &str,
        confirmed: bool,
    ) -> ExecutorResult<impl Future<Output = ExecutorResult<()>> + use<>> {
        self.check_stdout()?;
        if self.state.disposed.get() || self.state.killed.get() || self.exited.borrow().is_some() {
            return Err(PiRpcTransportError::new("Pi process is not writable", false).into());
        }
        let (sender, receipt) = oneshot::channel();
        let mut bytes = serde_json::to_vec(&serde_json::json!({
            "type":"extension_ui_response", "id":id, "confirmed":confirmed, "cancelled":!confirmed
        }))?;
        bytes.push(b'\n');
        self.writes
            .send(WriteLine {
                target: WriteTarget::Dialog(sender),
                bytes,
                timeout_ms: None,
            })
            .map_err(|_| PiRpcTransportError::new("Pi process stdin is unavailable", false))?;
        let delivery = tokio::time::timeout(DIALOG_WRITE_TIMEOUT, receipt);
        let writer = self.writer.clone();
        Ok(async move {
            let result = delivery.await.map_err(|_| {
                writer.abort();
                PiRpcTransportError::new(
                    "Pi dialog response timed out while waiting for stdin",
                    true,
                )
            })?;
            result??;
            Ok(())
        })
    }

    pub fn dispose(&self, reason: &str) {
        self.state.dispose(reason);
    }

    pub(super) fn check_stdout(&self) -> Result<(), PiRpcTransportError> {
        if self.state.stdout_overflow.get() {
            return Err(PiRpcTransportError::new(STDOUT_OVERFLOW_MESSAGE, false));
        }
        Ok(())
    }

    fn send_inner(
        &self,
        mut command: Map<String, Value>,
        timeout_ms: Option<u64>,
        observe: Option<ResponseObserver>,
    ) -> impl Future<Output = ExecutorResult<PiRpcResponse>> + use<> {
        let enqueue = || -> ExecutorResult<_> {
            self.check_stdout()?;
            if self.state.disposed.get() {
                return Err(PiRpcTransportError::new("Pi RPC client is disposed", false).into());
            }
            let index = self.state.next_id.get() + 1;
            self.state.next_id.set(index);
            let id = format!("garcon-{index}");
            let kind = command
                .get("type")
                .filter(|kind| !kind.is_null())
                .map(|kind| {
                    garcon_base::errors::js_string(garcon_base::errors::ErrorInput::Json(kind))
                        .into_owned()
                })
                .unwrap_or_else(|| "unknown".to_owned());
            command.insert("id".to_owned(), Value::String(id.clone()));
            let mut bytes = json::stringify(&Value::Object(command)).into_bytes();
            bytes.push(b'\n');
            let (response, receiver) = oneshot::channel();
            self.state.pending.borrow_mut().insert(
                id.clone(),
                PendingRequest {
                    command: kind,
                    observe,
                    response,
                    timer: None,
                    write_attempted: false,
                },
            );
            if let Err(error) = self.writes.send(WriteLine {
                target: WriteTarget::Request(id),
                bytes,
                timeout_ms,
            }) {
                self.state
                    .write_failed(error.0.target, "Pi process stdin is unavailable");
            }
            Ok(receiver)
        };
        let receiver = enqueue();
        async move {
            receiver?
                .await
                .map_err(|_| PiRpcTransportError::new("Pi RPC client is disposed", false))?
        }
    }
}

impl State {
    fn dispose(&self, reason: &str) {
        if self.disposed.replace(true) {
            return;
        }
        let pending = self.pending.take();
        for (_, request) in pending {
            reject(request, reason);
        }
    }

    fn write_failed(&self, target: WriteTarget, message: &str) {
        match target {
            WriteTarget::Request(id) => self.fail(&id, message),
            WriteTarget::Dialog(sender) => {
                let _ = sender.send(Err(PiRpcTransportError::new(message, true)));
            }
        }
    }

    fn fail(&self, id: &str, message: impl Into<String>) {
        if let Some(request) = self.pending.borrow_mut().shift_remove(id) {
            reject(request, message);
        }
    }

    fn malformed(&self, line: &str) {
        if let Err(report) = contain_sync("pi_rpc_client.on_malformed", || {
            test_fault::maybe_panic("pi_rpc_client.on_malformed");
            (self.options.on_malformed)(line);
        }) {
            report.log(
                &create_logger("pi-rpc-client"),
                "Pi malformed-output handler failed",
            );
        }
    }

    fn handle_line(&self, line: &str) {
        if trim(line).is_empty() {
            return;
        }
        let Ok(record) = json::from_str::<Opaque>(line) else {
            self.malformed(line);
            return;
        };
        if !record.is_object() {
            self.malformed(line);
            return;
        }
        if record["type"] == "response"
            && let Some(id) = record["id"].as_str()
        {
            let request = self.pending.borrow_mut().shift_remove(id);
            let Some(request) = request else {
                return;
            };
            if let Some(timer) = request.timer {
                timer.abort();
            }
            let response = PiRpcResponse {
                id: id.to_owned(),
                command: record["command"]
                    .as_str()
                    .map_or(request.command, str::to_owned),
                success: record["success"] == true,
                error: record["error"].as_str().map(str::to_owned),
                data: record
                    .get("data")
                    .filter(|data| data.is_object())
                    .cloned()
                    .map(Opaque::from_value),
            };
            let outcome = if response.success {
                request
                    .observe
                    .map_or(Ok(()), |observe| {
                        contain_sync("pi_rpc_client.observe", || {
                            test_fault::maybe_panic("pi_rpc_client.observe");
                            observe(&response)
                        })
                        .unwrap_or_else(|report| {
                            report.log(
                                &create_logger("pi-rpc-client"),
                                "Pi RPC response observer failed",
                            );
                            Err(panic_error(&report))
                        })
                    })
                    .map(|()| response)
            } else {
                Err(PiRpcCommandError::new(response).into())
            };
            let _ = request.response.send(outcome);
            return;
        }
        (self.options.on_event)(record);
    }
}

fn reject(pending: PendingRequest, message: impl Into<String>) {
    if let Some(timer) = pending.timer {
        timer.abort();
    }
    let _ = pending.response.send(Err(PiRpcTransportError::new(
        message,
        pending.write_attempted,
    )
    .into()));
}

async fn write_lines(
    state: Rc<State>,
    mut stdin: Option<Box<dyn AsyncWrite + Unpin>>,
    mut writes: mpsc::UnboundedReceiver<WriteLine>,
) {
    while let Some(line) = writes.recv().await {
        if let WriteTarget::Request(id) = &line.target
            && !state.pending.borrow().contains_key(id)
        {
            continue;
        }
        let Some(stdin) = &mut stdin else {
            state.write_failed(line.target, "Pi process stdin is unavailable");
            continue;
        };
        if state.killed.get() || state.disposed.get() {
            state.write_failed(line.target, "Pi process is not writable");
            continue;
        }
        if let WriteTarget::Request(id) = &line.target
            && let Some(pending) = state.pending.borrow_mut().get_mut(id)
        {
            pending.write_attempted = true;
        }
        let written = async {
            stdin.write_all(&line.bytes).await?;
            stdin.flush().await
        }
        .await;
        if let Err(error) = written {
            let message = if error.kind() == ErrorKind::BrokenPipe {
                "EPIPE: broken pipe, write".to_owned()
            } else {
                error.to_string()
            };
            state.write_failed(line.target, &message);
            continue;
        }
        let id = match line.target {
            WriteTarget::Request(id) => id,
            WriteTarget::Dialog(sender) => {
                let _ = sender.send(Ok(()));
                continue;
            }
        };
        let Some(timeout_ms) = line.timeout_ms else {
            continue;
        };
        let mut pending = state.pending.borrow_mut();
        if let Some(request) = pending.get_mut(&id) {
            let command = request.command.clone();
            let state = state.clone();
            let timer = tokio::time::sleep(Duration::from_millis(timeout_ms));
            request.timer = Some(
                tokio::task::spawn_local(async move {
                    timer.await;
                    state.fail(
                        &id,
                        format!("Pi {command} response timed out after {timeout_ms}ms"),
                    );
                })
                .abort_handle(),
            );
        }
    }
}

const MAX_STDOUT_FRAME_BYTES: usize = 16 * 1024 * 1024;
const STDOUT_OVERFLOW_MESSAGE: &str = "Pi RPC emitted an oversized JSON frame";

async fn read_stdout(state: Rc<State>, stdout: impl AsyncRead + Unpin, max_bytes: usize) {
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    let mut first = true;
    loop {
        match read_stdout_frame(&mut reader, &mut buffer, max_bytes).await {
            Err(StdoutFrameReadError::TooLarge(_)) => {
                if !state.disposed.get() {
                    state.stdout_overflow.set(true);
                    state.dispose(STDOUT_OVERFLOW_MESSAGE);
                    (state.options.on_stdout_overflow)(STDOUT_OVERFLOW_MESSAGE);
                }
                return;
            }
            Err(StdoutFrameReadError::Io(_)) => return,
            Ok(false) if buffer.is_empty() => return,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&buffer);
        let line = if std::mem::take(&mut first) {
            line.strip_prefix('\u{feff}').unwrap_or(&line)
        } else {
            &line
        };
        state.handle_line(line.strip_suffix('\r').unwrap_or(line));
    }
}
