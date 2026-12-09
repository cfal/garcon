//! The WebSocket link between a controller and a worker: dialing, listening,
//! the handshake, redial delays, and closure causes.

use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use std::cell::RefCell;
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::{Future, pending};
use std::rc::{Rc, Weak};
use std::sync::LazyLock;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::Shared;
use garcon_base::log::create_logger;
use garcon_base::panic_containment::{LoopPolicy, LoopStep, spawn_supervised_loop, test_fault};
use garcon_js::json::{Opaque, parse, stringify};
use hmac::Mac;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep_until, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::failure_reason::{Failure, failure_reason};
use crate::link_handshake::{LinkDialTarget, LinkRole, parse_link_hello};
use crate::message_queue_budget::{MessageQueueBudget, MessageQueueSnapshot};
use crate::message_session::{MessageContinuityError, MessageSessionAttachment, SessionError};
use crate::noise_ws::{
    NoiseConnection, NoiseErrorCode, NoiseLimits, NoiseMessage, NoiseOptions, NoiseReadyState,
    NoiseServer,
};
use crate::rpc_lane::{RpcLane, is_session_id};
use crate::rpc_protocol::EXECUTOR_PROTOCOL_REVISION;
use crate::session_socket::{SESSION_SOCKET_BUFFER_BYTES, SessionSocketFrames};
use crate::session_transport::{SessionTransport, SessionTransportOptions};
use crate::socket_admission::{ExecutorSocketAdmission, SocketAdmissionLease};
use garcon_contract::executors::is_executor_secret;

mod dial;
mod handshake;
mod listener;

use handshake::{Hello, decode_signature};
pub use listener::{ExecutorListenerTls, is_web_socket_upgrade};
use listener::{Listener, accept_client, listener_connection};

pub const EXECUTOR_NOISE_CONTEXT: &str = "garcon-executor/v1";
pub const REDIAL_DELAYS_MS: &[u64] = &[0, 5000, 5000, 10000, 10000, 10000, 10000, 10000, 30000];
const LISTENER_ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
const LISTENER_MAX_PANICS: u32 = 5;
const LISTENER_MAX_PANIC_BACKOFF: Duration = Duration::from_secs(2);
const LISTENER_HTTP_IDLE: Duration = Duration::from_secs(10);
const STABLE_SESSION_MS: u64 = 10_000;
const MAX_SOCKETS: usize = 4;

static LINK_VERSION: LazyLock<String> = LazyLock::new(|| {
    // INFALLIBLE: the release manifest is part of the build.
    let manifest =
        parse(include_str!("../../../package.json")).expect("the release manifest is JSON");
    // INFALLIBLE: the workspace package always declares its version.
    let version = manifest["version"]
        .as_str()
        .expect("the release manifest has a version");
    format!("{version}+protocol.{EXECUTOR_PROTOCOL_REVISION}")
});

pub struct WebSocketLinkOptions {
    pub role: LinkRole,
    pub executor_id: Option<String>,
    pub secret: String,
    pub runtime_id: Option<String>,
    pub no_tls: bool,
    pub allow_unverified_tls: bool,
    pub max_queued_bytes: Option<usize>,
    pub max_queued_frames: Option<usize>,
    pub redial_delays_ms: Option<Vec<u64>>,
    pub stable_session_ms: Option<u64>,
    pub noise_limits: Option<NoiseLimits>,
    pub socket_admission: Option<Rc<ExecutorSocketAdmission>>,
    pub new_id: Option<Rc<dyn Fn() -> String>>,
}

impl WebSocketLinkOptions {
    pub fn new(role: LinkRole, secret: String) -> Self {
        Self {
            role,
            secret,
            executor_id: None,
            runtime_id: None,
            no_tls: false,
            allow_unverified_tls: false,
            max_queued_bytes: None,
            max_queued_frames: None,
            redial_delays_ms: None,
            stable_session_ms: None,
            noise_limits: None,
            socket_admission: None,
            new_id: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkClosureCause {
    LivenessTimeout,
    SocketClosed,
    SocketError,
    ProtocolError,
    RecordLimit,
    SessionRetired,
    LocalClose,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkClosure {
    pub lane: RpcLane,
    pub session_id: String,
    pub primary_session_id: String,
    pub cause: LinkClosureCause,
    pub queues: Option<MessageQueueSnapshot>,
    pub primary_redials: usize,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkFailure {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<RpcLane>,
    pub message: String,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub fn should_log_link_failure(failure: &LinkFailure) -> bool {
    failure.count.is_power_of_two()
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct LinkError(pub &'static str);

struct Connection {
    socket: Rc<NoiseConnection>,
    state: RefCell<ConnectionState>,
}

struct ConnectionState {
    hello: Option<Hello>,
    peer: Option<Hello>,
    timeout: Option<JoinHandle<()>>,
    session: Option<Rc<SessionTransport>>,
    hooks: Option<Rc<MessageSessionAttachment>>,
    heartbeat: Option<JoinHandle<()>>,
    #[cfg(feature = "test-support")]
    test_pong: Option<oneshot::Sender<()>>,
    last_received_at: Instant,
    closed: bool,
    authenticated: bool,
    frames: Option<Rc<SessionSocketFrames>>,
    close_cause: Option<LinkClosureCause>,
    close_reason: Option<String>,
    session_started_at: Option<Instant>,
}

struct Socket {
    socket: Rc<NoiseConnection>,
    lease: Option<SocketAdmissionLease>,
}

struct BulkGrant {
    primary: Rc<SessionTransport>,
    id: String,
}

#[derive(Default)]
struct State {
    sockets: Vec<Socket>,
    connections: Vec<Rc<Connection>>,
    current: Option<Rc<SessionTransport>>,
    bulk: Option<Rc<SessionTransport>>,
    bulk_grant: Option<BulkGrant>,
    bulk_dial: Option<Rc<NoiseConnection>>,
    dial_url: Option<String>,
    disposed: bool,
    quiescing: bool,
    dial_timer: Option<JoinHandle<()>>,
    starting_listener: bool,
    listener: Option<Listener>,
    #[cfg(any(test, feature = "test-support"))]
    listener_stopped: Option<bool>,
    dialing: bool,
    redials: usize,
    failures: HashMap<(Option<RpcLane>, &'static str), LinkFailure>,
    closure_counts: HashMap<(RpcLane, LinkClosureCause), usize>,
}

type SessionListener = dyn Fn(Rc<SessionTransport>) -> Result<(), SessionError>;
type FailureListener = dyn Fn(&LinkFailure);
type ClosureListener = dyn Fn(&LinkClosure);
type QuiesceListener = dyn Fn();
type Ready = Result<Rc<SessionTransport>, SessionError>;

pub struct WebSocketLink {
    pub runtime_id: String,
    options: WebSocketLinkOptions,
    new_id: Rc<dyn Fn() -> String>,
    ready: Shared<oneshot::Receiver<Ready>>,
    ready_sender: RefCell<Option<oneshot::Sender<Ready>>>,
    sessions: ListenerSet<SessionListener>,
    bulk_sessions: ListenerSet<SessionListener>,
    quiesce_listeners: ListenerSet<QuiesceListener>,
    errors: ListenerSet<FailureListener>,
    closures: ListenerSet<ClosureListener>,
    queue_budget: Rc<MessageQueueBudget>,
    listener_failed: CancellationToken,
    state: RefCell<State>,
}

impl WebSocketLink {
    pub fn new(options: WebSocketLinkOptions) -> Result<Rc<Self>, LinkError> {
        if !is_executor_secret(&Value::String(options.secret.clone())) {
            return Err(LinkError(
                "Executor shared secret must be a canonical base64url 32-byte key",
            ));
        }
        if options.role == LinkRole::Controller
            && options.executor_id.as_ref().is_none_or(String::is_empty)
        {
            return Err(LinkError("Controller executor ID is required"));
        }
        if options.redial_delays_ms.as_ref().is_some_and(|delays| {
            delays.is_empty() || delays.iter().any(|delay| *delay > (1 << 53) - 1)
        }) {
            return Err(LinkError(
                "Executor redial delays must be non-negative integers",
            ));
        }
        let new_id = options
            .new_id
            .clone()
            .unwrap_or_else(|| Rc::new(|| uuid::Uuid::new_v4().to_string()));
        let runtime_id = options.runtime_id.clone().unwrap_or_else(|| new_id());
        let (sender, receiver) = oneshot::channel();
        Ok(Rc::new(Self {
            runtime_id,
            options,
            new_id,
            ready: receiver.shared(),
            ready_sender: RefCell::new(Some(sender)),
            sessions: ListenerSet::default(),
            bulk_sessions: ListenerSet::default(),
            quiesce_listeners: ListenerSet::default(),
            errors: ListenerSet::default(),
            closures: ListenerSet::default(),
            queue_budget: Rc::default(),
            listener_failed: CancellationToken::new(),
            state: RefCell::default(),
        }))
    }

    pub fn ready(&self) -> impl Future<Output = Ready> + use<> {
        let ready = self.ready.clone();
        async move {
            match ready.await {
                Ok(result) => result,
                Err(_) => pending().await,
            }
        }
    }

    pub fn role(&self) -> LinkRole {
        self.options.role
    }

    pub fn current(&self) -> Option<Rc<SessionTransport>> {
        self.state.borrow().current.clone()
    }

    pub fn bulk(&self) -> Option<Rc<SessionTransport>> {
        self.state.borrow().bulk.clone()
    }

    pub fn is_dialer(&self) -> bool {
        self.state.borrow().dialing
    }

    pub fn quiescing(&self) -> bool {
        let state = self.state.borrow();
        state.quiescing || state.disposed
    }

    pub fn executor_id(&self) -> Option<String> {
        match self.role() {
            LinkRole::Controller => self.options.executor_id.clone(),
            LinkRole::Worker => self.current().map(|session| session.executor_id.clone()),
        }
    }

    pub fn accepts_socket(&self) -> bool {
        let state = self.state.borrow();
        !state.disposed
            && !state.quiescing
            && (state.sockets.len() < MAX_SOCKETS || displaceable_socket(&state).is_some())
    }

    pub fn on_error(&self, listener: Rc<FailureListener>) -> Subscription {
        self.errors.subscribe_unique(listener)
    }

    pub fn on_closure(&self, listener: Rc<ClosureListener>) -> Subscription {
        self.closures.subscribe_unique(listener)
    }

    #[cfg(feature = "test-support")]
    pub fn test_ping(&self) -> Result<oneshot::Receiver<()>, SessionError> {
        let current = self
            .current()
            .ok_or_else(|| link_error("No active primary"))?;
        let connection = self
            .state
            .borrow()
            .connections
            .iter()
            .find(|connection| {
                connection
                    .state
                    .borrow()
                    .session
                    .as_ref()
                    .is_some_and(|session| Rc::ptr_eq(session, &current))
            })
            .cloned()
            .ok_or_else(|| link_error("No primary connection"))?;
        let (send, receive) = oneshot::channel();
        connection.state.borrow_mut().test_pong = Some(send);
        heartbeat(&connection, "ping")?;
        Ok(receive)
    }

    pub fn on_session(&self, listener: Rc<SessionListener>) -> Result<Subscription, SessionError> {
        let unsubscribe = self.sessions.subscribe_unique(Rc::clone(&listener));
        if let Some(session) = self.current() {
            listener(session)?;
        }
        Ok(unsubscribe)
    }

    pub fn on_bulk_session(
        &self,
        listener: Rc<SessionListener>,
    ) -> Result<Subscription, SessionError> {
        let unsubscribe = self.bulk_sessions.subscribe_unique(Rc::clone(&listener));
        if let Some(session) = self.bulk() {
            listener(session)?;
        }
        Ok(unsubscribe)
    }

    pub fn on_quiesce(&self, listener: Rc<QuiesceListener>) -> Subscription {
        self.quiesce_listeners.subscribe_unique(listener)
    }

    fn track_socket(&self, socket: Rc<NoiseConnection>, lease: Option<SocketAdmissionLease>) {
        self.state
            .borrow_mut()
            .sockets
            .push(Socket { socket, lease });
    }

    fn forget_socket(&self, socket: &Rc<NoiseConnection>) {
        let mut state = self.state.borrow_mut();
        if let Some(index) = state
            .sockets
            .iter()
            .position(|tracked| Rc::ptr_eq(&tracked.socket, socket))
            && let Some(lease) = state.sockets.remove(index).lease
        {
            lease.release();
        }
        if state
            .bulk_dial
            .as_ref()
            .is_some_and(|dial| Rc::ptr_eq(dial, socket))
        {
            state.bulk_dial = None;
        }
    }

    pub fn prepare_bulk(
        &self,
        primary: &Rc<SessionTransport>,
        id: String,
    ) -> Result<(), LinkError> {
        if self.quiescing()
            || !self.is_primary(primary)
            || !primary.connected()
            || !is_session_id(&Value::String(id.clone()))
        {
            return Err(LinkError("Bulk parent is unavailable"));
        }
        self.fence_bulk();
        self.state.borrow_mut().bulk_grant = Some(BulkGrant {
            primary: Rc::clone(primary),
            id,
        });
        Ok(())
    }

    fn is_primary(&self, primary: &Rc<SessionTransport>) -> bool {
        self.state
            .borrow()
            .current
            .as_ref()
            .is_some_and(|current| Rc::ptr_eq(current, primary))
    }

    pub fn fence_bulk(&self) {
        let (socket, bulk, connections) = {
            let mut state = self.state.borrow_mut();
            state.bulk_grant = None;
            (
                state.bulk_dial.take(),
                state.bulk.take(),
                state.connections.clone(),
            )
        };
        if let Some(bulk) = bulk {
            bulk.close(None);
        }
        if let Some(socket) = socket {
            socket.close();
        }
        for connection in connections {
            if connection.lane() == Some(RpcLane::Bulk) {
                self.close(&connection, LinkClosureCause::LocalClose, None);
            }
        }
    }

    pub fn disconnect(&self) {
        let (connections, sockets) = {
            let state = self.state.borrow();
            (
                state.connections.clone(),
                state
                    .sockets
                    .iter()
                    .map(|tracked| Rc::clone(&tracked.socket))
                    .collect::<Vec<_>>(),
            )
        };
        for connection in connections {
            connection
                .state
                .borrow_mut()
                .close_cause
                .get_or_insert(LinkClosureCause::LocalClose);
        }
        for socket in sockets {
            socket.close();
        }
    }

    pub fn quiesce(&self) {
        {
            let mut state = self.state.borrow_mut();
            state.quiescing = true;
            if let Some(timer) = state.dial_timer.take() {
                timer.abort();
            }
        }
        let _: Result<_, Infallible> =
            self.quiesce_listeners.iter_live().try_for_each(|listener| {
                listener();
                Ok(())
            });
        let (sockets, connections) = {
            let state = self.state.borrow();
            (
                state
                    .sockets
                    .iter()
                    .map(|tracked| Rc::clone(&tracked.socket))
                    .collect::<Vec<_>>(),
                state.connections.clone(),
            )
        };
        for socket in sockets {
            if socket.ready_state() != NoiseReadyState::Open {
                socket.close();
            }
        }
        for connection in connections {
            let unauthenticated = connection.state.borrow().hooks.is_none();
            if unauthenticated {
                self.close(&connection, LinkClosureCause::LocalClose, None);
            }
        }
    }

    fn dispose_connections(&self) -> bool {
        {
            let mut state = self.state.borrow_mut();
            if state.disposed {
                return false;
            }
            state.disposed = true;
            if let Some(timer) = state.dial_timer.take() {
                timer.abort();
            }
        }
        self.settle_ready(Err(link_error("Executor connector disposed")));
        if let Some(session) = self.current() {
            session.close(None);
        }
        self.fence_bulk();
        self.disconnect();
        self.sessions.clear();
        self.bulk_sessions.clear();
        self.quiesce_listeners.clear();
        self.errors.clear();
        self.closures.clear();
        true
    }

    fn settle_ready(&self, result: Ready) {
        if let Some(sender) = self.ready_sender.borrow_mut().take() {
            let _ = sender.send(result);
        }
    }

    fn noise_options(self: &Rc<Self>, target: Option<LinkDialTarget>) -> NoiseOptions {
        let connection: Rc<RefCell<Weak<Connection>>> = Rc::default();
        let weak = Rc::downgrade(self);
        let target_lane = target.as_ref().map(|target| target.lane);
        NoiseOptions {
            // INFALLIBLE: construction validates the key's canonical base64url encoding.
            psk: URL_SAFE_NO_PAD
                .decode(&self.options.secret)
                .expect("the validated shared key decodes"),
            context: EXECUTOR_NOISE_CONTEXT.to_owned(),
            limits: self.options.noise_limits,
            on_open: Some(Rc::new({
                let slot = Rc::clone(&connection);
                let weak = Weak::clone(&weak);
                move |socket, ()| {
                    if let Some(link) = weak.upgrade().filter(|link| !link.quiescing()) {
                        let connection = link.open(Rc::clone(socket), target.as_ref());
                        *slot.borrow_mut() = Rc::downgrade(&connection);
                    } else {
                        socket.close();
                    }
                    Ok(())
                }
            })),
            on_message: Rc::new({
                let slot = Rc::clone(&connection);
                let weak = Weak::clone(&weak);
                move |socket, message| {
                    let connection = slot.borrow().upgrade();
                    if let Some((link, connection)) = weak.upgrade().zip(connection) {
                        link.receive(&connection, message);
                    } else {
                        socket.close();
                    }
                    Ok(())
                }
            }),
            on_error: Some(Rc::new({
                let slot = Rc::clone(&connection);
                let weak = Weak::clone(&weak);
                move |_, error| {
                    let connection = slot.borrow().upgrade();
                    if let Some(connection) = &connection {
                        let mut state = connection.state.borrow_mut();
                        state
                            .close_cause
                            .get_or_insert(noise_closure_cause(error.code));
                        state.close_reason.get_or_insert_with(|| {
                            format!("Encrypted connection failed ({})", error.code)
                        });
                    }
                    if error.code != NoiseErrorCode::Closed
                        && let Some(link) = weak.upgrade()
                    {
                        let lane = connection
                            .as_ref()
                            .and_then(|connection| connection.hello_lane())
                            .or(target_lane);
                        link.report_failure(
                            error.code.as_str(),
                            format!("Executor encrypted connection failed ({})", error.code),
                            None,
                            lane,
                        );
                    }
                    Ok(())
                }
            })),
            on_close: Some(Rc::new(move |socket, _| {
                if let Some(link) = weak.upgrade() {
                    link.forget_socket(socket);
                    let connection = connection.borrow().upgrade();
                    if let Some(connection) = connection {
                        link.closed(&connection);
                    }
                }
                Ok(())
            })),
        }
    }

    fn open(
        self: &Rc<Self>,
        socket: Rc<NoiseConnection>,
        target: Option<&LinkDialTarget>,
    ) -> Rc<Connection> {
        let hello = target.map(|target| self.hello(target, None));
        let wire = hello.as_ref().map(|hello| stringify(hello.raw.as_value()));
        let connection = Rc::new(Connection {
            socket,
            state: RefCell::new(ConnectionState {
                hello,
                peer: None,
                timeout: None,
                session: None,
                hooks: None,
                heartbeat: None,
                #[cfg(feature = "test-support")]
                test_pong: None,
                last_received_at: Instant::now(),
                closed: false,
                authenticated: false,
                frames: None,
                close_cause: None,
                close_reason: None,
                session_started_at: None,
            }),
        });
        let weak_link = Rc::downgrade(self);
        let weak_connection = Rc::downgrade(&connection);
        let deadline = Instant::now() + Duration::from_secs(5);
        connection.state.borrow_mut().timeout = Some(spawn_local(async move {
            sleep_until(deadline).await;
            if let Some((link, connection)) = weak_link.upgrade().zip(weak_connection.upgrade()) {
                link.report_failure(
                    "authentication-timeout",
                    "Executor authentication timed out".to_owned(),
                    None,
                    connection.hello_lane(),
                );
                link.close(&connection, LinkClosureCause::ProtocolError, None);
            }
        }));
        self.state
            .borrow_mut()
            .connections
            .push(Rc::clone(&connection));
        if let Some(wire) = wire
            && let Err(error) = connection.socket.send(NoiseMessage::Text(wire))
        {
            self.close(&connection, LinkClosureCause::SocketError, Some(&error));
        }
        connection
    }

    fn receive(self: &Rc<Self>, connection: &Rc<Connection>, message: NoiseMessage) {
        {
            let mut state = connection.state.borrow_mut();
            if state.closed || self.state.borrow().disposed {
                return;
            }
            state.last_received_at = Instant::now();
        }
        if let Err(error) = self.receive_inner(connection, message) {
            let reason = failure_reason(Failure::Error(error.as_ref()));
            let (authenticated, session) = {
                let mut state = connection.state.borrow_mut();
                state
                    .close_cause
                    .get_or_insert(LinkClosureCause::ProtocolError);
                state.close_reason.get_or_insert_with(|| reason.clone());
                (state.authenticated, state.session.clone())
            };
            let (kind, message) = if authenticated {
                ("connection-lost", "Executor connection lost")
            } else {
                ("authentication-failed", "Executor authentication failed")
            };
            self.report_failure(
                kind,
                message.to_owned(),
                Some(reason),
                connection.hello_lane(),
            );
            if error.is::<MessageContinuityError>()
                && let Some(session) = session
            {
                session.close(Some(error));
            }
            self.close(connection, LinkClosureCause::ProtocolError, None);
        }
    }

    fn receive_inner(
        self: &Rc<Self>,
        connection: &Rc<Connection>,
        message: NoiseMessage,
    ) -> Result<(), SessionError> {
        let text = matches!(&message, NoiseMessage::Text(_));
        let encoded = match message {
            NoiseMessage::Text(text) => text,
            NoiseMessage::Binary(fragment) => {
                let frames = connection
                    .state
                    .borrow()
                    .frames
                    .clone()
                    .ok_or_else(|| link_error("Unauthenticated session fragment"))?;
                let complete = frames
                    .receive(&fragment)
                    .map_err(|error| Rc::new(error) as SessionError)?;
                let Some(encoded) = complete else {
                    return Ok(());
                };
                encoded
            }
        };
        let hooks = connection.state.borrow().hooks.clone();
        if let Some(hooks) = hooks {
            return match encoded.as_str() {
                r#"{"type":"ping"}"# => heartbeat(connection, "pong"),
                r#"{"type":"pong"}"# => {
                    #[cfg(feature = "test-support")]
                    if let Some(witness) = connection.state.borrow_mut().test_pong.take() {
                        let _ = witness.send(());
                    }
                    Ok(())
                }
                _ if text => Err(Rc::new(MessageContinuityError(
                    "Session packets require binary framing",
                ))),
                _ => {
                    hooks.receive(encoded);
                    Ok(())
                }
            };
        }
        if encoded.len() > 8192 {
            return Err(link_error("Handshake exceeds budget"));
        }
        let frame = Opaque::parse(&encoded)
            .map_err(|_| link_error("Malformed executor handshake frame"))?;
        let awaiting_hello = connection.state.borrow().peer.is_none();
        if awaiting_hello && let Some(peer) = parse_link_hello(&frame) {
            return self.accept_hello(connection, peer, frame);
        }
        let signature = frame
            .as_object()
            .filter(|frame| frame.get("type").and_then(Value::as_str) == Some("proof"))
            .and_then(|frame| frame.get("signature"))
            .and_then(Value::as_str)
            .and_then(decode_signature);
        let peer_role = connection
            .state
            .borrow()
            .peer
            .as_ref()
            .map(|peer| peer.parsed.role);
        let valid = if let Some((signature, role)) = signature.zip(peer_role) {
            self.proof_mac(connection, role)?
                .verify_slice(&signature)
                .is_ok()
        } else {
            false
        };
        if !valid {
            return Err(link_error("Executor proof is missing or invalid"));
        }
        connection.state.borrow_mut().authenticated = true;
        self.accept(connection)
    }

    fn create_session(
        self: &Rc<Self>,
        connection: &Rc<Connection>,
        lane: RpcLane,
        executor_id: String,
        id: String,
        primary_session_id: Option<String>,
        runtime: String,
    ) -> Result<Rc<SessionTransport>, SessionError> {
        let weak_link = Rc::downgrade(self);
        let weak_connection = Rc::downgrade(connection);
        let session = SessionTransport::new(
            id,
            runtime,
            Rc::new(move |error| {
                if let Some((link, connection)) = weak_link.upgrade().zip(weak_connection.upgrade())
                {
                    let session = connection.state.borrow().session.clone();
                    if let Some(session) = session {
                        let mut state = link.state.borrow_mut();
                        clear_if_current(&mut state.current, &session);
                        clear_if_current(&mut state.bulk, &session);
                    }
                    link.retire(&connection, Some(error.as_ref()));
                }
            }),
            SessionTransportOptions {
                max_queued_bytes: self.options.max_queued_bytes,
                max_queued_frames: self.options.max_queued_frames,
                budget: Some(Rc::clone(&self.queue_budget)),
                executor_id,
                lane,
                primary_session_id,
            },
        )
        .map_err(|error| Rc::new(error) as SessionError)?;
        match lane {
            RpcLane::Primary => {
                session.set_producer_turn_socket(Rc::downgrade(&connection.socket));
                self.state.borrow_mut().current = Some(Rc::clone(&session));
                let (link, this) = (Rc::downgrade(self), Rc::downgrade(&session));
                let availability = session.on_availability(Rc::new(move |connected| {
                    if !connected && let Some((link, this)) = link.upgrade().zip(this.upgrade()) {
                        let detached =
                            clear_if_current(&mut link.state.borrow_mut().current, &this);
                        if detached {
                            link.fence_bulk();
                        }
                    }
                }));
                session.retain_subscription(availability);
            }
            RpcLane::Bulk => self.state.borrow_mut().bulk = Some(Rc::clone(&session)),
        }
        connection.state.borrow_mut().session = Some(Rc::clone(&session));
        Ok(session)
    }

    fn start_heartbeat(self: &Rc<Self>, connection: &Rc<Connection>) {
        let (link, weak) = (Rc::downgrade(self), Rc::downgrade(connection));
        let every = Duration::from_secs(5);
        let mut interval = interval_at(Instant::now() + every, every);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        connection.state.borrow_mut().heartbeat = Some(spawn_local(async move {
            loop {
                let scheduled = interval.tick().await;
                let Some((link, connection)) = link.upgrade().zip(weak.upgrade()) else {
                    break;
                };
                // Wake latency must not pull expiry forward by an entire heartbeat interval.
                // If an interval was missed, check the actual silence on resume.
                let now = Instant::now();
                let check_at = if now - scheduled >= every {
                    now
                } else {
                    scheduled
                };
                let last_received = connection.state.borrow().last_received_at;
                if check_at
                    .saturating_duration_since(last_received)
                    .as_millis()
                    > 15_000
                {
                    link.close(&connection, LinkClosureCause::LivenessTimeout, None);
                    break;
                }
                if let Err(error) = heartbeat(&connection, "ping") {
                    link.close(
                        &connection,
                        LinkClosureCause::SocketError,
                        Some(error.as_ref()),
                    );
                    break;
                }
            }
        }));
    }

    fn report_failure(
        &self,
        kind: &'static str,
        message: String,
        reason: Option<String>,
        lane: Option<RpcLane>,
    ) {
        let failure = {
            let mut state = self.state.borrow_mut();
            if state.disposed {
                return;
            }
            let key = (lane, kind);
            let count = state
                .failures
                .get(&key)
                .filter(|previous| previous.message == message && previous.reason == reason)
                .map_or(1, |previous| previous.count + 1);
            let failure = LinkFailure {
                lane,
                message,
                count,
                reason,
            };
            state.failures.insert(key, failure.clone());
            failure
        };
        let _: Result<_, Infallible> = self.errors.iter_live().try_for_each(|listener| {
            listener(&failure);
            Ok(())
        });
    }

    fn close(
        &self,
        connection: &Connection,
        cause: LinkClosureCause,
        failure: Option<&(dyn std::error::Error + 'static)>,
    ) {
        {
            let mut state = connection.state.borrow_mut();
            state.close_cause.get_or_insert(cause);
            if let Some(failure) = failure {
                state
                    .close_reason
                    .get_or_insert_with(|| failure_reason(Failure::Error(failure)));
            }
        }
        self.closed(connection);
        connection.socket.close();
    }

    fn retire(&self, connection: &Connection, failure: Option<&(dyn std::error::Error + 'static)>) {
        let disposed = self.state.borrow().disposed;
        if disposed {
            self.close(connection, LinkClosureCause::LocalClose, None);
        } else {
            self.close(connection, LinkClosureCause::SessionRetired, failure);
        }
    }

    fn closed(&self, connection: &Connection) {
        let (hooks, session, cause, reason, stable) = {
            let mut state = connection.state.borrow_mut();
            if state.closed {
                return;
            }
            state.closed = true;
            for task in [state.timeout.take(), state.heartbeat.take()]
                .into_iter()
                .flatten()
            {
                task.abort();
            }
            if let Some(frames) = &state.frames {
                frames.dispose();
            }
            let stable = state
                .hello
                .as_ref()
                .is_some_and(|hello| hello.parsed.lane == RpcLane::Primary)
                && state.session_started_at.is_some_and(|started| {
                    started.elapsed()
                        >= Duration::from_millis(
                            self.options.stable_session_ms.unwrap_or(STABLE_SESSION_MS),
                        )
                });
            (
                state.hooks.clone(),
                state.session.clone(),
                state.close_cause.unwrap_or(LinkClosureCause::SocketClosed),
                state.close_reason.clone(),
                stable,
            )
        };
        {
            let mut state = self.state.borrow_mut();
            state
                .connections
                .retain(|current| !std::ptr::eq(current.as_ref(), connection));
            if stable {
                state.redials = 0;
            }
        }
        if let Some(hooks) = hooks {
            if let Some(session) = session {
                self.report_closure(&session, cause, reason);
            }
            hooks.disconnected();
        }
    }

    fn report_closure(
        &self,
        session: &SessionTransport,
        cause: LinkClosureCause,
        reason: Option<String>,
    ) {
        let closure = {
            let mut state = self.state.borrow_mut();
            let count = state
                .closure_counts
                .entry((session.lane, cause))
                .or_default();
            *count += 1;
            LinkClosure {
                lane: session.lane,
                session_id: session.id.clone(),
                primary_session_id: session.primary_session_id.clone(),
                cause,
                queues: session.channel.queue_snapshot(),
                count: *count,
                primary_redials: state.redials,
                reason,
            }
        };
        let _: Result<_, Infallible> = self.closures.iter_live().try_for_each(|listener| {
            listener(&closure);
            Ok(())
        });
    }
}

impl Connection {
    fn hello_lane(&self) -> Option<RpcLane> {
        self.state
            .borrow()
            .hello
            .as_ref()
            .map(|hello| hello.parsed.lane)
    }

    fn lane(&self) -> Option<RpcLane> {
        let state = self.state.borrow();
        state
            .hello
            .as_ref()
            .or(state.peer.as_ref())
            .map(|hello| hello.parsed.lane)
    }
}

fn clear_if_current(
    slot: &mut Option<Rc<SessionTransport>>,
    session: &Rc<SessionTransport>,
) -> bool {
    if slot
        .as_ref()
        .is_some_and(|current| Rc::ptr_eq(current, session))
    {
        *slot = None;
        true
    } else {
        false
    }
}

fn send_text(connection: &Connection, text: String) -> Result<(), SessionError> {
    connection
        .socket
        .send(NoiseMessage::Text(text))
        .map_err(|error| Rc::new(error) as SessionError)
}

fn heartbeat(connection: &Connection, kind: &str) -> Result<(), SessionError> {
    if connection.socket.buffered_amount() < SESSION_SOCKET_BUFFER_BYTES {
        send_text(connection, json!({"type": kind}).to_string())?;
    }
    Ok(())
}

fn noise_closure_cause(code: NoiseErrorCode) -> LinkClosureCause {
    match code {
        NoiseErrorCode::TransportClosed => LinkClosureCause::SocketClosed,
        NoiseErrorCode::RecordLimit => LinkClosureCause::RecordLimit,
        NoiseErrorCode::TransportError | NoiseErrorCode::Backpressure => {
            LinkClosureCause::SocketError
        }
        NoiseErrorCode::HandshakeTimeout | NoiseErrorCode::MessageTimeout => {
            LinkClosureCause::LivenessTimeout
        }
        _ => LinkClosureCause::ProtocolError,
    }
}

fn accept_connections(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    link: Weak<WebSocketLink>,
    noise: Rc<NoiseServer>,
    stop: CancellationToken,
    exhausted: CancellationToken,
) -> JoinHandle<()> {
    let listener = Rc::new(listener);
    spawn_supervised_loop(
        "executor-link.accept",
        Rc::new(create_logger("executor-link")),
        stop.clone(),
        LoopPolicy::RestartWithBackoff {
            base_backoff: LISTENER_ACCEPT_BACKOFF,
            max_backoff: LISTENER_MAX_PANIC_BACKOFF,
            max_consecutive: LISTENER_MAX_PANICS,
            on_exhausted: Some(exhausted),
        },
        move || {
            let (listener, tls, link, noise, stop) = (
                Rc::clone(&listener),
                tls.clone(),
                link.clone(),
                Rc::clone(&noise),
                stop.clone(),
            );
            async move {
                test_fault::maybe_panic("executor-link.accept");
                let Some((stream, _)) = accept_client(&stop, || listener.accept()).await else {
                    return LoopStep::Done;
                };
                let _ = stream.set_nodelay(true);
                spawn_local(async move {
                    let serve = async move {
                        if let Some(tls) = tls {
                            if let Ok(Ok(stream)) =
                                timeout(LISTENER_HTTP_IDLE, tls.accept(stream)).await
                            {
                                listener_connection(stream, link, noise).await;
                            }
                        } else {
                            listener_connection(stream, link, noise).await;
                        }
                    };
                    tokio::select! {
                        _ = stop.cancelled() => {}
                        () = serve => {}
                    }
                });
                LoopStep::Continue
            }
        },
    )
}

fn link_error(message: &'static str) -> SessionError {
    Rc::new(LinkError(message))
}

fn displaceable_socket(state: &State) -> Option<Rc<NoiseConnection>> {
    let mut confirming = None;
    for tracked in &state.sockets {
        match tracked.socket.ready_state() {
            NoiseReadyState::Connecting | NoiseReadyState::Handshaking => {
                return Some(Rc::clone(&tracked.socket));
            }
            NoiseReadyState::Confirming => {
                confirming.get_or_insert_with(|| Rc::clone(&tracked.socket));
            }
            _ => {}
        }
    }
    confirming
}

#[cfg(test)]
mod tests;
