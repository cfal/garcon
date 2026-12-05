//! Browser socket admission, auth publication fences, and the session loop.

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Waker};
use std::time::Duration;

use bytes::Bytes;
use garcon_base::event_loop::{microtask_hop, yield_to_event_loop};
use garcon_base::event_loop_stalls::ActivityTracker;
use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_base::panic_containment::{contain_future, contain_sync, test_fault};
use garcon_base::subscription::Subscription;
use garcon_contract::ws_events::{SessionWsMessage, WsFaultMessage};
use garcon_js::{Clock, Number, json};
use garcon_stores::auth::service::LocalAuthService;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use uuid::Uuid;
use yawc::OpCode;

use crate::terminal_controller::TerminalController;
use crate::websocket_auth::{BrowserAuth, BrowserClose, BrowserPrincipal};
use crate::websocket_capacity::{Reservation, WebSocketAdmissionController};

use super::primary_delivery::{PrimaryPeer, PrimarySocketDelivery};
use super::terminal_stream::TerminalStreams;
use super::transport::{BrowserRead, BrowserTransport, PrimaryTransport};
use super::{
    BroadcastTopic, CHAT_TOPIC, chat_session_state::BrowserChatServices, primary::PrimaryHandler,
};

// Bun applies the shared listener's Noise ceiling first, then the browser limit.
const SHARED_MESSAGE_FLOOR: usize = 65_535;
const SHARED_WRITE_BUDGET_FLOOR: usize = 32 * 1024 * 1024;
const MESSAGE_TOO_LARGE: BrowserClose = BrowserClose {
    code: 1009,
    reason: "Message exceeds the configured size limit",
};

pub struct BrowserSocketOptions {
    pub max_clients: usize,
    pub limits: BrowserSocketLimits,
    pub auth_disabled: bool,
    pub shutting_down: Rc<Cell<bool>>,
}

pub struct BrowserSocketLimits {
    idle_seconds: u16,
    max_message_bytes: usize,
    shared_message_bytes: usize,
    backpressure_bytes: usize,
    shared_backpressure_bytes: usize,
}

impl BrowserSocketLimits {
    pub fn from_config(
        max_message: Number,
        idle: Number,
        backpressure: Number,
    ) -> Result<Self, &'static str> {
        // Bun.serve takes JSC's signed 52-bit integers, then narrows the
        // shared listener options to u32, u16 and u32, respectively.
        fn bun_integer(value: f64) -> bool {
            value.fract() == 0.0 && (0.0..(1_u64 << 51) as f64).contains(&value)
        }
        let max_message = max_message.0;
        let idle = idle.0;
        let backpressure = backpressure.0;
        if !bun_integer(max_message) {
            return Err("websocket expects maxPayloadLength to be an integer");
        }
        if !bun_integer(idle) {
            return Err("websocket expects idleTimeout to be an integer");
        }
        let idle_seconds = idle as u64 as u16;
        if idle_seconds > 960 {
            return Err("websocket expects idleTimeout to be 960 or less");
        }
        if !bun_integer(backpressure) {
            return Err("websocket expects backpressureLimit to be an integer");
        }
        Ok(Self {
            idle_seconds,
            max_message_bytes: max_message as usize,
            shared_message_bytes: (max_message as u64).max(SHARED_MESSAGE_FLOOR as u64) as u32
                as usize,
            backpressure_bytes: backpressure as usize,
            shared_backpressure_bytes: (backpressure as u64).max(SHARED_WRITE_BUDGET_FLOOR as u64)
                as u32 as usize,
        })
    }
}

#[async_trait::async_trait(?Send)]
pub(crate) trait PrimaryRequests {
    async fn message(&self, peer: &Rc<PrimaryPeer>, bytes: Bytes);
    fn closed(&self, _peer: &Rc<PrimaryPeer>, _close: BrowserCloseDiagnostic) {}
    fn drained(&self, _peer: &Rc<PrimaryPeer>) {}
}

pub(crate) struct BrowserCloseDiagnostic {
    pub(super) code: u16,
    pub(super) reason: String,
}

impl BrowserCloseDiagnostic {
    fn received(payload: &[u8]) -> Self {
        if let Some((code, reason)) = payload.split_first_chunk::<2>() {
            Self {
                code: u16::from_be_bytes(*code),
                reason: String::from_utf8_lossy(reason).into_owned(),
            }
        } else {
            Self::ended(None, if payload.is_empty() { 1005 } else { 1006 })
        }
    }

    fn ended(local_close: Option<BrowserClose>, fallback: u16) -> Self {
        match local_close {
            Some(close) => Self {
                code: close.code,
                reason: close.reason.into(),
            },
            None => Self {
                code: fallback,
                reason: String::new(),
            },
        }
    }
}

pub struct BrowserSockets {
    pub(super) options: BrowserSocketOptions,
    pub(super) auth: BrowserAuth,
    pub(super) admission: Rc<WebSocketAdmissionController>,
    delivery: PrimarySocketDelivery,
    primary: Rc<dyn PrimaryRequests>,
    pending_upgrades: CancellationToken,
    tasks: TaskTracker,
    unsubscribe: RefCell<Option<Subscription>>,
    logger: ScopedLogger,
    // The original reports a failed message through the server's logger.
    server_logger: Rc<ScopedLogger>,
}

impl BrowserSockets {
    pub fn new_with_chat_services(
        options: BrowserSocketOptions,
        auth: Rc<LocalAuthService>,
        instance_id: String,
        clock: Rc<dyn Clock>,
        chat: BrowserChatServices,
        terminals: Rc<TerminalController>,
        activities: Rc<ActivityTracker>,
    ) -> Result<Rc<Self>, Box<dyn Error>> {
        Self::with_handler(
            options,
            auth,
            Rc::new(PrimaryHandler::new(
                instance_id,
                clock.clone(),
                chat,
                TerminalStreams::new(terminals, clock),
                activities,
            )),
        )
    }

    pub(crate) fn with_handler(
        options: BrowserSocketOptions,
        auth: Rc<LocalAuthService>,
        primary: Rc<dyn PrimaryRequests>,
    ) -> Result<Rc<Self>, Box<dyn Error>> {
        let admission = WebSocketAdmissionController::new(options.max_clients)?;
        let sockets = Rc::new(Self {
            auth: BrowserAuth {
                service: auth.shared(),
                disabled: options.auth_disabled,
            },
            delivery: PrimarySocketDelivery::new(options.limits.backpressure_bytes),
            options,
            admission,
            primary,
            pending_upgrades: CancellationToken::new(),
            tasks: TaskTracker::new(),
            unsubscribe: RefCell::new(None),
            logger: create_logger("ws:primary"),
            server_logger: Rc::new(create_logger("server")),
        });
        let weak = Rc::downgrade(&sockets);
        let stop = auth.on_change(Rc::new(move |_| {
            if let Some(sockets) = weak.upgrade() {
                sockets
                    .delivery
                    .retire_where(|principal| sockets.auth.rejection(principal));
            }
            Ok(())
        }));
        *sockets.unsubscribe.borrow_mut() = Some(stop);
        Ok(sockets)
    }

    pub(super) fn begin_upgrade(
        self: &Rc<Self>,
        upgrade: OnUpgrade,
        extension: Option<&'static str>,
        reservation: Reservation,
        principal: BrowserPrincipal,
    ) {
        let sockets = Rc::clone(self);
        self.tasks.spawn_local(async move {
            sockets
                .accept(upgrade, extension, reservation, principal)
                .await;
        });
    }

    async fn accept(
        &self,
        upgrade: OnUpgrade,
        extension: Option<&'static str>,
        reservation: Reservation,
        principal: BrowserPrincipal,
    ) {
        let socket = tokio::select! {
            biased;
            result = upgrade => match result {
                Ok(socket) => socket,
                Err(_) => return,
            },
            () = self.pending_upgrades.cancelled() => return,
        };
        let transport = match BrowserTransport::new(
            TokioIo::new(socket),
            extension,
            self.options.limits.shared_message_bytes,
            self.options.limits.shared_backpressure_bytes,
        ) {
            Ok(transport) => transport,
            Err(error) => {
                self.logger
                    .error(&format!("Browser WebSocket transport failed: {error}"));
                return;
            }
        };
        self.open_transport(transport, reservation, principal).await;
    }

    async fn open_transport<S>(
        &self,
        transport: Rc<BrowserTransport<S>>,
        reservation: Reservation,
        principal: BrowserPrincipal,
    ) where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + 'static,
    {
        if let Some(rejection) = self.auth.rejection(&principal) {
            drop(reservation);
            transport.close(rejection);
            transport.finish().await;
            return;
        }
        if let Err(error) = reservation.confirm() {
            drop(reservation);
            transport.close(BrowserClose {
                code: 1013,
                reason: error.reason(),
            });
            transport.finish().await;
            return;
        }
        let id = reservation.id();
        let peer = self.delivery.add(reservation, principal, transport.clone());
        let session = BrowserSessionGuard {
            sockets: self,
            id,
            peer: Some(Rc::clone(&peer)),
        };
        let (close, failure) = if peer.is_open() {
            peer.subscribe(CHAT_TOPIC);
            match contain_future("ws.primary.session", self.drive(&peer, &transport)).await {
                Ok(close) => (close, None),
                Err(report) => {
                    transport.terminate();
                    let close = BrowserCloseDiagnostic::ended(transport.local_close(), 1006);
                    (close, Some(report))
                }
            }
        } else {
            (
                BrowserCloseDiagnostic::ended(transport.local_close(), 1006),
                None,
            )
        };
        test_fault::maybe_panic("ws.primary.session_end");
        session.release(close);
        if let Some(report) = failure {
            report.log(&self.logger, "Browser WebSocket session failed");
        }
        transport.finish().await;
    }

    async fn drive<S>(
        &self,
        peer: &Rc<PrimaryPeer>,
        transport: &BrowserTransport<S>,
    ) -> BrowserCloseDiagnostic
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let mut idle = IdleTimer::new(self.options.limits.idle_seconds, transport.last_input());
        while peer.is_open() {
            idle.observe(transport.last_input());
            let frame = tokio::select! {
                () = idle.wait() => {
                    idle.observe(transport.last_input());
                    match idle.tick(Instant::now()) {
                        IdleAction::Wait => {}
                        IdleAction::Ping if transport.ping().is_ok() => {}
                        IdleAction::Ping | IdleAction::Terminate => {
                            transport.terminate();
                            break;
                        }
                    }
                    continue;
                }
                frame = poll_fn(|cx| {
                    let pending = transport.buffered_amount() > 0;
                    let frame = transport.poll_frame(cx);
                    if pending
                        && transport.buffered_amount() == 0
                        && peer.is_open()
                        && let Err(report) =
                            contain_sync("ws.primary.drained", || self.primary.drained(peer))
                    {
                        report.log(&self.logger, "primary WebSocket drain failed");
                    }
                    frame
                }) => frame,
            };
            let frame = match frame {
                Ok(BrowserRead::Frame(frame)) => frame,
                Ok(BrowserRead::NextBatch) => {
                    yield_to_event_loop().await;
                    continue;
                }
                Ok(BrowserRead::Closed) | Err(_) => break,
            };
            match frame.opcode() {
                OpCode::Close => return BrowserCloseDiagnostic::received(frame.payload()),
                OpCode::Text | OpCode::Binary => {
                    if let Some(rejection) = self.auth.rejection(&peer.principal) {
                        peer.close(rejection);
                        break;
                    }
                    if frame.payload().len() > self.options.limits.max_message_bytes {
                        peer.close(MESSAGE_TOO_LARGE);
                        break;
                    }
                    test_fault::maybe_panic("ws.primary.session");
                    self.dispatch_message(peer, frame.into_payload());
                    // Bun checkpoints after each message callback, even within a read.
                    // One local hop lets queued work run, but cannot drain arbitrary chains.
                    microtask_hop().await;
                }
                _ => {}
            }
        }
        BrowserCloseDiagnostic::ended(transport.local_close(), 1006)
    }

    fn dispatch_message(&self, peer: &Rc<PrimaryPeer>, payload: Bytes) {
        let primary = Rc::clone(&self.primary);
        let peer = Rc::clone(peer);
        let logger = Rc::clone(&self.server_logger);
        let mut handler = Box::pin(async move {
            let handled =
                contain_future("ws.primary.message", primary.message(&peer, payload)).await;
            if let Err(report) = handled {
                report.log(logger.as_ref(), "primary WebSocket message failed");
                peer.send(operation_failure());
            }
        });
        // Runs through ready awaits without blocking the socket on unsettled work.
        let pending = {
            let mut start = tokio::task::unconstrained(handler.as_mut());
            Pin::new(&mut start)
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        };
        if pending {
            self.tasks.spawn_local(handler);
        }
    }

    /// Closes browser peers immediately; joins their tasks when awaited.
    pub fn shutdown(&self) -> impl Future<Output = ()> + '_ {
        self.options.shutting_down.set(true);
        self.delivery.close();
        self.pending_upgrades.cancel();
        self.tasks.close();
        self.tasks.wait()
    }

    pub fn publish(&self, topic: BroadcastTopic, payload: &Bytes) -> isize {
        self.delivery.publish(topic, payload)
    }
}

/// Releases a browser session's peer and client slot, then runs its close
/// cleanup, however the session ends: a panic or a dropped task releases them
/// with an abnormal close.
struct BrowserSessionGuard<'a> {
    sockets: &'a BrowserSockets,
    id: Uuid,
    peer: Option<Rc<PrimaryPeer>>,
}

impl BrowserSessionGuard<'_> {
    fn release(mut self, close: BrowserCloseDiagnostic) {
        if let Some(peer) = self.peer.take() {
            self.sockets.delivery.remove(self.id);
            self.sockets.primary.closed(&peer, close);
        }
    }
}

impl Drop for BrowserSessionGuard<'_> {
    fn drop(&mut self) {
        let Some(peer) = self.peer.take() else {
            return;
        };
        self.sockets.delivery.remove(self.id);
        let close = BrowserCloseDiagnostic::ended(None, 1006);
        // The handler contains its own cleanup; a failure here can only come
        // from its logging, which must not escape a drop.
        let _ = contain_sync("ws.primary.closed", || {
            self.sockets.primary.closed(&peer, close);
        });
    }
}

fn operation_failure() -> Bytes {
    let fault = SessionWsMessage::WsFault(WsFaultMessage::new("WebSocket operation failed".into()));
    // INFALLIBLE: a fault is a fixed JSON object with a string field.
    Bytes::from(json::to_vec(&fault).expect("serializable WebSocket fault"))
}

impl Drop for BrowserSockets {
    fn drop(&mut self) {
        drop(self.unsubscribe.get_mut().take());
    }
}

struct IdleTimer {
    input: Instant,
    deadline: Option<Instant>,
    until_ping: Duration,
    ping_grace: Duration,
    pinged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleAction {
    Wait,
    Ping,
    Terminate,
}

impl IdleTimer {
    fn new(seconds: u16, input: Instant) -> Self {
        let enabled = seconds != 0;
        let seconds = seconds.max(8);
        let margin = if seconds >= 32 {
            16
        } else if seconds >= 16 {
            8
        } else {
            4
        };
        let until_ping =
            Duration::from_secs(u64::from(seconds.saturating_sub(margin)).div_ceil(4) * 4);
        let ping_grace = Duration::from_secs(u64::from(margin));
        Self {
            input,
            deadline: enabled.then(|| input + until_ping),
            until_ping,
            ping_grace,
            pinged: false,
        }
    }

    fn observe(&mut self, input: Instant) {
        if input > self.input {
            self.input = input;
            self.deadline = self.deadline.map(|_| input + self.until_ping);
            self.pinged = false;
        }
    }

    async fn wait(&self) {
        if let Some(deadline) = self.deadline {
            sleep_until(deadline).await;
        } else {
            std::future::pending().await
        }
    }

    fn tick(&mut self, now: Instant) -> IdleAction {
        if self.deadline.is_none_or(|deadline| deadline > now) {
            return IdleAction::Wait;
        }
        if self.pinged {
            return IdleAction::Terminate;
        }
        self.pinged = true;
        self.deadline = Some(now + self.ping_grace);
        IdleAction::Ping
    }
}

#[cfg(test)]
mod tests {
    mod buffered_messages;
    mod panic_containment;

    use super::*;
    use crate::compose_routes::RouteMap;
    use crate::http_request::HttpAuthentication;
    use crate::http_route::{HttpRouteOptions, HttpRouter};
    use crate::listener::Listener;
    use crate::ws::ExecutorSockets;
    use garcon_base::json_file_store::JsonFileStore;
    use garcon_js::{Clock, SystemClock};
    use garcon_link::{
        link_handshake::LinkRole,
        noise_ws::{MAX_FRAME_BYTES, MAX_MESSAGE_BYTES},
        websocket_link::{WebSocketLink, WebSocketLinkOptions},
    };
    use garcon_stores::auth::passwords::BunPasswords;
    use garcon_stores::auth::store::{AuthAccountStore, AuthWriteFailure, AuthWriter};
    use garcon_stores::auth::token::{AuthTokens, VerifiedAuthClaims};
    use serde_json::Value;
    use std::net::SocketAddr;
    use std::task::Poll;
    use tokio::task::{JoinHandle, LocalSet};

    #[derive(Default)]
    struct Echo {
        burst_finished: Cell<bool>,
    }

    #[async_trait::async_trait(?Send)]
    impl PrimaryRequests for Echo {
        async fn message(&self, peer: &Rc<PrimaryPeer>, bytes: Bytes) {
            use super::super::transport::SendResult;

            match bytes.as_ref() {
                b"fixture-close" => peer.close(BrowserClose {
                    code: 4001,
                    reason: "AUTH_REVOKED",
                }),
                b"fixture-burst" => {
                    let payload = Bytes::from(vec![b'x'; 256 * 1024]);
                    for _ in 0..64 {
                        if peer.send(payload.clone()) == SendResult::Dropped {
                            break;
                        }
                    }
                    self.burst_finished.set(true);
                }
                b"fixture-burst-state" => {
                    let state: &[u8] = if self.burst_finished.get() {
                        b"finished"
                    } else {
                        b"waiting"
                    };
                    peer.send(Bytes::from_static(state));
                }
                _ => {
                    peer.send(bytes);
                }
            }
        }
    }

    struct Fixture {
        address: SocketAddr,
        sockets: Rc<BrowserSockets>,
        auth: Rc<LocalAuthService>,
        shutdown: CancellationToken,
        listener: JoinHandle<()>,
        _root: tempfile::TempDir,
    }

    impl Fixture {
        async fn start(auth_disabled: bool, base_path: &str, max_clients: usize) -> Self {
            Self::with_writer(
                auth_disabled,
                base_path,
                max_clients,
                std::sync::Arc::new(JsonFileStore::default()),
            )
            .await
        }

        async fn with_writer(
            auth_disabled: bool,
            base_path: &str,
            max_clients: usize,
            writer: std::sync::Arc<dyn AuthWriter>,
        ) -> Self {
            Self::with_primary(
                auth_disabled,
                base_path,
                max_clients,
                writer,
                Rc::new(Echo::default()),
            )
            .await
        }

        async fn with_primary(
            auth_disabled: bool,
            base_path: &str,
            max_clients: usize,
            writer: std::sync::Arc<dyn AuthWriter>,
            primary: Rc<dyn PrimaryRequests>,
        ) -> Self {
            Self::with_routes(
                auth_disabled,
                base_path,
                max_clients,
                writer,
                primary,
                None,
                32_768,
            )
            .await
        }

        async fn with_routes(
            auth_disabled: bool,
            base_path: &str,
            max_clients: usize,
            writer: std::sync::Arc<dyn AuthWriter>,
            primary: Rc<dyn PrimaryRequests>,
            executor: Option<Rc<ExecutorSockets>>,
            max_message_bytes: usize,
        ) -> Self {
            let root = tempfile::tempdir().unwrap();
            let clock = std::sync::Arc::new(SystemClock);
            let store = AuthAccountStore::open_with_writer(
                root.path().join("auth.json").to_string_lossy().into_owned(),
                clock.clone(),
                writer,
            )
            .await
            .unwrap();
            let auth = Rc::new(LocalAuthService::new(
                store,
                AuthTokens::new("30d".into(), clock.clone()),
                std::sync::Arc::new(BunPasswords),
                clock,
            ));
            let closing = Rc::new(Cell::new(false));
            let sockets = BrowserSockets::with_handler(
                BrowserSocketOptions {
                    max_clients,
                    limits: BrowserSocketLimits::from_config(
                        Number(max_message_bytes as f64),
                        Number(0.0),
                        Number(16_384.0),
                    )
                    .unwrap(),
                    auth_disabled,
                    shutting_down: closing.clone(),
                },
                auth.clone(),
                primary,
            )
            .unwrap();
            let mut router = HttpRouter::new(
                RouteMap::new(),
                HttpRouteOptions {
                    base_path: base_path.into(),
                    auth_disabled,
                    compression_enabled: true,
                    server_instance_id: None,
                    shutting_down: closing,
                },
                Rc::new(HttpAuthentication::new(auth.shared())),
            )
            .with_browser_sockets(sockets.clone());
            if let Some(executor) = executor {
                router = router.with_executor_sockets(executor);
            }
            let router = Rc::new(router);
            let listener = Listener::bind("127.0.0.1", 0, 1024, 0).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
            let shutdown = CancellationToken::new();
            let listener = tokio::task::spawn_local(listener.serve(
                move |request, peer| {
                    let router = router.clone();
                    async move { router.handle(request, peer).await }
                },
                shutdown.clone(),
            ));
            Self {
                address,
                sockets,
                auth,
                shutdown,
                listener,
                _root: root,
            }
        }

        async fn stop(self) {
            self.shutdown.cancel();
            self.listener.await.unwrap();
            self.sockets.shutdown().await;
        }

        async fn register(&self) -> (String, VerifiedAuthClaims) {
            let session = self
                .auth
                .register(
                    &serde_json::json!({"username":"fixture-user","password":"fixture-password"}),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            let claims = self
                .auth
                .tokens
                .verify_auth_token_claims(&self.auth.store, Some(&session.token))
                .await
                .unwrap()
                .unwrap();
            (session.token, claims)
        }

        async fn revoke(&self, claims: &VerifiedAuthClaims) -> Result<(), Box<dyn Error>> {
            self.auth
                .revoke_session(&claims.identity.owner_key, &claims.identity.session_id)
                .await
        }
    }

    #[tokio::test]
    async fn browser_transport_matches_bun_for_compression_fragments_limits_and_close_codes() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(true, "", 16).await;
                for endpoint in ["original".to_owned(), fixture.address.port().to_string()] {
                    let output = tokio::time::timeout(
                        Duration::from_secs(30),
                        tokio::process::Command::new("bun")
                            .arg(concat!(
                                env!("CARGO_MANIFEST_DIR"),
                                "/tests/oracles/browser-websocket.ts"
                            ))
                            .arg(&endpoint)
                            .kill_on_drop(true)
                            .output(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    assert!(
                        output.status.success(),
                        "{endpoint}: {}{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
                fixture.stop().await;
            })
            .await;
    }

    async fn upgrade_wire(
        address: SocketAddr,
        path: &str,
        extra: &str,
    ) -> (tokio::net::TcpStream, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n{extra}\r\n").as_bytes()).await.unwrap();
        let head = tokio::time::timeout(Duration::from_secs(3), async {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            String::from_utf8(head).unwrap()
        })
        .await
        .unwrap();
        (stream, head)
    }

    const HANDSHAKE: &str =
        "Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

    #[tokio::test]
    async fn edge_review_closes_a_handshake_with_an_unsupported_version() {
        use tokio::io::AsyncReadExt;
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(true, "", 1).await;
                let headers = HANDSHAKE.replace("Version: 13", "Version: 12");
                let (mut stream, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
                assert!(head.starts_with("HTTP/1.1 426 "), "{head}");
                assert!(
                    head.contains("\r\nconnection: close\r\n"),
                    "426 must close: {head}"
                );
                assert!(head.contains("\r\nsec-websocket-version: 13\r\n"), "{head}");
                let mut body = Vec::new();
                tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut body))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(body.is_empty());
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn edge_review_accepts_buns_noncanonical_base64_key() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(true, "", 1).await;
                let headers = HANDSHAKE.replace("jZQ==", "jZR==");
                let (stream, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
                assert!(
                    head.starts_with("HTTP/1.1 101 "),
                    "noncanonical key: {head}"
                );
                drop(stream);
                fixture.stop().await;
            })
            .await;
    }

    fn client_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let key = [1, 2, 3, 4];
        let mut frame = vec![0x80 | opcode];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend(u16::try_from(payload.len()).unwrap().to_be_bytes());
        }
        frame.extend(key);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ key[i % 4]),
        );
        frame
    }

    async fn server_frame(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> (u8, Vec<u8>) {
        use tokio::io::AsyncReadExt;
        let opcode = stream.read_u8().await.unwrap();
        let size = match stream.read_u8().await.unwrap() {
            126 => stream.read_u16().await.unwrap(),
            size if size < 126 => u16::from(size),
            size => panic!("unexpected length byte {size}"),
        };
        let mut payload = vec![0; usize::from(size)];
        stream.read_exact(&mut payload).await.unwrap();
        (opcode, payload)
    }

    #[tokio::test]
    async fn logs_received_and_abnormal_browser_close_diagnostics() {
        use garcon_base::log::{LogMethod, Sink};
        use tokio::{io::AsyncWriteExt, process::Command, sync::mpsc};

        struct RecordedLog(mpsc::UnboundedSender<(LogMethod, String)>);

        impl Sink for RecordedLog {
            fn write(&self, method: LogMethod, line: &str) {
                self.0.send((method, line.into())).unwrap();
            }
        }

        let mut oracle = Command::new("bun");
        oracle
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/oracles/browser-close.ts"
            ))
            .kill_on_drop(true);
        let bun = tokio::time::timeout(Duration::from_secs(3), oracle.output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            bun.status.success(),
            "{}",
            String::from_utf8_lossy(&bun.stderr)
        );
        let original: Value = garcon_js::json::from_slice(&bun.stdout).unwrap();
        assert_eq!(
            original,
            serde_json::json!({
                "named": [4002, "switching views"],
                "empty": [1005, ""],
                "abnormal": [1006, ""],
            }),
        );

        LocalSet::new()
            .run_until(async {
                let (write, mut records) = mpsc::unbounded_channel();
                let (_root, controller, _) =
                    crate::terminal_controller::tests::stream_fixture().await;
                let clock: Rc<dyn Clock> = Rc::new(SystemClock);
                let handler = PrimaryHandler::new(
                    "fixture".into(),
                    clock.clone(),
                    crate::ws::primary::no_chat_services(),
                    TerminalStreams::new(controller, clock),
                    Rc::new(ActivityTracker::default()),
                )
                .with_chat_log_sink(RecordedLog(write));
                let fixture = Fixture::with_primary(
                    true,
                    "",
                    1,
                    std::sync::Arc::new(JsonFileStore::default()),
                    Rc::new(handler),
                )
                .await;
                for (payload, event) in [
                    (
                        Some(&b"\x0f\xa2switching views"[..]),
                        "4002 (switching views)",
                    ),
                    (Some(&b""[..]), "1005 "),
                    (None, "1006 "),
                ] {
                    let (mut browser, head) = upgrade_wire(fixture.address, "/ws", HANDSHAKE).await;
                    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                    if let Some(payload) = payload {
                        browser.write_all(&client_frame(8, payload)).await.unwrap();
                    } else {
                        drop(browser);
                    }
                    let logged = tokio::time::timeout(Duration::from_secs(3), records.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(
                        logged,
                        (
                            LogMethod::Info,
                            format!("[ws:chat] ws: chat client disconnected {event}")
                        ),
                    );
                }
                assert!(records.try_recv().is_err());
                fixture.stop().await;
            })
            .await;
    }

    struct CompressionProbe;

    #[async_trait::async_trait(?Send)]
    impl PrimaryRequests for CompressionProbe {
        async fn message(&self, peer: &Rc<PrimaryPeer>, _: Bytes) {
            assert!(peer.subscribe(crate::ws::CHAT_TOPIC));
            let reply = serde_json::json!({"type":"direct","body":"compressible".repeat(1024)});
            peer.send(Bytes::from(serde_json::to_vec(&reply).unwrap()));
        }
    }

    async fn compression_fixture() -> (Fixture, tokio::net::TcpStream) {
        use tokio::io::AsyncWriteExt;

        let fixture = Fixture::with_primary(
            true,
            "",
            1,
            std::sync::Arc::new(JsonFileStore::default()),
            Rc::new(CompressionProbe),
        )
        .await;
        let headers = format!(
            "{HANDSHAKE}Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n"
        );
        let (mut stream, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
        assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
        assert!(
            head.to_ascii_lowercase()
                .contains("sec-websocket-extensions: permessage-deflate")
        );
        stream.write_all(&client_frame(1, b"probe")).await.unwrap();
        (fixture, stream)
    }

    async fn assert_compressed_text(stream: &mut tokio::net::TcpStream, expected: &[u8]) {
        let (opcode, mut payload) =
            tokio::time::timeout(Duration::from_secs(3), server_frame(stream))
                .await
                .expect("compressed primary frame");
        assert_eq!(opcode, 0xc1);
        // RFC 7692 omits the empty block at the end of a compressed message.
        payload.extend_from_slice(&[0, 0, 0xff, 0xff]);
        let mut decoded = Vec::with_capacity(expected.len() + 1);
        flate2::Decompress::new(false)
            .decompress_vec(&payload, &mut decoded, flate2::FlushDecompress::Sync)
            .unwrap();
        assert_eq!(decoded, expected);
    }

    #[tokio::test]
    async fn negotiates_permessage_deflate_for_direct_json_and_published_messages() {
        LocalSet::new()
            .run_until(async {
                let (fixture, mut stream) = compression_fixture().await;
                let reply = format!(
                    r#"{{"type":"direct","body":"{}"}}"#,
                    "compressible".repeat(1024)
                );
                assert_compressed_text(&mut stream, reply.as_bytes()).await;
                let payload = Bytes::from("published".repeat(1024));
                assert_ne!(fixture.sockets.publish(crate::ws::CHAT_TOPIC, &payload), 0);
                assert_compressed_text(&mut stream, &payload).await;
                drop(stream);
                fixture.stop().await;
            })
            .await;
    }

    #[test]
    fn shared_native_frame_admission_reserves_only_the_noise_frame_ceiling() {
        for maximum in [1024, MAX_FRAME_BYTES, 1024 * 1024] {
            let limits = BrowserSocketLimits::from_config(
                Number(maximum as f64),
                Number(60.0),
                Number(1024.0),
            )
            .unwrap();
            assert_eq!(limits.shared_message_bytes, maximum.max(MAX_FRAME_BYTES));
            assert_eq!(limits.max_message_bytes, maximum);
        }
    }

    const SHARED_EXECUTOR_ID: &str = "22222222-2222-4222-8222-222222222222";

    async fn shared_listener_fixture(
        auth_disabled: bool,
        base_path: &str,
        primary: Rc<dyn PrimaryRequests>,
    ) -> (Fixture, Rc<WebSocketLink>, Rc<WebSocketLink>) {
        let secret = garcon_base::executor_connection_url::create_executor_secret().unwrap();
        let link = |role| {
            let mut options = WebSocketLinkOptions::new(role, secret.clone());
            options.no_tls = true;
            options.executor_id = Some(SHARED_EXECUTOR_ID.into());
            WebSocketLink::new(options).unwrap()
        };
        let controller = link(LinkRole::Controller);
        let worker = link(LinkRole::Worker);
        let inbound = controller.clone();
        let executor = Rc::new(
            ExecutorSockets::new(move |id| (id == SHARED_EXECUTOR_ID).then(|| inbound.clone()))
                .unwrap(),
        );
        let fixture = Fixture::with_routes(
            auth_disabled,
            base_path,
            1,
            std::sync::Arc::new(JsonFileStore::default()),
            primary,
            Some(executor),
            1024,
        )
        .await;
        (fixture, controller, worker)
    }

    #[tokio::test]
    async fn shared_listener_preserves_large_noise_messages_and_separates_primary_delivery() {
        // Ends a hung run. A 16 MiB Noise round trip in an unoptimized build
        // beside every other test took longer than the 15 s first given here.
        const HANG_GUARD: Duration = Duration::from_secs(120);
        use tokio::io::AsyncWriteExt;

        LocalSet::new()
            .run_until(async {
                let (fixture, controller, worker) =
                    shared_listener_fixture(false, "/tools/garcon", Rc::new(Echo::default())).await;
                for (path, status) in [
                    ("/tools/garcon/ws", "401"),
                    ("/tools/garcon/executor/123", "404"),
                    ("/tools/garcon/unrelated", "404"),
                    ("/tools/garcon/ws/", "404"),
                    ("/tools/garcon-other/ws", "404"),
                    ("/ws", "404"),
                    ("/executor/123", "404"),
                ] {
                    let (_, head) = upgrade_wire(fixture.address, path, HANDSHAKE).await;
                    assert!(
                        head.starts_with(&format!("HTTP/1.1 {status} ")),
                        "{path}: {head}"
                    );
                }
                let (token, _) = fixture.register().await;
                let headers = format!(
                    "{HANDSHAKE}Sec-WebSocket-Protocol: garcon-auth.{token}, garcon-v1\r\n"
                );
                let (mut browser, head) =
                    upgrade_wire(fixture.address, "/tools/garcon/ws?v=1", &headers).await;
                assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                let reply = br#"{"type":"reply"}"#;
                browser.write_all(&client_frame(1, reply)).await.unwrap();
                assert_eq!(
                    tokio::time::timeout(HANG_GUARD, server_frame(&mut browser))
                        .await
                        .unwrap(),
                    (0x81, reply.to_vec())
                );
                assert!(
                    fixture
                        .sockets
                        .admission
                        .try_reserve(Uuid::new_v4())
                        .is_err()
                );

                worker
                    .dial(&format!(
                        "ws://{}/tools/garcon/executor/{SHARED_EXECUTOR_ID}",
                        fixture.address,
                    ))
                    .unwrap();
                let (left, right) = tokio::time::timeout(HANG_GUARD, async {
                    tokio::join!(worker.ready(), controller.ready())
                })
                .await
                .unwrap();
                let (worker_session, controller_session) = (left.unwrap(), right.unwrap());
                let (arrived, mut arrived_at_controller) = tokio::sync::mpsc::unbounded_channel();
                let echo_session = Rc::downgrade(&controller_session);
                let echo = controller_session.on_message(Rc::new(move |message| {
                    arrived.send(()).unwrap();
                    echo_session.upgrade().unwrap().send(message.to_owned())
                }));
                let (deliver, mut receive) = tokio::sync::mpsc::unbounded_channel();
                let result = worker_session.on_message(Rc::new(move |message| {
                    deliver.send(message.to_owned()).unwrap();
                    Ok(())
                }));
                let payload = "x".repeat(MAX_MESSAGE_BYTES);
                worker_session.send(payload.clone()).unwrap();
                let broadcast = Bytes::from_static(br#"{"type":"broadcast"}"#);
                assert_ne!(fixture.sockets.publish(CHAT_TOPIC, &broadcast), 0);
                // The broadcast is on the wire before this task yields again, so
                // neither end of the Noise message may finish first. Both are polled
                // ahead of it, so a lost race fails instead of winning a coin flip.
                let returned = tokio::time::timeout(HANG_GUARD, receive.recv());
                tokio::pin!(returned);
                let frame = tokio::select! {
                    biased;
                    _ = arrived_at_controller.recv() => {
                        panic!("the browser broadcast waited for the Noise message")
                    }
                    _ = &mut returned => panic!("the browser broadcast waited for the Noise echo"),
                    frame = tokio::time::timeout(HANG_GUARD, server_frame(&mut browser)) => {
                        frame.unwrap()
                    }
                };
                assert_eq!(frame, (0x81, broadcast.to_vec()));
                assert_eq!(returned.await.unwrap(), Some(payload));
                drop((echo, result, browser));
                worker.dispose().await;
                controller.dispose().await;
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn primary_payloads_retain_their_byte_limit_on_the_shared_listener() {
        use tokio::io::AsyncWriteExt;

        LocalSet::new()
            .run_until(async {
                let (fixture, controller, worker) =
                    shared_listener_fixture(true, "", Rc::new(Echo::default())).await;
                let payload = "x".repeat(1024);
                for (opcode, oversized) in [
                    (1, "x".repeat(1025).into_bytes()),
                    (2, vec![0; 1025]),
                    (1, "\u{00e9}".repeat(513).into_bytes()),
                ] {
                    let (mut browser, head) = upgrade_wire(fixture.address, "/ws", HANDSHAKE).await;
                    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                    browser
                        .write_all(&client_frame(1, payload.as_bytes()))
                        .await
                        .unwrap();
                    assert_eq!(
                        tokio::time::timeout(Duration::from_secs(3), server_frame(&mut browser))
                            .await
                            .unwrap(),
                        (0x81, payload.as_bytes().to_vec())
                    );
                    browser
                        .write_all(&client_frame(opcode, &oversized))
                        .await
                        .unwrap();
                    let (opcode, payload) =
                        tokio::time::timeout(Duration::from_secs(3), server_frame(&mut browser))
                            .await
                            .unwrap();
                    assert_eq!(opcode, 0x88);
                    assert_eq!(u16::from_be_bytes(payload[..2].try_into().unwrap()), 1009);
                    assert!(
                        fixture
                            .sockets
                            .admission
                            .try_reserve(Uuid::new_v4())
                            .is_ok()
                    );
                }
                worker.dispose().await;
                controller.dispose().await;
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn slow_terminal_reader_resumes_a_full_attachment_queue_without_sending_another_frame() {
        use garcon_contract::terminal::{TerminalStreamServerMessage, TerminalStreamServerPayload};
        use tokio::io::AsyncWriteExt;

        use super::super::{terminal_output_queue::TerminalOutputQueue, transport::SendResult};

        #[derive(Default)]
        struct SlowReader {
            queue: RefCell<TerminalOutputQueue>,
            filled: tokio::sync::Notify,
            drains: Cell<usize>,
        }

        #[async_trait::async_trait(?Send)]
        impl PrimaryRequests for SlowReader {
            async fn message(&self, peer: &Rc<PrimaryPeer>, _: Bytes) {
                assert_eq!(
                    peer.send(Bytes::from_static(b"queued-first")),
                    SendResult::Queued
                );
                let message = TerminalStreamServerMessage {
                    payload: TerminalStreamServerPayload::TerminalTerminated {
                        terminal_id: "fixture".into(),
                    },
                    attachment_id: Some("attachment".into()),
                };
                let mut queue = self.queue.borrow_mut();
                queue.backpressured = true;
                for index in 0..256 {
                    assert!(queue.enqueue(&message, Bytes::from(format!("queued-{index:03}"))));
                }
                assert!(!queue.enqueue(&message, Bytes::from_static(b"overflow")));
                self.filled.notify_one();
            }

            fn drained(&self, peer: &Rc<PrimaryPeer>) {
                self.drains.set(self.drains.get() + 1);
                let mut queue = self.queue.borrow_mut();
                queue.backpressured = false;
                while let Some(payload) = queue.next() {
                    match peer.send(payload) {
                        SendResult::Sent(_) => continue,
                        SendResult::Queued => {
                            queue.backpressured = true;
                            break;
                        }
                        SendResult::Dropped => panic!("slow terminal reader was dropped"),
                    }
                }
            }
        }

        LocalSet::new()
            .run_until(async {
                let handler = Rc::new(SlowReader::default());
                let fixture = Fixture::with_primary(
                    true,
                    "",
                    1,
                    std::sync::Arc::new(JsonFileStore::default()),
                    handler.clone(),
                )
                .await;
                let reservation = fixture
                    .sockets
                    .admission
                    .try_reserve(Uuid::new_v4())
                    .unwrap();
                let (server, mut client) = tokio::io::duplex(8);
                let transport = BrowserTransport::new(server, None, 1024, 1024).unwrap();
                let sockets = fixture.sockets.clone();
                let driver = tokio::task::spawn_local(async move {
                    sockets
                        .open_transport(transport, reservation, BrowserPrincipal::Local)
                        .await;
                });
                tokio::time::timeout(Duration::from_secs(3), async {
                    client.write_all(&client_frame(1, b"fill")).await.unwrap();
                    handler.filled.notified().await;
                    assert_eq!(handler.drains.get(), 0);
                    assert_eq!(
                        server_frame(&mut client).await,
                        (0x81, b"queued-first".to_vec())
                    );
                    for index in 0..256 {
                        assert_eq!(
                            server_frame(&mut client).await,
                            (0x81, format!("queued-{index:03}").into_bytes())
                        );
                    }
                    assert!(handler.drains.get() > 1);
                    assert!(handler.queue.borrow_mut().next().is_none());
                })
                .await
                .expect("terminal delivery did not resume after drain");
                drop(client);
                driver.await.unwrap();
                fixture.stop().await;
            })
            .await;
    }

    /// A socket whose writes wait until the test opens them.
    struct GatedSocket {
        socket: tokio::io::DuplexStream,
        open: Rc<Cell<bool>>,
        waiting: Rc<RefCell<Option<Waker>>>,
    }

    impl tokio::io::AsyncRead for GatedSocket {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.socket).poll_read(cx, buf)
        }
    }

    impl tokio::io::AsyncWrite for GatedSocket {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            if !self.open.get() {
                *self.waiting.borrow_mut() = Some(cx.waker().clone());
                return Poll::Pending;
            }
            Pin::new(&mut self.socket).poll_write(cx, bytes)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.socket).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.socket).poll_shutdown(cx)
        }
    }

    #[tokio::test]
    async fn opens_chat_before_terminal_and_drains_terminal_output() {
        use crate::terminal_controller::{terminal_authority, tests::stream_fixture};
        use crate::ws::terminal_stream::TerminalStreams;
        use garcon_contract::executors::LOCAL_EXECUTOR_ID;
        use garcon_contract::terminal::TerminalCreateRequest;
        use tokio::io::AsyncWriteExt;

        LocalSet::new()
            .run_until(async {
                let (_root, controller, service) = stream_fixture().await;
                let clock: Rc<dyn Clock> = Rc::new(SystemClock);
                let primary = PrimaryHandler::new(
                    "fixture".into(),
                    clock.clone(),
                    crate::ws::primary::no_chat_services(),
                    TerminalStreams::new(controller.clone(), clock),
                    Rc::new(ActivityTracker::default()),
                );
                let fixture = Fixture::with_primary(
                    true,
                    "",
                    1,
                    std::sync::Arc::new(JsonFileStore::default()),
                    Rc::new(primary),
                )
                .await;
                let local = terminal_authority("local", "local", None);
                let runtime_id = controller
                    .list(local.clone(), LOCAL_EXECUTOR_ID)
                    .await
                    .unwrap()
                    .terminal_runtime_id;
                let terminal = controller
                    .create(
                        local,
                        TerminalCreateRequest {
                            request_id: Uuid::new_v4().to_string(),
                            executor_id: None,
                            expected_terminal_runtime_id: runtime_id,
                            requested_initial_working_directory: None,
                        },
                    )
                    .await
                    .unwrap()
                    .terminal
                    .terminal_id;
                let reservation = fixture
                    .sockets
                    .admission
                    .try_reserve(Uuid::new_v4())
                    .unwrap();
                let (socket, client) = tokio::io::duplex(64 * 1024);
                let open = Rc::new(Cell::new(true));
                let waiting = Rc::new(RefCell::new(None));
                let transport = BrowserTransport::new(
                    GatedSocket {
                        socket,
                        open: open.clone(),
                        waiting: waiting.clone(),
                    },
                    None,
                    1024,
                    1024,
                )
                .unwrap();
                let sockets = fixture.sockets.clone();
                let driver = tokio::task::spawn_local(async move {
                    sockets
                        .open_transport(transport, reservation, BrowserPrincipal::Local)
                        .await;
                });
                let (mut reader, mut writer) = tokio::io::split(client);

                // Chat is open before the socket loop can dispatch a message.
                let broadcast = Bytes::from_static(br#"{"type":"broadcast"}"#);
                let subscribed = tokio::time::timeout(Duration::from_secs(3), async {
                    while fixture.sockets.publish(CHAT_TOPIC, &broadcast) == 0 {
                        tokio::task::yield_now().await;
                    }
                })
                .await;
                assert!(
                    subscribed.is_ok(),
                    "chat was not opened before the socket's first message"
                );
                assert_eq!(
                    server_frame(&mut reader).await,
                    (0x81, broadcast.to_vec())
                );

                tokio::time::timeout(Duration::from_secs(3), async {
                    // The socket's first message opens a terminal.
                    let attach = format!(
                        r#"{{"type":"terminal-attach","terminalId":"{terminal}","attachmentId":"browser","attachmentEpoch":"epoch","clientId":"browser","afterSequence":0,"intent":"restore"}}"#
                    );
                    writer
                        .write_all(&client_frame(1, attach.as_bytes()))
                        .await
                        .unwrap();
                    let (opcode, attached) = server_frame(&mut reader).await;
                    assert_eq!(opcode, 0x81);
                    let attached: Value =
                        garcon_js::json::parse(&String::from_utf8(attached).unwrap()).unwrap();
                    assert_eq!(attached["type"], "terminal-attached");

                    // Output the socket cannot take yet waits for its drain.
                    open.set(false);
                    for data in ["blocked", "queued"] {
                        let input = format!(
                            r#"{{"type":"terminal-input","terminalId":"{terminal}","attachmentId":"browser","data":"{data}"}}"#
                        );
                        writer
                            .write_all(&client_frame(1, input.as_bytes()))
                            .await
                            .unwrap();
                    }
                    let inputs = || {
                        service
                            .control_calls
                            .borrow()
                            .iter()
                            .filter(|call| call[0] == "input")
                            .count()
                    };
                    while inputs() < 2 {
                        tokio::task::yield_now().await;
                    }
                    open.set(true);
                    if let Some(waiting) = waiting.borrow_mut().take() {
                        waiting.wake();
                    }
                    for data in ["blocked", "queued"] {
                        let (opcode, payload) = server_frame(&mut reader).await;
                        assert_eq!(opcode, 0x81);
                        let payload: Value = garcon_js::json::parse(&String::from_utf8(payload)
                            .unwrap())
                            .unwrap();
                        assert_eq!(
                            (payload["type"].as_str(), payload["data"].as_str()),
                            (Some("terminal-output"), Some(data))
                        );
                    }
                })
                .await
                .expect("terminal output did not follow the socket drain");
                drop((reader, writer));
                driver.await.unwrap();
                fixture.stop().await;
            })
            .await;
    }

    #[derive(Default)]
    struct BarrierHandler {
        released: tokio::sync::Notify,
        first_entered: tokio::sync::Notify,
        starts: RefCell<Vec<Bytes>>,
    }

    #[async_trait::async_trait(?Send)]
    impl PrimaryRequests for BarrierHandler {
        async fn message(&self, peer: &Rc<PrimaryPeer>, bytes: Bytes) {
            self.starts.borrow_mut().push(bytes.clone());
            if bytes == "first" {
                self.first_entered.notify_one();
                self.released.notified().await;
            }
            peer.send(bytes);
        }
    }

    #[tokio::test]
    async fn starts_the_second_buffered_frame_while_the_first_is_pending() {
        use tokio::io::AsyncWriteExt;

        LocalSet::new()
            .run_until(async {
                let handler = Rc::new(BarrierHandler::default());
                let fixture = Fixture::with_primary(
                    true,
                    "",
                    1,
                    std::sync::Arc::new(JsonFileStore::default()),
                    handler.clone(),
                )
                .await;
                let reservation = fixture
                    .sockets
                    .admission
                    .try_reserve(Uuid::new_v4())
                    .unwrap();
                let (server, mut client) = tokio::io::duplex(128);
                let burst = [client_frame(1, b"first"), client_frame(1, b"second")].concat();
                client.write_all(&burst).await.unwrap();
                let transport = BrowserTransport::new(server, None, 1024, 1024).unwrap();
                let sockets = fixture.sockets.clone();
                let driver = tokio::task::spawn_local(async move {
                    sockets
                        .open_transport(transport, reservation, BrowserPrincipal::Local)
                        .await;
                });
                let second =
                    tokio::time::timeout(Duration::from_secs(2), server_frame(&mut client))
                        .await
                        .expect("the pending first message stalled the second buffered message");
                assert_eq!(second, (0x81, b"second".to_vec()));
                assert_eq!(
                    &*handler.starts.borrow(),
                    &[Bytes::from_static(b"first"), Bytes::from_static(b"second")],
                );
                handler.released.notify_one();
                drop(client);
                driver.await.unwrap();
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn idle_socket_waits_for_io_after_a_complete_frame() {
        use tokio::io::AsyncWriteExt;

        let (server, mut client) = tokio::io::duplex(128);
        client.write_all(&client_frame(1, b"first")).await.unwrap();
        let transport = BrowserTransport::new(server, None, 1024, 1024).unwrap();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(
            transport.poll_frame(&mut cx),
            Poll::Ready(Ok(BrowserRead::Frame(frame))) if frame.payload().as_ref() == b"first"
        ));
        assert!(transport.poll_frame(&mut cx).is_pending());

        client.write_all(&client_frame(1, b"second")).await.unwrap();
        assert!(matches!(
            transport.poll_frame(&mut cx),
            Poll::Ready(Ok(BrowserRead::Frame(frame))) if frame.payload().as_ref() == b"second"
        ));
    }

    #[tokio::test]
    async fn partial_reads_do_not_make_a_batch_boundary() {
        use tokio::io::AsyncWriteExt;

        let body = vec![b'x'; 32 * 1024];
        let wire = client_frame(1, &body);
        let (server, mut client) = tokio::io::duplex(wire.len());
        client.write_all(&wire).await.unwrap();
        let transport = BrowserTransport::new(server, None, 64 * 1024, 1024).unwrap();
        assert!(matches!(
            transport.poll_frame(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(Ok(BrowserRead::Frame(frame))) if frame.payload().as_ref() == body.as_slice()
        ));
    }

    #[tokio::test]
    async fn services_another_socket_between_ready_read_batches() {
        struct ReadyReads {
            chunks: std::vec::IntoIter<Vec<u8>>,
            poller: Option<tokio::sync::oneshot::Sender<()>>,
        }

        impl tokio::io::AsyncRead for ReadyReads {
            fn poll_read(
                mut self: Pin<&mut Self>,
                _: &mut Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                if let Some(poller) = self.poller.take() {
                    // Only the outer runtime, not a local hop, can release the other socket.
                    tokio::spawn(async move { poller.send(()).unwrap() });
                }
                if let Some(bytes) = self.chunks.next() {
                    buf.put_slice(&bytes);
                }
                Poll::Ready(Ok(()))
            }
        }

        LocalSet::new()
            .run_until(async {
                let handler = Rc::new(BarrierHandler::default());
                let fixture = Fixture::with_primary(
                    true,
                    "",
                    2,
                    std::sync::Arc::new(JsonFileStore::default()),
                    handler.clone(),
                )
                .await;
                let open = |chunks: Vec<Vec<u8>>, poller| {
                    let sockets = fixture.sockets.clone();
                    let reservation = sockets.admission.try_reserve(Uuid::new_v4()).unwrap();
                    let reads = ReadyReads {
                        chunks: chunks.into_iter(),
                        poller,
                    };
                    let socket = tokio::io::join(reads, tokio::io::sink());
                    let transport = BrowserTransport::new(socket, None, 1024, 1024).unwrap();
                    async move {
                        sockets
                            .open_transport(transport, reservation, BrowserPrincipal::Local)
                            .await;
                    }
                };
                let (poller, ready) = tokio::sync::oneshot::channel();
                let other = open(vec![client_frame(1, b"other")], None);
                let other = tokio::task::spawn_local(async move {
                    ready.await.unwrap();
                    other.await;
                });
                let chunk = [client_frame(1, b"burst"), client_frame(1, b"burst")].concat();
                let burst = tokio::task::spawn_local(open(vec![chunk; 32], Some(poller)));
                tokio::time::timeout(Duration::from_secs(3), async {
                    burst.await.unwrap();
                    other.await.unwrap();
                })
                .await
                .expect("ready read batches did not drain");
                {
                    let starts = handler.starts.borrow();
                    assert_eq!(starts.len(), 65);
                    let other = starts
                        .iter()
                        .position(|payload| payload == "other")
                        .unwrap();
                    assert!((2..8).contains(&other), "other socket started at {other}");
                }
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn edge_review_keeps_a_socket_live_while_its_first_request_is_pending() {
        use tokio::io::AsyncWriteExt;
        LocalSet::new()
            .run_until(async {
                let handler = Rc::new(BarrierHandler::default());
                let fixture = Fixture::with_primary(
                    true,
                    "",
                    1,
                    std::sync::Arc::new(JsonFileStore::default()),
                    handler.clone(),
                )
                .await;
                let (mut stream, head) = upgrade_wire(fixture.address, "/ws", HANDSHAKE).await;
                assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                stream.write_all(&client_frame(1, b"first")).await.unwrap();
                tokio::time::timeout(Duration::from_secs(2), handler.first_entered.notified())
                    .await
                    .unwrap();
                stream.write_all(&client_frame(9, b"ping")).await.unwrap();
                stream.write_all(&client_frame(1, b"second")).await.unwrap();
                let while_first_pending = tokio::time::timeout(Duration::from_secs(2), async {
                    let pong = server_frame(&mut stream).await;
                    assert_eq!(pong, (0x8a, b"ping".to_vec()));
                    let reply = server_frame(&mut stream).await;
                    assert_eq!(reply, (0x81, b"second".to_vec()));
                    assert_eq!(
                        &*handler.starts.borrow(),
                        &[Bytes::from_static(b"first"), Bytes::from_static(b"second")]
                    );
                })
                .await;
                handler.released.notify_one();
                while_first_pending.expect("the pending request stalled its socket");
                let first = tokio::time::timeout(Duration::from_secs(2), server_frame(&mut stream))
                    .await
                    .unwrap();
                assert_eq!(first, (0x81, b"first".to_vec()));
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn mounts_browser_upgrades_and_releases_admission_when_upgrade_fails() {
        LocalSet::new().run_until(async {
            let fixture = Fixture::start(true, "/tools", 1).await;
            for (path, headers, status) in [
                ("/ws", HANDSHAKE, "404"),
                ("/tools/ws/", HANDSHAKE, "404"),
                ("/tools/ws", "Sec-WebSocket-Version: 13\r\n", "400"),
                ("/tools/ws", "Sec-WebSocket-Version: 12\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n", "426"),
            ] {
                let (_, head) = upgrade_wire(fixture.address, path, headers).await;
                assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
            }
            let (first, head) = upgrade_wire(fixture.address, "/tools/ws", HANDSHAKE).await;
            assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
            let (_, head) = upgrade_wire(fixture.address, "/tools/ws", HANDSHAKE).await;
            assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
            drop(first);
            fixture.stop().await;
        }).await;
    }

    fn browser_upgrade_request(token: Option<&str>) -> crate::listener::HttpRequest {
        let mut request = http::Request::builder()
            .uri("/ws")
            .header("Upgrade", "websocket")
            .header("Connection", "Upgrade")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
        if let Some(token) = token {
            request = request.header("Sec-WebSocket-Protocol", format!("garcon-auth.{token}"));
        }
        request
            .body(crate::listener::RequestBody::buffered(
                Bytes::new(),
                CancellationToken::new(),
            ))
            .unwrap()
    }

    #[tokio::test]
    async fn preserves_local_authority_and_admission_until_the_socket_opens() {
        use tokio::io::AsyncWriteExt;

        struct LocalEcho;

        #[async_trait::async_trait(?Send)]
        impl PrimaryRequests for LocalEcho {
            async fn message(&self, peer: &Rc<PrimaryPeer>, bytes: Bytes) {
                assert!(matches!(&peer.principal, BrowserPrincipal::Local));
                peer.send(bytes);
            }
        }

        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::with_primary(
                    true,
                    "",
                    1,
                    std::sync::Arc::new(JsonFileStore::default()),
                    Rc::new(LocalEcho),
                )
                .await;
                let (mut browser, head) = upgrade_wire(fixture.address, "/ws", HANDSHAKE).await;
                assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                assert!(
                    fixture
                        .sockets
                        .admission
                        .try_reserve(Uuid::new_v4())
                        .is_err()
                );
                browser.write_all(&client_frame(1, b"local")).await.unwrap();
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(3), server_frame(&mut browser))
                        .await
                        .unwrap(),
                    (0x81, b"local".to_vec()),
                );
                drop(browser);
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn a_failed_hyper_upgrade_releases_the_pending_admission() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(true, "", 1).await;
                let reservation = fixture
                    .sockets
                    .admission
                    .try_reserve(Uuid::new_v4())
                    .unwrap();
                assert!(
                    fixture
                        .sockets
                        .admission
                        .try_reserve(Uuid::new_v4())
                        .is_err()
                );
                let missing_upgrade = hyper::upgrade::on(browser_upgrade_request(None));
                fixture
                    .sockets
                    .accept(missing_upgrade, None, reservation, BrowserPrincipal::Local)
                    .await;
                assert!(
                    fixture
                        .sockets
                        .admission
                        .try_reserve(Uuid::new_v4())
                        .is_ok()
                );
                fixture.stop().await;
            })
            .await;
    }

    fn assert_shutdown_upgrade(response: crate::http_route_types::RouteResponse) {
        assert_eq!(response.status(), 503);
        let bytes = response.into_body().expect("shutdown error");
        let error: Value = garcon_js::json::from_slice(&bytes).unwrap();
        assert_eq!(error["errorCode"], "SERVER_SHUTTING_DOWN");
        assert_eq!(error["retryable"], true);
    }

    #[tokio::test]
    async fn rejects_upgrades_during_shutdown_before_admission_with_and_without_auth() {
        LocalSet::new()
            .run_until(async {
                for auth_disabled in [false, true] {
                    let fixture = Fixture::start(auth_disabled, "", 1).await;
                    fixture.sockets.options.shutting_down.set(true);
                    assert_shutdown_upgrade(
                        fixture
                            .sockets
                            .upgrade(browser_upgrade_request(None))
                            .await
                            .unwrap(),
                    );
                    assert!(
                        fixture
                            .sockets
                            .admission
                            .try_reserve(Uuid::new_v4())
                            .is_ok()
                    );
                    fixture.stop().await;
                }
            })
            .await;
    }

    #[tokio::test]
    async fn rechecks_shutdown_after_async_authentication_before_admitting_the_browser() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(false, "", 1).await;
                let (token, _) = fixture.register().await;
                let mut pending = Box::pin(
                    fixture
                        .sockets
                        .upgrade(browser_upgrade_request(Some(&token))),
                );
                assert!(futures::poll!(pending.as_mut()).is_pending());
                assert!(
                    fixture
                        .sockets
                        .admission
                        .try_reserve(Uuid::new_v4())
                        .is_ok()
                );
                fixture.sockets.options.shutting_down.set(true);
                assert_shutdown_upgrade(pending.await.unwrap());
                assert!(
                    fixture
                        .sockets
                        .admission
                        .try_reserve(Uuid::new_v4())
                        .is_ok()
                );
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn revokes_an_open_browser_and_refuses_its_token_on_the_next_upgrade() {
        use tokio::io::AsyncReadExt;

        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(false, "", 1).await;
                let (_, head) = upgrade_wire(
                    fixture.address,
                    "/ws",
                    &format!("{HANDSHAKE}Authorization: Bearer fixture-local-capability\r\n"),
                )
                .await;
                assert!(head.starts_with("HTTP/1.1 401 "), "{head}");
                let (token, claims) = fixture.register().await;
                let headers = format!(
                    "{HANDSHAKE}Sec-WebSocket-Protocol: garcon-auth.{token}, garcon-v1\r\n"
                );
                let (mut stream, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
                assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                assert!(
                    head.contains("sec-websocket-protocol: garcon-v1\r\n"),
                    "{head}"
                );
                fixture.revoke(&claims).await.unwrap();
                let mut frame = [0; 16];
                tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut frame))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(&frame, b"\x88\x0e\x0f\xa1AUTH_REVOKED");
                let (_, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
                assert!(head.starts_with("HTTP/1.1 401 "), "{head}");
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn issues_shutdown_close_and_refuses_later_upgrades() {
        use tokio::io::AsyncReadExt;

        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(true, "", 1).await;
                let (mut stream, head) = upgrade_wire(fixture.address, "/ws", HANDSHAKE).await;
                assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                fixture.sockets.shutdown().await;
                let mut frame = [0; 24];
                tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut frame))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(&frame, b"\x88\x16\x03\xe9Server shutting down");
                let (_, head) = upgrade_wire(fixture.address, "/ws", HANDSHAKE).await;
                assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn rechecks_the_session_between_admission_and_open() {
        use tokio::io::AsyncReadExt;

        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::start(false, "", 1).await;
                let (_, claims) = fixture.register().await;
                let reservation = fixture
                    .sockets
                    .admission
                    .try_reserve(Uuid::new_v4())
                    .unwrap();
                fixture.revoke(&claims).await.unwrap();
                let (server, mut client) = tokio::io::duplex(1024);
                let transport = BrowserTransport::new(server, None, 1024, 1024).unwrap();
                tokio::time::timeout(
                    Duration::from_secs(3),
                    fixture.sockets.open_transport(
                        transport,
                        reservation,
                        BrowserPrincipal::Authenticated(claims),
                    ),
                )
                .await
                .unwrap();
                let mut frame = [0; 16];
                client.read_exact(&mut frame).await.unwrap();
                assert_eq!(&frame, b"\x88\x0e\x0f\xa1AUTH_REVOKED");
                assert!(
                    fixture
                        .sockets
                        .admission
                        .try_reserve(Uuid::new_v4())
                        .is_ok()
                );
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn a_browser_verified_before_rotation_cannot_open_afterward_but_its_replacement_can() {
        use garcon_stores::auth::service::CredentialOperation;
        use std::future::ready;
        use tokio::io::AsyncWriteExt;

        LocalSet::new().run_until(async {
            let fixture = Fixture::start(false, "", 1).await;
            let (_, old) = fixture.register().await;
            let reservation = fixture.sockets.admission.try_reserve(Uuid::new_v4()).unwrap();
            let next = fixture.auth.change_credentials(
                CredentialOperation::Username, &old,
                ready(Ok(serde_json::json!({"currentPassword":"fixture-password","username":"fixture-next"}))),
                &CancellationToken::new(),
            ).await.unwrap();

            let (server, mut client) = tokio::io::duplex(1024);
            let transport = BrowserTransport::new(server, None, 1024, 1024).unwrap();
            tokio::time::timeout(Duration::from_secs(3), fixture.sockets.open_transport(
                transport, reservation, BrowserPrincipal::Authenticated(old),
            )).await.unwrap();
            assert_eq!(server_frame(&mut client).await, (0x88, b"\x0f\xa1AUTH_REVOKED".to_vec()));

            let headers = format!("{HANDSHAKE}Authorization: Bearer {}\r\n", next.token);
            let (mut replacement, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
            assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
            replacement.write_all(&client_frame(1, b"replacement")).await.unwrap();
            assert_eq!(tokio::time::timeout(Duration::from_secs(3), server_frame(&mut replacement)).await.unwrap(), (0x81, b"replacement".to_vec()));
            drop(replacement);
            fixture.stop().await;
        }).await;
    }

    #[derive(Default)]
    struct UncertainSessionWriter {
        armed: std::sync::atomic::AtomicBool,
        inner: JsonFileStore,
    }

    #[async_trait::async_trait(?Send)]
    impl AuthWriter for UncertainSessionWriter {
        async fn write(&self, path: &str, value: &Value) -> Result<(), AuthWriteFailure> {
            AuthWriter::write(&self.inner, path, value).await?;
            if self.armed.load(std::sync::atomic::Ordering::Relaxed)
                && path.ends_with("auth-sessions.json")
            {
                return Err(AuthWriteFailure { renamed: true });
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn storage_failure_retires_authenticated_sockets_with_unavailable_reason() {
        use tokio::io::AsyncReadExt;

        LocalSet::new()
            .run_until(async {
                let writer = std::sync::Arc::new(UncertainSessionWriter::default());
                let fixture = Fixture::with_writer(false, "", 1, writer.clone()).await;
                let (token, claims) = fixture.register().await;
                let headers = format!("{HANDSHAKE}Authorization: Bearer {token}\r\n");
                let (mut stream, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
                assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                writer
                    .armed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                assert!(fixture.revoke(&claims).await.is_err());
                let expected = b"\x88\x1a\x0f\xa2AUTH_STORAGE_UNAVAILABLE";
                let mut frame = [0; 28];
                tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut frame))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(&frame, expected);
                let (_, head) = upgrade_wire(fixture.address, "/ws", &headers).await;
                assert!(head.starts_with("HTTP/1.1 503 "), "{head}");
                fixture.stop().await;
            })
            .await;
    }

    #[tokio::test]
    async fn storage_fencing_has_a_distinct_close_reason_at_browser_admission() {
        use tokio::io::AsyncWriteExt;

        LocalSet::new()
            .run_until(async {
                for at_open in [true, false] {
                    let writer = std::sync::Arc::new(UncertainSessionWriter::default());
                    let fixture = Fixture::with_writer(false, "", 1, writer.clone()).await;
                    let (token, claims) = fixture.register().await;
                    let expected = (0x88, b"\x0f\xa2AUTH_STORAGE_UNAVAILABLE".to_vec());
                    if at_open {
                        let reservation = fixture
                            .sockets
                            .admission
                            .try_reserve(Uuid::new_v4())
                            .unwrap();
                        writer
                            .armed
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                        assert!(fixture.revoke(&claims).await.is_err());
                        let (server, mut client) = tokio::io::duplex(1024);
                        let transport = BrowserTransport::new(server, None, 1024, 1024).unwrap();
                        tokio::time::timeout(
                            Duration::from_secs(3),
                            fixture.sockets.open_transport(
                                transport,
                                reservation,
                                BrowserPrincipal::Authenticated(claims),
                            ),
                        )
                        .await
                        .unwrap();
                        assert_eq!(server_frame(&mut client).await, expected);
                    } else {
                        // Isolates message admission from the proactive retirement callback.
                        drop(fixture.sockets.unsubscribe.borrow_mut().take());
                        let headers = format!("{HANDSHAKE}Authorization: Bearer {token}\r\n");
                        let (mut stream, head) =
                            upgrade_wire(fixture.address, "/ws", &headers).await;
                        assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
                        writer
                            .armed
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                        assert!(fixture.revoke(&claims).await.is_err());
                        stream
                            .write_all(&client_frame(1, b"must not echo"))
                            .await
                            .unwrap();
                        assert_eq!(
                            tokio::time::timeout(Duration::from_secs(3), server_frame(&mut stream))
                                .await
                                .unwrap(),
                            expected
                        );
                    }
                    assert!(
                        fixture
                            .sockets
                            .admission
                            .try_reserve(Uuid::new_v4())
                            .is_ok()
                    );
                    fixture.stop().await;
                }
            })
            .await;
    }

    #[test]
    fn narrows_buns_shared_listener_limits_in_option_order() {
        let limits = |max, idle, backpressure| {
            BrowserSocketLimits::from_config(Number(max), Number(idle), Number(backpressure))
        };
        assert_eq!(limits(1.0, 960.0, 1.0).unwrap().idle_seconds, 960);
        assert_eq!(limits(1.0, 65_536.0, 1.0).unwrap().idle_seconds, 0);
        assert_eq!(
            limits(1.0, 961.0, f64::INFINITY).err(),
            Some("websocket expects idleTimeout to be 960 or less")
        );
        assert_eq!(
            limits(f64::INFINITY, 961.0, 1.0).err(),
            Some("websocket expects maxPayloadLength to be an integer")
        );
        assert_eq!(
            limits(1.0, (1_u64 << 51) as f64, 1.0).err(),
            Some("websocket expects idleTimeout to be an integer")
        );
        assert_eq!(
            limits(1.0, 0.0, f64::INFINITY).err(),
            Some("websocket expects backpressureLimit to be an integer")
        );
        let limits = limits(4_294_967_304.0, 1.0, 4_294_967_296.0).unwrap();
        assert_eq!(limits.shared_message_bytes, 8);
        assert_eq!(limits.shared_backpressure_bytes, 0);
    }

    #[test]
    fn inbound_traffic_resets_buns_ping_grace_without_requiring_a_matching_pong() {
        let started = Instant::now();
        let mut idle = IdleTimer::new(14, started);
        let at = |seconds| started + Duration::from_secs(seconds);
        assert_eq!(idle.tick(at(11)), IdleAction::Wait);
        assert_eq!(idle.tick(at(12)), IdleAction::Ping);
        idle.observe(at(13));
        assert_eq!(idle.tick(at(16)), IdleAction::Wait);
        assert_eq!(idle.tick(at(25)), IdleAction::Ping);
        assert_eq!(idle.tick(at(29)), IdleAction::Terminate);
        let mut minimum = IdleTimer::new(1, started);
        assert_eq!(minimum.tick(at(3)), IdleAction::Wait);
        assert_eq!(minimum.tick(at(4)), IdleAction::Ping);
        assert_eq!(minimum.tick(at(8)), IdleAction::Terminate);
        assert_eq!(IdleTimer::new(0, started).tick(at(3600)), IdleAction::Wait);
    }
}
