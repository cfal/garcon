//! Serves network proxy sessions to one bulk lane session.
//!
//! A session belongs to the lane session that opened it: losing that lane
//! closes its sockets, and the controller's Wisp socket closes with it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use garcon_interface::network_proxy::{
    ExecutionNetworkProxyService, NetworkProxySession, NetworkProxySink,
};
use garcon_link::message_session::SessionError;
use garcon_link::network_proxy_protocol::{
    NetworkProxyEvent, NetworkProxyNotification, encode_packets, parse_network_proxy_close,
    parse_network_proxy_open, parse_network_proxy_send,
};
use garcon_link::rpc::{ExecutorRpc, RpcResult};
use garcon_link::rpc_protocol::method;
use serde_json::Value;

use crate::executor_rpc_server::{reply, shared_error};

/// Sessions one lane session may hold. The runtime bounds all lanes together.
const MAX_LANE_SESSIONS: usize = 16;

struct LinkSink {
    endpoint: Weak<ExecutorRpc>,
    session_id: String,
}

impl LinkSink {
    fn offer_event(&self, event: NetworkProxyEvent) -> bool {
        self.endpoint.upgrade().is_some_and(|endpoint| {
            endpoint.offer_network_proxy(&NetworkProxyNotification {
                session_id: self.session_id.clone(),
                event,
            })
        })
    }
}

impl NetworkProxySink for LinkSink {
    fn offer(&self, packets: &[Vec<u8>]) -> bool {
        self.offer_event(NetworkProxyEvent::Packets {
            packets: encode_packets(packets),
        })
    }

    fn closed(&self) {
        // Best effort: a lane too full to take this is closing the socket anyway.
        self.offer_event(NetworkProxyEvent::Closed);
    }
}

pub(crate) struct NetworkProxyRpcServer {
    service: Rc<dyn ExecutionNetworkProxyService>,
    endpoint: Weak<ExecutorRpc>,
    sessions: RefCell<HashMap<String, Rc<dyn NetworkProxySession>>>,
    disposed: Cell<bool>,
}

impl NetworkProxyRpcServer {
    pub(crate) fn new(
        service: Rc<dyn ExecutionNetworkProxyService>,
        endpoint: &Rc<ExecutorRpc>,
    ) -> Self {
        Self {
            service,
            endpoint: Rc::downgrade(endpoint),
            sessions: RefCell::default(),
            disposed: Cell::new(false),
        }
    }

    pub(crate) async fn handle(&self, method: &str, request: &Value) -> RpcResult {
        match method {
            method::NETWORK_PROXY_OPEN => {
                let id = parse_network_proxy_open(request).map_err(shared_error)?;
                self.open(id).await
            }
            method::NETWORK_PROXY_SEND => {
                let (id, packets, delivered) =
                    parse_network_proxy_send(request).map_err(shared_error)?;
                let session = self.session(&id)?;
                let result = session.send(packets, delivered).await;
                if result.is_err() {
                    self.sessions.borrow_mut().remove(&id);
                }
                reply(result)
            }
            method::NETWORK_PROXY_CLOSE => {
                let id = parse_network_proxy_close(request).map_err(shared_error)?;
                let session = self.sessions.borrow_mut().remove(&id);
                if let Some(session) = session {
                    session.close().await;
                }
                reply(Ok(()))
            }
            _ => Err(shared_error(NetworkProxyRpcError::UnknownMethod)),
        }
    }

    async fn open(&self, session_id: String) -> RpcResult {
        if self.sessions.borrow().contains_key(&session_id) {
            return Err(shared_error(NetworkProxyRpcError::DuplicateSession));
        }
        if self.disposed.get() || self.sessions.borrow().len() >= MAX_LANE_SESSIONS {
            return Err(shared_error(NetworkProxyRpcError::TooManySessions));
        }
        let sink = Rc::new(LinkSink {
            endpoint: self.endpoint.clone(),
            session_id: session_id.clone(),
        });
        let session = self
            .service
            .open(sink, None)
            .await
            .map_err(|error| shared_error(NetworkProxyRpcError::Service(error.to_string())))?;
        if self.disposed.get() {
            session.close().await;
            return Err(shared_error(NetworkProxyRpcError::Closed));
        }
        self.sessions
            .borrow_mut()
            .insert(session_id.clone(), session);
        reply(Ok(()))
    }

    fn session(&self, id: &str) -> Result<Rc<dyn NetworkProxySession>, SessionError> {
        self.sessions
            .borrow()
            .get(id)
            .cloned()
            .ok_or_else(|| shared_error(NetworkProxyRpcError::Closed))
    }

    /// Closes every session when the lane session ends.
    pub(crate) fn dispose(&self) {
        self.disposed.set(true);
        // Dropping the runtime handles closes their sockets synchronously.
        self.sessions.take();
    }
}

#[derive(Debug, thiserror::Error)]
enum NetworkProxyRpcError {
    #[error("Unknown network proxy method")]
    UnknownMethod,
    #[error("Too many Linux VM network sessions on this connection")]
    TooManySessions,
    #[error("The Linux VM network session already exists")]
    DuplicateSession,
    #[error("The Linux VM network session is closed")]
    Closed,
    #[error("{0}")]
    Service(String),
}
