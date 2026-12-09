//! Network proxy sessions over the executor's bulk lane.
//!
//! Each session is bound to the bulk lane session that opened it. Losing that
//! lane closes the session here as well, so the browser's Wisp socket closes
//! and the guest's client reconnects through a fresh session.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use garcon_interface::network_proxy::{
    ExecutionNetworkProxyService, NetworkProxySession, NetworkProxySink,
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_link::network_proxy_protocol::{
    NetworkProxyCloseRequest, NetworkProxyEvent, NetworkProxyNotification, NetworkProxyOpenRequest,
    NetworkProxySendRequest, decode_packets, encode_packets,
};
use garcon_link::rpc::{ExecutorRpc, RpcCallOptions};
use garcon_link::rpc_lane::RpcLane;
use garcon_link::rpc_protocol::method;
use uuid::Uuid;

use super::sessions::{HeldCallOptions, RemoteSessions};
use super::wire::{encode, own_rpc_error};

struct Route {
    rpc: Weak<ExecutorRpc>,
    sink: Rc<dyn NetworkProxySink>,
}

pub(crate) struct RemoteNetworkProxyService {
    sessions: Rc<RemoteSessions>,
    routes: Rc<RefCell<HashMap<String, Route>>>,
}

impl RemoteNetworkProxyService {
    pub(crate) fn new(sessions: Rc<RemoteSessions>) -> Self {
        Self {
            sessions,
            routes: Rc::default(),
        }
    }

    /// Routes one notification from the lane that owns its session.
    pub(crate) fn receive(&self, notification: NetworkProxyNotification, rpc: &Rc<ExecutorRpc>) {
        let sink = {
            let routes = self.routes.borrow();
            let Some(route) = routes.get(&notification.session_id) else {
                return;
            };
            if !route
                .rpc
                .upgrade()
                .is_some_and(|owner| Rc::ptr_eq(&owner, rpc))
            {
                return;
            }
            Rc::clone(&route.sink)
        };
        match notification.event {
            NetworkProxyEvent::Packets { packets } => match decode_packets(&packets) {
                // The executor stays within the acknowledgement window, so the
                // controller's sink takes every packet the window admits.
                Ok(packets) => {
                    sink.offer(&packets);
                }
                Err(_) => self.end(&notification.session_id),
            },
            NetworkProxyEvent::Closed => self.end(&notification.session_id),
        }
    }

    /// Ends every session, as when the primary session that fences bulk is lost.
    pub(crate) fn disconnect_all(&self) {
        let ids: Vec<String> = self.routes.borrow().keys().cloned().collect();
        for id in ids {
            self.end(&id);
        }
    }

    /// Ends every session the lost lane session carried.
    pub(crate) fn disconnect(&self, rpc: &Rc<ExecutorRpc>) {
        let lost: Vec<String> = self
            .routes
            .borrow()
            .iter()
            .filter(|(_, route)| {
                route
                    .rpc
                    .upgrade()
                    .is_none_or(|owner| Rc::ptr_eq(&owner, rpc))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in lost {
            self.end(&id);
        }
    }

    fn end(&self, id: &str) {
        let route = self.routes.borrow_mut().remove(id);
        if let Some(route) = route {
            route.sink.closed();
        }
    }
}

#[async_trait(?Send)]
impl ExecutionNetworkProxyService for RemoteNetworkProxyService {
    async fn open(
        &self,
        sink: Rc<dyn NetworkProxySink>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn NetworkProxySession>> {
        let options = HeldCallOptions::from(options);
        let held = self.sessions.acquire(RpcLane::Bulk, &options).await?;
        let rpc = held.backing.rpc.clone();
        let session_id = Uuid::new_v4().to_string();
        self.routes.borrow_mut().insert(
            session_id.clone(),
            Route {
                rpc: Rc::downgrade(&rpc),
                sink,
            },
        );
        let opened = rpc
            .call(
                "",
                method::NETWORK_PROXY_OPEN,
                encode(NetworkProxyOpenRequest {
                    session_id: session_id.clone(),
                })?,
                held.rpc_options(&options),
            )
            .await
            .map_err(own_rpc_error);
        if let Err(error) = opened {
            self.routes.borrow_mut().remove(&session_id);
            // A lost reply may leave the session open on the executor.
            drop(close(&rpc, &session_id));
            return Err(error);
        }
        Ok(Rc::new(RemoteNetworkProxySession {
            rpc,
            session_id,
            routes: Rc::downgrade(&self.routes),
        }))
    }
}

struct RemoteNetworkProxySession {
    rpc: Rc<ExecutorRpc>,
    session_id: String,
    routes: Weak<RefCell<HashMap<String, Route>>>,
}

impl RemoteNetworkProxySession {
    fn forget(&self) -> bool {
        self.routes
            .upgrade()
            .and_then(|routes| routes.borrow_mut().remove(&self.session_id))
            .is_some()
    }
}

#[async_trait(?Send)]
impl NetworkProxySession for RemoteNetworkProxySession {
    async fn send(&self, packets: Vec<Vec<u8>>, delivered_bytes: u64) -> ExecutorResult<()> {
        let request = encode(NetworkProxySendRequest {
            session_id: self.session_id.clone(),
            packets: encode_packets(&packets),
            delivered_bytes: delivered_bytes as f64,
        })?;
        self.rpc
            .call(
                "",
                method::NETWORK_PROXY_SEND,
                request,
                RpcCallOptions::default(),
            )
            .await
            .map_err(own_rpc_error)?;
        Ok(())
    }

    async fn close(&self) {
        if self.forget() {
            let _ = close(&self.rpc, &self.session_id).await;
        }
    }
}

impl Drop for RemoteNetworkProxySession {
    fn drop(&mut self) {
        if self.forget() {
            // Dispatch starts synchronously; nothing awaits the reply.
            drop(close(&self.rpc, &self.session_id));
        }
    }
}

fn close(rpc: &Rc<ExecutorRpc>, session_id: &str) -> impl std::future::Future<Output = ()> + use<> {
    let call = encode(NetworkProxyCloseRequest {
        session_id: session_id.to_owned(),
    })
    .map(|request| {
        rpc.call(
            "",
            method::NETWORK_PROXY_CLOSE,
            request,
            RpcCallOptions::default(),
        )
    });
    async move {
        if let Ok(call) = call {
            let _ = call.await;
        }
    }
}
