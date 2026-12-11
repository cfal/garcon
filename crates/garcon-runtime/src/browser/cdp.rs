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

pub(super) struct CdpConnection {
    next_id: Cell<u64>,
    pending: RefCell<HashMap<u64, oneshot::Sender<Reply>>>,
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
        self.pending.borrow_mut().insert(id, sender);
        if self.outgoing.send(bytes).is_err() {
            self.pending.borrow_mut().remove(&id);
            return Err(CdpError::Closed);
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Err(CdpError::Closed),
            Err(_) => {
                self.pending.borrow_mut().remove(&id);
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

    fn receive(&self, message: Value) {
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let Some(sender) = self.pending.borrow_mut().remove(&id) else {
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
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = sender.send(reply);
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
                params: message.get("params").cloned().unwrap_or(Value::Null),
            });
        }
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        let pending = std::mem::take(&mut *self.pending.borrow_mut());
        for sender in pending.into_values() {
            let _ = sender.send(Err(CdpError::Closed));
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
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    loop {
        let read = match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let Some(connection) = connection.upgrade() else {
            return;
        };
        let mut start = 0;
        for (index, byte) in chunk[..read].iter().enumerate() {
            if *byte != 0 {
                continue;
            }
            buffer.extend_from_slice(&chunk[start..index]);
            start = index + 1;
            let message = std::mem::take(&mut buffer);
            if let Ok(value) = garcon_js::json::from_slice::<Value>(&message) {
                connection.receive(value);
            }
        }
        buffer.extend_from_slice(&chunk[start..read]);
        if buffer.len() > MAX_MESSAGE_BYTES || connection.is_closed() {
            break;
        }
    }
    if let Some(connection) = connection.upgrade() {
        connection.close();
    }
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
