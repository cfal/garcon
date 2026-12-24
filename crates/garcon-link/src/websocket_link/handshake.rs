use std::fmt::Write;
use std::rc::{Rc, Weak};

use garcon_js::json::{Opaque, stringify};
use garcon_js::utf16;
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::time::Instant;

use crate::link_handshake::{LinkDialTarget, LinkHello, LinkRole};
use crate::message_session::SessionError;
use crate::rpc_lane::{RpcLane, is_session_id};
use crate::session_socket::SessionSocketFrames;
use crate::session_transport::{SessionTransport, SessionTransportOptions};

use super::{
    Connection, ConnectionState, LINK_VERSION, LinkClosureCause, WebSocketLink,
    connection::send_text, link_error,
};

pub(super) struct Hello {
    pub(super) parsed: LinkHello,
    pub(super) raw: Opaque,
}

fn hellos(state: &ConnectionState) -> Result<(&LinkHello, &LinkHello), SessionError> {
    state
        .hello
        .as_ref()
        .zip(state.peer.as_ref())
        .map(|(local, peer)| (&local.parsed, &peer.parsed))
        .ok_or_else(|| link_error("Executor handshake mismatch"))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing to a String is infallible");
    }
    hex
}

pub(super) fn decode_signature(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let mut output = [0; 32];
    let (pairs, _) = text.as_bytes().as_chunks::<2>();
    for (slot, [first, second]) in output.iter_mut().zip(pairs) {
        *slot = digit(*first)? * 16 + digit(*second)?;
    }
    Some(output)
}

impl WebSocketLink {
    pub(super) fn hello(&self, target: &LinkDialTarget, peer: Option<&LinkHello>) -> Hello {
        let session_id = if target.lane == RpcLane::Primary && self.role() == LinkRole::Controller {
            Some((self.new_id)())
        } else {
            target.session_id.clone()
        };
        let executor_id = self
            .options
            .executor_id
            .clone()
            .or_else(|| self.current().map(|current| current.executor_id.clone()))
            .or_else(|| peer.and_then(|peer| peer.executor_id.clone()));
        let mut nonce = [0; 32];
        OsRng.fill_bytes(&mut nonce);
        let parsed = LinkHello {
            version: LINK_VERSION.clone(),
            role: self.role(),
            executor_id,
            runtime_id: self.runtime_id.clone(),
            nonce: hex(&nonce),
            lane: target.lane,
            session_id,
            primary_session_id: target.primary_session_id.clone(),
        };
        let raw = serde_json::to_string(&parsed).expect("the local hello serializes");
        let raw = Opaque::parse(&raw).expect("the local hello parses");
        Hello { parsed, raw }
    }

    pub(super) fn accept_hello(
        self: &Rc<Self>,
        connection: &Rc<Connection>,
        peer: LinkHello,
        raw: Opaque,
    ) -> Result<(), SessionError> {
        if peer.version != *LINK_VERSION {
            let version = stringify(&Value::String(
                utf16::truncate(&peer.version, 80).to_owned(),
            ));
            self.report_failure(
                "version-mismatch",
                format!(
                    "Executor version mismatch: local {}, peer {version}. Use matching builds.",
                    *LINK_VERSION
                ),
                None,
                Some(peer.lane),
            );
            self.close(connection, LinkClosureCause::ProtocolError, None);
            return Ok(());
        }
        if peer.role == self.role() {
            return Err(link_error("Executor handshake mismatch"));
        }
        let awaiting_local = connection.state.borrow().hello.is_none();
        let local = awaiting_local.then(|| {
            self.hello(
                &LinkDialTarget {
                    lane: peer.lane,
                    session_id: peer.session_id.clone(),
                    primary_session_id: peer.primary_session_id.clone(),
                },
                Some(&peer),
            )
        });
        let wire = local.as_ref().map(|hello| stringify(hello.raw.as_value()));
        {
            let mut state = connection.state.borrow_mut();
            state.peer = Some(Hello { parsed: peer, raw });
            if let Some(local) = local {
                state.hello = Some(local);
            }
        }
        if let Some(wire) = wire {
            send_text(connection, wire)?;
        }
        self.validate_identity(connection)?;
        let proof = self
            .proof_mac(connection, self.role())?
            .finalize()
            .into_bytes();
        send_text(
            connection,
            json!({"type": "proof", "signature": hex(&proof)}).to_string(),
        )
    }

    fn validate_identity(&self, connection: &Connection) -> Result<(), SessionError> {
        let state = connection.state.borrow();
        let (hello, peer) = hellos(&state)?;
        let (controller, worker) = if hello.role == LinkRole::Controller {
            (hello, peer)
        } else {
            (peer, hello)
        };
        if hello.lane != peer.lane
            || !controller
                .session_id
                .as_ref()
                .is_some_and(|id| is_session_id(&Value::String(id.clone())))
            || worker.session_id.is_some() && worker.session_id != controller.session_id
            || worker.executor_id.is_some() && worker.executor_id != controller.executor_id
            || hello.primary_session_id != peer.primary_session_id
        {
            return Err(link_error("Executor lane identity mismatch"));
        }
        if hello.lane == RpcLane::Primary {
            return Ok(());
        }
        let link = self.state.borrow();
        let authorized = link.bulk_grant.as_ref().is_some_and(|grant| {
            link.current
                .as_ref()
                .is_some_and(|parent| Rc::ptr_eq(parent, &grant.primary))
                && grant.primary.connected()
                && controller.session_id.as_deref() == Some(grant.id.as_str())
                && hello.primary_session_id.as_deref() == Some(grant.primary.id.as_str())
                && controller.executor_id.as_deref() == Some(grant.primary.executor_id.as_str())
                && peer.runtime_id == grant.primary.peer_runtime_id
        });
        if authorized {
            Ok(())
        } else {
            Err(link_error(
                "Bulk connection is not authorized by the current primary",
            ))
        }
    }

    pub(super) fn proof_mac(
        &self,
        connection: &Connection,
        purpose: LinkRole,
    ) -> Result<Hmac<Sha256>, SessionError> {
        let state = connection.state.borrow();
        let invalid = || link_error("Executor proof is missing or invalid");
        let hello = state.hello.as_ref().ok_or_else(invalid)?;
        let peer = state.peer.as_ref().ok_or_else(invalid)?;
        let ordered = if self.role() == LinkRole::Controller {
            [hello.raw.as_value(), peer.raw.as_value()]
        } else {
            [peer.raw.as_value(), hello.raw.as_value()]
        };
        let value = json!(["garcon-executor", purpose.as_str(), ordered]);
        let mut mac =
            Hmac::new_from_slice(self.options.secret.as_bytes()).expect("HMAC accepts the key");
        mac.update(stringify(&value).as_bytes());
        Ok(mac)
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
                #[cfg(any(test, feature = "test-support"))]
                faults: self.options.session_faults.clone(),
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

    pub(super) fn accept(self: &Rc<Self>, connection: &Rc<Connection>) -> Result<(), SessionError> {
        if let Some(timeout) = connection.state.borrow_mut().timeout.take() {
            timeout.abort();
        }
        self.validate_identity(connection)?;
        let (lane, executor, id, parent, runtime) = {
            let state = connection.state.borrow();
            let (hello, peer) = hellos(&state)?;
            let controller = if self.role() == LinkRole::Controller {
                hello
            } else {
                peer
            };
            (
                hello.lane,
                controller
                    .executor_id
                    .clone()
                    .ok_or_else(|| link_error("Executor lane identity mismatch"))?,
                controller
                    .session_id
                    .clone()
                    .ok_or_else(|| link_error("Executor lane identity mismatch"))?,
                hello.primary_session_id.clone(),
                peer.runtime_id.clone(),
            )
        };
        {
            let state = self.state.borrow();
            match lane {
                RpcLane::Primary if state.current.is_some() => {
                    return Err(link_error("Executor session already attached"));
                }
                RpcLane::Bulk if state.bulk.is_some() => {
                    return Err(link_error("Executor session already attached"));
                }
                _ => {}
            }
            let lease = state
                .sockets
                .iter()
                .find(|tracked| Rc::ptr_eq(&tracked.socket, &connection.socket))
                .and_then(|tracked| tracked.lease.as_ref());
            if lease.is_some_and(|lease| !lease.promote(lane)) {
                return Err(link_error("Executor socket role capacity exhausted"));
            }
        }
        let session = self.create_session(connection, lane, executor, id, parent, runtime)?;
        let listeners = match lane {
            RpcLane::Primary => &self.sessions,
            RpcLane::Bulk => &self.bulk_sessions,
        };
        let attach = || {
            listeners
                .iter_live()
                .try_for_each(|listener| listener(Rc::clone(&session)))?;
            let weak_link = Rc::downgrade(self);
            let weak_connection = Rc::downgrade(connection);
            let weak_session = Rc::downgrade(&session);
            let frames = Rc::new(SessionSocketFrames::new(
                Rc::clone(&connection.socket),
                Rc::new({
                    let link = Weak::clone(&weak_link);
                    let connection = Weak::clone(&weak_connection);
                    move || {
                        if let Some((link, connection)) = link.upgrade().zip(connection.upgrade()) {
                            let error = weak_session
                                .upgrade()
                                .and_then(|session| session.channel.failure());
                            link.retire(&connection, error.as_deref());
                        }
                    }
                }),
                Some(Rc::new(move |error| {
                    if let Some((link, connection)) =
                        weak_link.upgrade().zip(weak_connection.upgrade())
                    {
                        link.close(
                            &connection,
                            LinkClosureCause::SocketError,
                            Some(error.as_ref()),
                        );
                    }
                })),
            ));
            connection.state.borrow_mut().frames = Some(Rc::clone(&frames));
            session.attach(frames).map(Rc::new)
        };
        let hooks = match attach() {
            Ok(hooks) => hooks,
            Err(error) => {
                session.close(Some(Rc::clone(&error)));
                return Err(error);
            }
        };
        {
            let mut state = connection.state.borrow_mut();
            state.hooks = Some(Rc::clone(&hooks));
            if state.closed {
                drop(state);
                hooks.disconnected();
                return Ok(());
            }
            state.session_started_at = Some(Instant::now());
        }
        self.state
            .borrow_mut()
            .failures
            .retain(|(failed_lane, _), _| {
                *failed_lane != Some(lane) && !(lane == RpcLane::Primary && failed_lane.is_none())
            });
        if lane == RpcLane::Primary {
            self.settle_ready(Ok(session));
        }
        self.start_heartbeat(connection);
        Ok(())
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
