use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::spawn_local;

const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 256 * 1024;
pub(super) const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(super) enum CdpError {
    #[error("The browser connection closed.")]
    Closed,
    #[error("The browser did not answer {0} in time.")]
    Timeout(String),
    #[error("{message}")]
    Protocol { code: i64, message: String },
}

pub(super) struct CdpEvent {
    pub session_id: Option<String>,
    pub method: String,
    pub params: Value,
}

type EventHandler = Rc<dyn Fn(CdpEvent)>;
type CloseHandler = Rc<dyn Fn()>;
type Reply = Result<Value, CdpError>;

struct PendingCall {
    sender: oneshot::Sender<Reply>,
    execution: Option<String>,
    context: Option<String>,
    dialog: Option<String>,
    blocked_by: Option<String>,
    on_closed: Option<Box<dyn FnOnce()>>,
}

enum CallOwner<'a> {
    Browser,
    Agent(&'a str),
    Close(Option<&'a str>, Box<dyn FnOnce()>),
    Dialog(&'a str, Option<&'a str>),
}

pub(super) struct CdpConnection {
    next_id: Cell<u64>,
    pending: RefCell<HashMap<u64, PendingCall>>,
    settled: tokio::sync::Notify,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    closed: Cell<bool>,
    on_event: RefCell<Option<EventHandler>>,
    on_close: RefCell<Option<CloseHandler>>,
}

impl CdpConnection {
    pub(super) fn start(
        reader: impl AsyncRead + Unpin + 'static,
        writer: impl AsyncWrite + Unpin + 'static,
    ) -> Rc<CdpConnection> {
        let (outgoing, receiver) = mpsc::unbounded_channel();
        let connection = Rc::new(CdpConnection {
            next_id: Cell::new(1),
            pending: RefCell::default(),
            settled: tokio::sync::Notify::new(),
            outgoing,
            closed: Cell::new(false),
            on_event: RefCell::default(),
            on_close: RefCell::default(),
        });
        spawn_local(write_loop(receiver, writer, Rc::downgrade(&connection)));
        spawn_local(read_loop(reader, Rc::downgrade(&connection)));
        connection
    }

    pub(super) fn set_event_handler(&self, handler: EventHandler) {
        self.on_event.replace(Some(handler));
    }

    pub(super) fn set_close_handler(&self, handler: CloseHandler) {
        self.on_close.replace(Some(handler));
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub(super) fn executing(&self, session: &str) -> bool {
        self.pending
            .borrow()
            .values()
            .any(|call| call.execution.as_deref() == Some(session))
    }

    pub(super) async fn execution_changed(&self) {
        self.settled.notified().await;
    }

    pub(super) fn retire_session(&self, session: &str) {
        self.pending
            .borrow_mut()
            .retain(|_, call| call.execution.as_deref() != Some(session));
        self.settled.notify_waiters();
    }

    pub(super) fn retire_evaluations(&self, session: &str, context: Option<&str>) {
        for (_, call) in self.pending.borrow_mut().extract_if(|_, call| {
            call.execution.as_deref() == Some(session)
                && call
                    .context
                    .as_deref()
                    .is_some_and(|id| context.is_none_or(|expected| id == expected))
        }) {
            let _ = call.sender.send(Err(CdpError::Protocol {
                code: -32000,
                message: "The browser document changed during evaluation.".into(),
            }));
        }
        self.settled.notify_waiters();
    }

    fn finish(&self, id: u64) -> Option<PendingCall> {
        let pending = self.pending.borrow_mut().remove(&id)?;
        if pending.execution.is_some() {
            self.settled.notify_waiters();
        }
        Some(pending)
    }

    pub(super) async fn call(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, CdpError> {
        self.call_with_timeout(session_id, method, params, DEFAULT_CALL_TIMEOUT)
            .await
    }

    pub(super) async fn call_with_timeout(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        self.dispatch(session_id, method, params, timeout, CallOwner::Browser)
            .await
    }

    pub(super) fn answering(&self, dialog: &str) -> bool {
        self.pending
            .borrow()
            .values()
            .any(|call| call.dialog.as_deref() == Some(dialog))
    }

    pub(super) fn dialog_opened(&self, session: &str, dialog: &str) {
        for call in self.pending.borrow_mut().values_mut() {
            if call.execution.as_deref() == Some(session) && call.dialog.is_none() {
                call.blocked_by = Some(dialog.into());
            }
        }
        self.settled.notify_waiters();
    }

    pub(super) fn blocks_execution(&self, session: &str, dialog: &str) -> bool {
        self.pending.borrow().values().any(|call| {
            call.execution.as_deref() == Some(session) && call.blocked_by.as_deref() == Some(dialog)
        })
    }

    pub(super) async fn answer_dialog(
        &self,
        session: &str,
        dialog: &str,
        params: Value,
        agent: bool,
    ) -> Reply {
        self.dispatch(
            Some(session),
            "Page.handleJavaScriptDialog",
            params,
            DEFAULT_CALL_TIMEOUT,
            CallOwner::Dialog(dialog, agent.then_some(session)),
        )
        .await
    }

    pub(super) async fn close_target(
        &self,
        target: &str,
        agent_session: Option<&str>,
        on_closed: impl FnOnce() + 'static,
    ) -> Reply {
        self.dispatch(
            None,
            "Target.closeTarget",
            json!({"targetId": target}),
            DEFAULT_CALL_TIMEOUT,
            CallOwner::Close(agent_session, Box::new(on_closed)),
        )
        .await
    }

    pub(super) async fn agent_call(
        &self,
        owner: &str,
        session: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Reply {
        self.dispatch(
            Some(session),
            method,
            params,
            timeout,
            CallOwner::Agent(owner),
        )
        .await
    }

    async fn dispatch(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
        owner: CallOwner<'_>,
    ) -> Reply {
        if self.closed.get() {
            return Err(CdpError::Closed);
        }
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session_id) = session_id {
            message["sessionId"] = Value::String(session_id.to_owned());
        }
        let Ok(mut bytes) = serde_json::to_vec(&message) else {
            return Err(CdpError::Closed);
        };
        bytes.push(0);
        let (sender, receiver) = oneshot::channel();
        let (execution, dialog, on_closed) = match owner {
            CallOwner::Agent(session) => (Some(session.to_owned()), None, None),
            CallOwner::Close(session, closed) => (session.map(str::to_owned), None, Some(closed)),
            CallOwner::Dialog(id, session) => {
                (session.map(str::to_owned), Some(id.to_owned()), None)
            }
            CallOwner::Browser => (None, None, None),
        };
        let tracked = execution.is_some() || dialog.is_some();
        let context = params["uniqueContextId"].as_str().map(str::to_owned);
        self.pending.borrow_mut().insert(
            id,
            PendingCall {
                sender,
                execution,
                context,
                dialog,
                blocked_by: None,
                on_closed,
            },
        );
        if self.outgoing.send(bytes).is_err() {
            self.pending.borrow_mut().remove(&id);
            return Err(CdpError::Closed);
        }
        if method == "Target.createTarget" {
            return receiver.await.unwrap_or(Err(CdpError::Closed));
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Err(CdpError::Closed),
            Err(_) => {
                if !tracked {
                    self.pending.borrow_mut().remove(&id);
                }
                Err(CdpError::Timeout(method.to_owned()))
            }
        }
    }

    pub(super) fn notify(&self, session_id: Option<&str>, method: &str, params: Value) {
        if self.closed.get() {
            return;
        }
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session_id) = session_id {
            message["sessionId"] = Value::String(session_id.to_owned());
        }
        if let Ok(mut bytes) = serde_json::to_vec(&message) {
            bytes.push(0);
            let _ = self.outgoing.send(bytes);
        }
    }

    fn receive(&self, mut message: Value) {
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let Some(pending) = self.finish(id) else {
                return;
            };
            let reply = match message.get("error") {
                Some(error) => Err(CdpError::Protocol {
                    code: error
                        .get("code")
                        .and_then(Value::as_i64)
                        .unwrap_or_default(),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Browser protocol error")
                        .to_owned(),
                }),
                None => Ok(message["result"].take()),
            };
            if let Some(closed) = pending.on_closed
                && reply.as_ref().is_ok_and(|result| result["success"] == true)
            {
                closed();
            }
            let _ = pending.sender.send(reply);
            return;
        }
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return;
        };
        let handler = self.on_event.borrow().clone();
        if let Some(handler) = handler {
            handler(CdpEvent {
                session_id: message
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                method: method.to_owned(),
                params: message["params"].take(),
            });
        }
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        self.settled.notify_waiters();
        for call in pending.into_values() {
            let _ = call.sender.send(Err(CdpError::Closed));
        }
        let handler = self.on_close.borrow_mut().take();
        self.on_event.borrow_mut().take();
        if let Some(handler) = handler {
            handler();
        }
    }
}

async fn write_loop(
    mut receiver: mpsc::UnboundedReceiver<Vec<u8>>,
    mut writer: impl AsyncWrite + Unpin,
    connection: Weak<CdpConnection>,
) {
    while let Some(bytes) = receiver.recv().await {
        if writer.write_all(&bytes).await.is_err() {
            break;
        }
    }
    if let Some(connection) = connection.upgrade() {
        connection.close();
    }
}

async fn read_loop(mut reader: impl AsyncRead + Unpin, connection: Weak<CdpConnection>) {
    let mut buffer: Vec<u8> = Vec::new();
    let mut skipping = false;
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    'messages: loop {
        let read = match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let Some(connection) = connection.upgrade() else {
            return;
        };
        for part in chunk[..read].split_inclusive(|byte| *byte == 0) {
            let complete = part.ends_with(&[0]);
            if skipping {
                skipping = !complete;
                continue;
            }
            buffer.extend_from_slice(part.strip_suffix(&[0]).unwrap_or(part));
            if buffer.len() > MAX_MESSAGE_BYTES {
                if let Some(id) = reply_id(&buffer)
                    && let Some(pending) = connection.finish(id)
                {
                    let _ = pending.sender.send(Err(CdpError::Protocol {
                        code: -32000,
                        message: "Browser reply exceeded the 64 MiB message limit.".into(),
                    }));
                }
                buffer = Vec::new();
                skipping = !complete;
                continue;
            }
            if !complete {
                continue;
            }
            let message = std::mem::take(&mut buffer);
            let decoded = if message.len() > 64 * 1024 {
                let Ok(decoded) = tokio::task::spawn_blocking(move || {
                    garcon_js::json::from_slice::<Value>(&message)
                })
                .await
                else {
                    break 'messages;
                };
                decoded
            } else {
                garcon_js::json::from_slice::<Value>(&message)
            };
            if let Ok(value) = decoded {
                connection.receive(value);
            }
        }
        if connection.is_closed() {
            break;
        }
    }
    if let Some(connection) = connection.upgrade() {
        connection.close();
    }
}

fn reply_id(message: &[u8]) -> Option<u64> {
    let header = message.get(..256)?;
    let end = header.iter().position(|byte| *byte == b',')?;
    let first = std::str::from_utf8(&header[..end])
        .ok()?
        .trim_start()
        .strip_prefix('{')?;
    let (key, value) = first.split_once(':')?;
    if key.trim() != "\"id\"" {
        return None;
    }
    value.trim().parse().ok()
}

#[cfg(test)]
pub(super) mod testing {
    use super::*;

    pub(crate) fn connected() -> (
        Rc<CdpConnection>,
        tokio::io::DuplexStream,
        tokio::io::DuplexStream,
    ) {
        let (client_reader, peer_writer) = tokio::io::duplex(1024 * 1024);
        let (peer_reader, client_writer) = tokio::io::duplex(1024 * 1024);
        (
            CdpConnection::start(client_reader, client_writer),
            peer_reader,
            peer_writer,
        )
    }
}
