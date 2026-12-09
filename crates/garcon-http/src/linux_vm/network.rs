//! Bridges a browser's Wisp WebSocket to its executor's proxy session.
//!
//! Packets pass through unchanged. Client packets are read only while fewer
//! than [`MAX_QUEUED_PACKETS`] wait for the executor, so a slow executor holds
//! the browser back through TCP. Executor packets are acknowledged once the
//! browser socket has written them, which bounds what the controller buffers
//! to the proxy's acknowledgement window.

use std::cell::Cell;
use std::future::poll_fn;
use std::rc::{Rc, Weak};
use std::time::Duration;

use bytes::Bytes;
use futures::FutureExt;
use futures::future::LocalBoxFuture;
use garcon_interface::execution_runtime::ExecutionRuntimeApi;
use garcon_interface::network_proxy::{NetworkProxySession, NetworkProxySink};
use garcon_interface::resources::ExecutorResult;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;
use tokio::time::{Instant, interval, sleep};
use tokio_util::sync::CancellationToken;
use yawc::OpCode;

use crate::websocket_auth::BrowserClose;
use crate::ws::transport::{BrowserRead, BrowserTransport, PrimaryTransport};

/// Accepts the Wisp client's 64 KiB coalesced segments with room to spare.
const MAX_CLIENT_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_QUEUED_PACKETS: usize = 64;
const ACK_RECHECK: Duration = Duration::from_millis(10);
const LIVENESS_CHECK: Duration = Duration::from_secs(15);
const IDLE_LIMIT: Duration = Duration::from_secs(60);

const CLOSE_ENDED: BrowserClose = BrowserClose {
    code: 1000,
    reason: "Linux VM network session ended",
};
const CLOSE_EXECUTOR: BrowserClose = BrowserClose {
    code: 1011,
    reason: "Executor network proxy unavailable",
};
const CLOSE_PROTOCOL: BrowserClose = BrowserClose {
    code: 1003,
    reason: "Wisp packets are binary",
};

struct BridgeSink<S> {
    transport: Weak<BrowserTransport<S>>,
    offered: Cell<u64>,
    /// Wakes the relay to acknowledge packets offered while it waited on input.
    delivered: Notify,
    ended: CancellationToken,
}

impl<S: AsyncRead + AsyncWrite + Unpin + 'static> NetworkProxySink for BridgeSink<S> {
    fn offer(&self, packets: &[Vec<u8>]) -> bool {
        let Some(transport) = self.transport.upgrade() else {
            return true;
        };
        for packet in packets {
            if !transport.send_binary(Bytes::copy_from_slice(packet)) {
                self.ended.cancel();
                return true;
            }
            self.offered.set(self.offered.get() + packet.len() as u64);
            self.delivered.notify_one();
        }
        true
    }

    fn closed(&self) {
        self.ended.cancel();
    }
}

async fn settle(
    sending: &mut Option<LocalBoxFuture<'static, ExecutorResult<()>>>,
) -> ExecutorResult<()> {
    match sending {
        Some(send) => send.await,
        None => futures::future::pending().await,
    }
}

pub(super) struct NetworkBridge {
    pub upgrade: OnUpgrade,
    pub relay: NetworkRelay,
}

pub(super) struct NetworkRelay {
    pub executor: Rc<dyn ExecutionRuntimeApi>,
    /// Cancelled when the session ends, is replaced, or the server shuts down.
    pub cancelled: CancellationToken,
    /// Whether the session's principal is still current.
    pub live: Box<dyn Fn() -> bool>,
}

impl NetworkBridge {
    pub(super) async fn run(self) {
        let Self { upgrade, relay } = self;
        let socket = tokio::select! {
            biased;
            () = relay.cancelled.cancelled() => return,
            socket = upgrade => match socket {
                Ok(socket) => socket,
                Err(_) => return,
            },
        };
        let Ok(transport) =
            BrowserTransport::new(TokioIo::new(socket), false, MAX_CLIENT_MESSAGE_BYTES, 0)
        else {
            return;
        };
        let close = relay.bridge(&transport).await;
        transport.close(close);
        transport.finish().await;
    }
}

impl NetworkRelay {
    async fn bridge<S>(&self, transport: &Rc<BrowserTransport<S>>) -> BrowserClose
    where
        S: AsyncRead + AsyncWrite + Unpin + 'static,
    {
        let sink = Rc::new(BridgeSink {
            transport: Rc::downgrade(transport),
            offered: Cell::new(0),
            delivered: Notify::new(),
            ended: self.cancelled.child_token(),
        });
        let opened = match self.executor.get_network_proxy_service(None).await {
            Ok(service) => service.open(sink.clone(), None).await,
            Err(error) => Err(error),
        };
        let Ok(session) = opened else {
            return CLOSE_EXECUTOR;
        };
        let close = self.relay(transport, &sink, &session).await;
        session.close().await;
        close
    }

    async fn relay<S>(
        &self,
        transport: &BrowserTransport<S>,
        sink: &BridgeSink<S>,
        session: &Rc<dyn NetworkProxySession>,
    ) -> BrowserClose
    where
        S: AsyncRead + AsyncWrite + Unpin + 'static,
    {
        let mut queued: Vec<Vec<u8>> = Vec::new();
        let mut sending: Option<LocalBoxFuture<'static, ExecutorResult<()>>> = None;
        let mut acknowledged = 0u64;
        let mut liveness = interval(LIVENESS_CHECK);
        loop {
            if sending.is_none() {
                let written = sink
                    .offered
                    .get()
                    .saturating_sub(transport.buffered_amount() as u64);
                let delivered = written.saturating_sub(acknowledged);
                if !queued.is_empty() || delivered > 0 {
                    acknowledged += delivered;
                    let packets = std::mem::take(&mut queued);
                    let session = Rc::clone(session);
                    sending =
                        Some(async move { session.send(packets, delivered).await }.boxed_local());
                }
            }
            let reading = queued.len() < MAX_QUEUED_PACKETS;
            let unacknowledged = sink.offered.get() > acknowledged;
            tokio::select! {
                biased;
                () = sink.ended.cancelled() => {
                    return if self.cancelled.is_cancelled() { CLOSE_ENDED } else { CLOSE_EXECUTOR };
                }
                result = settle(&mut sending), if sending.is_some() => {
                    sending = None;
                    if result.is_err() {
                        return CLOSE_EXECUTOR;
                    }
                }
                read = poll_fn(|cx| transport.poll_frame(cx)), if reading => match read {
                    Ok(BrowserRead::Frame(frame)) => match frame.opcode() {
                        OpCode::Binary => queued.push(frame.into_payload().to_vec()),
                        OpCode::Text => return CLOSE_PROTOCOL,
                        OpCode::Close => return CLOSE_ENDED,
                        _ => {}
                    },
                    Ok(BrowserRead::NextBatch) => tokio::task::yield_now().await,
                    Ok(BrowserRead::Closed) | Err(_) => return CLOSE_ENDED,
                },
                drained = poll_fn(|cx| transport.poll_drain(cx)), if !reading && transport.buffered_amount() > 0 => {
                    if drained.is_err() {
                        return CLOSE_ENDED;
                    }
                }
                () = sink.delivered.notified(), if sending.is_none() && !unacknowledged => {}
                () = sleep(ACK_RECHECK), if sending.is_none() && unacknowledged => {}
                _ = liveness.tick() => {
                    if !(self.live)() {
                        return CLOSE_ENDED;
                    }
                    if Instant::now().duration_since(transport.last_input()) > IDLE_LIMIT || transport.ping().is_err() {
                        transport.terminate();
                        return CLOSE_ENDED;
                    }
                }
            }
        }
    }
}
