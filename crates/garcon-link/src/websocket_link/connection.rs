use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_js::json::{Opaque, stringify};
use hmac::Mac;
use serde_json::{Value, json};
use tokio::{
    task::spawn_local,
    time::{Instant, MissedTickBehavior, interval_at, sleep_until},
};

use crate::{
    failure_reason::{Failure, failure_reason},
    link_handshake::{LinkDialTarget, parse_link_hello},
    message_session::{MessageContinuityError, SessionError},
    noise_ws::{NoiseConnection, NoiseErrorCode, NoiseMessage, NoiseOptions},
    rpc_lane::RpcLane,
    session_socket::SESSION_SOCKET_BUFFER_BYTES,
};

use super::{
    Connection, ConnectionState, EXECUTOR_NOISE_CONTEXT, LinkClosureCause, WebSocketLink,
    handshake::decode_signature, link_error,
};

const STABLE_SESSION_MS: u64 = 10_000;

impl WebSocketLink {
    pub(super) fn noise_options(self: &Rc<Self>, target: Option<LinkDialTarget>) -> NoiseOptions {
        let connection: Rc<RefCell<Weak<Connection>>> = Rc::default();
        let weak = Rc::downgrade(self);
        let target_lane = target.as_ref().map(|target| target.lane);
        NoiseOptions {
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
                r#"{"type":"pong"}"# => Ok(()),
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

    pub(super) fn start_heartbeat(self: &Rc<Self>, connection: &Rc<Connection>) {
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

    pub(super) fn close(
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

    pub(super) fn retire(
        &self,
        connection: &Connection,
        failure: Option<&(dyn std::error::Error + 'static)>,
    ) {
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
}

pub(super) fn send_text(connection: &Connection, text: String) -> Result<(), SessionError> {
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
