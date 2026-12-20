use std::cell::RefCell;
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

struct UnansweredCall<'a> {
    connection: &'a CdpConnection,
    id: u64,
    answered: bool,
}

impl Drop for UnansweredCall<'_> {
    fn drop(&mut self) {
        if !self.answered {
            let removed = self.connection.state.borrow_mut().pending.remove(&self.id);
            drop(removed);
        }
    }
}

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

enum ConnectionPhase {
    Open { next_id: u64 },
    Closed,
}

struct ConnectionState {
    phase: ConnectionPhase,
    pending: HashMap<u64, PendingCall>,
    on_event: Option<EventHandler>,
    on_close: Option<CloseHandler>,
}

pub(super) struct CdpConnection {
    state: RefCell<ConnectionState>,
    settled: tokio::sync::Notify,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
}

impl CdpConnection {
    pub(super) fn start(
        reader: impl AsyncRead + Unpin + 'static,
        writer: impl AsyncWrite + Unpin + 'static,
    ) -> Rc<CdpConnection> {
        let (outgoing, receiver) = mpsc::unbounded_channel();
        let connection = Rc::new(CdpConnection {
            state: RefCell::new(ConnectionState {
                phase: ConnectionPhase::Open { next_id: 1 },
                pending: HashMap::new(),
                on_event: None,
                on_close: None,
            }),
            settled: tokio::sync::Notify::new(),
            outgoing,
        });
        spawn_local(write_loop(receiver, writer, Rc::downgrade(&connection)));
        spawn_local(read_loop(reader, Rc::downgrade(&connection)));
        connection
    }

    pub(super) fn set_event_handler(&self, handler: EventHandler) {
        let previous = self.state.borrow_mut().on_event.replace(handler);
        drop(previous);
    }

    pub(super) fn set_close_handler(&self, handler: CloseHandler) {
        let previous = self.state.borrow_mut().on_close.replace(handler);
        drop(previous);
    }

    pub(super) fn is_closed(&self) -> bool {
        matches!(self.state.borrow().phase, ConnectionPhase::Closed)
    }

    fn reserve_id(&self) -> Result<u64, CdpError> {
        let mut state = self.state.borrow_mut();
        let ConnectionPhase::Open { next_id } = &mut state.phase else {
            return Err(CdpError::Closed);
        };
        let id = *next_id;
        *next_id += 1;
        Ok(id)
    }

    fn retire_calls(&self, mut matches: impl FnMut(&PendingCall) -> bool) -> Vec<PendingCall> {
        self.state
            .borrow_mut()
            .pending
            .extract_if(|_, call| matches(call))
            .map(|(_, call)| call)
            .collect()
    }

    pub(super) fn executing(&self, session: &str) -> bool {
        self.state
            .borrow()
            .pending
            .values()
            .any(|call| call.execution.as_deref() == Some(session))
    }

    pub(super) async fn execution_changed(&self) {
        self.settled.notified().await;
    }

    pub(super) fn retire_session(&self, session: &str) {
        drop(self.retire_calls(|call| call.execution.as_deref() == Some(session)));
        self.settled.notify_waiters();
    }

    pub(super) fn retire_evaluations(&self, session: &str, context: Option<&str>) {
        for call in self.retire_calls(|call| {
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
        let pending = self.state.borrow_mut().pending.remove(&id)?;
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

    pub(super) fn send_until_reply(
        self: &Rc<Self>,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Reply> + 'static {
        let sent = self
            .enqueue(session_id, method, params, CallOwner::Browser)
            .map(|(id, receiver, _)| (Rc::clone(self), id, receiver));
        async move {
            let (connection, id, receiver) = sent?;
            connection.until_reply(id, receiver).await
        }
    }

    pub(super) fn answering(&self, dialog: &str) -> bool {
        self.state
            .borrow()
            .pending
            .values()
            .any(|call| call.dialog.as_deref() == Some(dialog))
    }

    pub(super) fn dialog_opened(&self, session: &str, dialog: &str) {
        for call in self.state.borrow_mut().pending.values_mut() {
            if call.execution.as_deref() == Some(session) && call.dialog.is_none() {
                call.blocked_by = Some(dialog.into());
            }
        }
        self.settled.notify_waiters();
    }

    pub(super) fn blocks_execution(&self, session: &str, dialog: &str) -> bool {
        self.state.borrow().pending.values().any(|call| {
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

    fn enqueue(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        owner: CallOwner<'_>,
    ) -> Result<(u64, oneshot::Receiver<Reply>, bool), CdpError> {
        let id = self.reserve_id()?;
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
        let displaced = self.state.borrow_mut().pending.insert(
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
        drop(displaced);
        if self.outgoing.send(bytes).is_err() {
            let removed = self.state.borrow_mut().pending.remove(&id);
            drop(removed);
            return Err(CdpError::Closed);
        }
        Ok((id, receiver, tracked))
    }

    async fn dispatch(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
        owner: CallOwner<'_>,
    ) -> Reply {
        let (id, receiver, tracked) = self.enqueue(session_id, method, params, owner)?;
        if method == "Target.createTarget" {
            return self.until_reply(id, receiver).await;
        }
        let mut waiting = UnansweredCall {
            connection: self,
            id,
            answered: tracked,
        };
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(reply)) => {
                waiting.answered = true;
                reply
            }
            Ok(Err(_)) => {
                waiting.answered = true;
                Err(CdpError::Closed)
            }
            Err(_) => Err(CdpError::Timeout(method.to_owned())),
        }
    }

    async fn until_reply(&self, id: u64, receiver: oneshot::Receiver<Reply>) -> Reply {
        let mut waiting = UnansweredCall {
            connection: self,
            id,
            answered: false,
        };
        let reply = receiver.await.unwrap_or(Err(CdpError::Closed));
        waiting.answered = true;
        reply
    }

    pub(super) fn notify(&self, session_id: Option<&str>, method: &str, params: Value) {
        let Ok(id) = self.reserve_id() else {
            return;
        };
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
        let handler = self.state.borrow().on_event.clone();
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
        let (pending, events, handler) = {
            let mut state = self.state.borrow_mut();
            if matches!(state.phase, ConnectionPhase::Closed) {
                return;
            }
            state.phase = ConnectionPhase::Closed;
            (
                std::mem::take(&mut state.pending),
                state.on_event.take(),
                state.on_close.take(),
            )
        };
        self.settled.notify_waiters();
        for call in pending.into_values() {
            let _ = call.sender.send(Err(CdpError::Closed));
        }
        drop(events);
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

    pub(crate) fn pending_calls(connection: &CdpConnection) -> usize {
        connection.state.borrow().pending.len()
    }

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

    #[tokio::test(flavor = "current_thread")]
    async fn retiring_a_session_releases_callbacks_outside_the_connection_borrow() {
        tokio::task::LocalSet::new()
            .run_until(async {
                struct Probe(Weak<CdpConnection>, Rc<std::cell::Cell<bool>>);
                impl Drop for Probe {
                    fn drop(&mut self) {
                        let connection = self.0.upgrade().unwrap();
                        assert!(!connection.executing("session"));
                        connection.close();
                        self.1.set(true);
                    }
                }
                let (connection, _reader, _writer) = connected();
                let released = Rc::new(std::cell::Cell::new(false));
                let probe = Probe(Rc::downgrade(&connection), released.clone());
                let close = connection.close_target("target", Some("session"), move || drop(probe));
                let retire = async {
                    assert!(connection.executing("session"));
                    connection.retire_session("session");
                };
                let (result, ()) = tokio::join!(biased; close, retire);
                assert!(matches!(result, Err(CdpError::Closed)));
                assert!(released.get());
                assert!(connection.is_closed());
            })
            .await;
    }
}
