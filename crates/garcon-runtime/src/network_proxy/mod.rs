//! The executor's Wisp proxy for browser-hosted Linux VMs.
//!
//! A session's sockets live on this executor, so the guest reaches the
//! executor's network, including its `localhost`, as the executor's own
//! processes do. Sessions are ephemeral: they end with the connection that
//! opened them, and the guest sees their streams reset.

mod session;
mod wisp;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use garcon_interface::network_proxy::{
    ExecutionNetworkProxyService, NetworkProxySession, NetworkProxySink,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};

use session::Session;

/// Concurrent sessions per executor; each is one VM's network.
pub const MAX_NETWORK_PROXY_SESSIONS: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum NetworkProxyError {
    #[error("Too many Linux VM network sessions on this executor")]
    TooManySessions,
    #[error("The executor network proxy is shut down")]
    ShutDown,
    #[error("The Linux VM network session is closed")]
    Closed,
}

#[derive(Default)]
struct Registry {
    sessions: RefCell<Vec<Weak<Session>>>,
    shut_down: Cell<bool>,
}

impl Registry {
    fn live(&self) -> usize {
        let mut sessions = self.sessions.borrow_mut();
        sessions.retain(|session| {
            session
                .upgrade()
                .is_some_and(|session| !session.is_closed())
        });
        sessions.len()
    }
}

/// Owns every session of one executor process.
#[derive(Default)]
pub struct NetworkProxyRuntime {
    registry: Rc<Registry>,
}

impl NetworkProxyRuntime {
    pub fn service(&self) -> Rc<NetworkProxyService> {
        Rc::new(NetworkProxyService {
            registry: Rc::clone(&self.registry),
        })
    }

    /// Ends every session and refuses new ones.
    pub fn shutdown(&self) {
        self.registry.shut_down.set(true);
        for session in self.registry.sessions.take() {
            if let Some(session) = session.upgrade() {
                session.end();
            }
        }
    }
}

pub struct NetworkProxyService {
    registry: Rc<Registry>,
}

#[async_trait(?Send)]
impl ExecutionNetworkProxyService for NetworkProxyService {
    async fn open(
        &self,
        sink: Rc<dyn NetworkProxySink>,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn NetworkProxySession>> {
        if self.registry.shut_down.get() {
            return Err(Box::new(NetworkProxyError::ShutDown));
        }
        if self.registry.live() >= MAX_NETWORK_PROXY_SESSIONS {
            return Err(Box::new(NetworkProxyError::TooManySessions));
        }
        let session = Session::open(sink);
        self.registry
            .sessions
            .borrow_mut()
            .push(Rc::downgrade(&session));
        Ok(Rc::new(ProxySession(session)))
    }
}

struct ProxySession(Rc<Session>);

impl Drop for ProxySession {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[async_trait(?Send)]
impl NetworkProxySession for ProxySession {
    async fn send(&self, packets: Vec<Vec<u8>>, delivered_bytes: u64) -> ExecutorResult<()> {
        if self.0.is_closed() {
            return Err(Box::new(NetworkProxyError::Closed));
        }
        if let Err(error) = self.0.receive(&packets, delivered_bytes) {
            self.0.close();
            return Err(Box::new(error));
        }
        Ok(())
    }

    async fn close(&self) {
        self.0.close();
    }
}

#[cfg(test)]
mod tests;
