//! Executor network proxy: Wisp v1 sessions that carry a browser-hosted Linux
//! VM's TCP and UDP traffic out through the executor's own network.
//!
//! Wisp packets cross this port unchanged; the executor parses them. Wisp
//! flow-controls only client-to-server data, so server-to-client packets are
//! bounded here instead: a session stops reading its sockets while more than
//! [`NETWORK_PROXY_WINDOW_BYTES`] of delivered packets are unacknowledged.

use std::rc::Rc;

use async_trait::async_trait;

use crate::resources::{ExecutorCallOptions, ExecutorResult};

/// Server-to-client bytes a session may deliver before the client
/// acknowledges them.
pub const NETWORK_PROXY_WINDOW_BYTES: u64 = 1024 * 1024;

/// Receives one session's server-to-client Wisp packets.
pub trait NetworkProxySink {
    /// Offers packets in order. Returns false when the sink cannot take them
    /// now; the session keeps them and offers them again shortly.
    fn offer(&self, packets: &[Vec<u8>]) -> bool;
    /// Reports that the executor ended the session and closed its sockets.
    fn closed(&self);
}

/// One proxy session, owned by the connection that opened it.
#[async_trait(?Send)]
pub trait NetworkProxySession {
    /// Forwards client packets and acknowledges `delivered_bytes` more
    /// server-to-client bytes, counted as the encoded packet lengths.
    async fn send(&self, packets: Vec<Vec<u8>>, delivered_bytes: u64) -> ExecutorResult<()>;
    /// Ends the session and closes its sockets. Idempotent.
    async fn close(&self);
}

#[async_trait(?Send)]
pub trait ExecutionNetworkProxyService {
    async fn open(
        &self,
        sink: Rc<dyn NetworkProxySink>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn NetworkProxySession>>;
}
