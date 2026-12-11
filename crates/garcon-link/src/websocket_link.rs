use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use std::cell::RefCell;
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::{Future, pending};
use std::rc::Rc;
use std::sync::LazyLock;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::Shared;
use serde::Serialize;
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::link_handshake::LinkRole;
use crate::message_queue_budget::{MessageQueueBudget, MessageQueueSnapshot};
use crate::message_session::{MessageSessionAttachment, SessionError};
use crate::noise_ws::{NoiseConnection, NoiseLimits, NoiseReadyState};
use crate::rpc_lane::{RpcLane, is_session_id};
use crate::rpc_protocol::EXECUTOR_PROTOCOL_REVISION;
use crate::session_socket::SessionSocketFrames;
use crate::session_transport::SessionTransport;
use crate::socket_admission::{ExecutorSocketAdmission, SocketAdmissionLease};
use garcon_contract::executors::is_executor_secret;

mod connection;
mod dial;
mod handshake;
mod listener;

use handshake::Hello;
use listener::Listener;
pub use listener::{ExecutorListenerTls, is_web_socket_upgrade};
pub const EXECUTOR_NOISE_CONTEXT: &str = "garcon-executor/v1";
pub(crate) const REDIAL_DELAYS_MS: &[u64] =
    &[0, 5000, 5000, 10000, 10000, 10000, 10000, 10000, 30000];
const MAX_SOCKETS: usize = 4;

static LINK_VERSION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{}+protocol.{EXECUTOR_PROTOCOL_REVISION}",
        env!("CARGO_PKG_VERSION")
    )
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
    #[cfg(any(test, feature = "test-support"))]
    pub session_faults: Option<Rc<dyn crate::message_session::SessionFaults>>,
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
            #[cfg(any(test, feature = "test-support"))]
            session_faults: None,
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
