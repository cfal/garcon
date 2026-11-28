//! Per-socket terminal authority, framing, and bounded delivery.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

use bytes::Bytes;
use garcon_base::terminal_framing::{
    expand_terminal_message_for_delivery, serialize_terminal_message,
};
use garcon_contract::{
    terminal::{
        TerminalErrorCode as Code, TerminalStreamClientMessage, TerminalStreamClientPayload,
        TerminalStreamServerMessage, TerminalStreamServerPayload, terminal_id_for_message,
    },
    terminal_error::TerminalError,
};
use garcon_interface::terminals::{
    TerminalAttachKind, TerminalAttachRequest, TerminalAuthority, TerminalPeer,
};
use garcon_js::Clock;
use indexmap::{IndexMap, IndexSet};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    terminal_controller::{TerminalController, terminal_authority},
    websocket_auth::{BrowserClose, BrowserPrincipal},
};

use super::{
    primary_delivery::PrimaryPeer, terminal_output_queue::TerminalOutputQueue,
    transport::SendResult,
};

const BACKPRESSURE: BrowserClose = BrowserClose {
    code: 1013,
    reason: "TERMINAL_STREAM_BACKPRESSURE",
};
const SEND_FAILED: BrowserClose = BrowserClose {
    code: 1011,
    reason: "TERMINAL_STREAM_SEND_FAILED",
};

pub(super) struct TerminalStreams {
    controller: Rc<TerminalController>,
    clock: Rc<dyn Clock>,
    peers: RefCell<IndexMap<*const PrimaryPeer, Rc<StreamPeer>>>,
}

struct StreamPeer {
    id: String,
    authority: TerminalAuthority,
    socket: Weak<PrimaryPeer>,
    controller: Rc<TerminalController>,
    owned: RefCell<IndexSet<String>>,
    queue: RefCell<TerminalOutputQueue>,
    retired: Cell<bool>,
    closed: CancellationToken,
}

impl TerminalStreams {
    pub fn new(controller: Rc<TerminalController>, clock: Rc<dyn Clock>) -> Self {
        Self {
            controller,
            clock,
            peers: RefCell::default(),
        }
    }

    pub async fn message(
        &self,
        socket: &Rc<PrimaryPeer>,
        message: Option<TerminalStreamClientMessage>,
    ) {
        if !socket.is_open() {
            return;
        }
        let peer = self.peer(socket);
        if peer.retired.get() {
            return;
        }
        if peer
            .authority
            .expires_at_ms
            .is_some_and(|at| i128::from(at) <= i128::from(self.clock.now_ms()))
        {
            peer.expire();
            return;
        }
        let Some(message) = message else {
            peer.send_error(
                None,
                None,
                TerminalError::new(
                    Code::TERMINAL_VALIDATION,
                    "Invalid terminal stream message.",
                ),
            );
            return;
        };
        let authority = peer.authority.clone();
        let attachment = message.attachment_id;
        use TerminalStreamClientPayload::*;
        let (id, result) = match message.payload {
            TerminalAttach {
                terminal_id,
                client_id,
                after_sequence,
                intent,
                attachment_epoch,
            } => {
                let request = TerminalAttachRequest {
                    r#type: TerminalAttachKind::TerminalAttach,
                    terminal_id: terminal_id.clone(),
                    client_id,
                    after_sequence,
                    intent,
                    attachment_epoch,
                    attachment_id: attachment.clone(),
                };
                let result = self
                    .controller
                    .attach(authority, peer.clone(), request)
                    .await;
                (terminal_id, result)
            }
            TerminalInput { terminal_id, data } => {
                let result = self
                    .controller
                    .input(
                        authority,
                        peer.as_ref(),
                        terminal_id.clone(),
                        attachment.as_deref(),
                        data,
                    )
                    .await;
                (terminal_id, result)
            }
            TerminalResize {
                terminal_id,
                cols,
                rows,
            } => {
                let result = self
                    .controller
                    .resize(
                        authority,
                        peer.as_ref(),
                        terminal_id.clone(),
                        attachment.as_deref(),
                        cols,
                        rows,
                    )
                    .await;
                (terminal_id, result)
            }
            TerminalDetach { terminal_id } => {
                self.controller.detach(
                    &authority,
                    peer.as_ref(),
                    &terminal_id,
                    attachment.as_deref(),
                );
                return;
            }
        };
        if let Err(error) = result
            && !peer.retired.get()
        {
            peer.send_error(Some(id), attachment, error);
        }
    }

    fn peer(&self, socket: &Rc<PrimaryPeer>) -> Rc<StreamPeer> {
        let mut peers = self.peers.borrow_mut();
        peers
            .entry(Rc::as_ptr(socket))
            .or_insert_with(|| {
                let authority = match &socket.principal {
                    BrowserPrincipal::Local => terminal_authority("local", "local", None),
                    BrowserPrincipal::Authenticated(claims) => terminal_authority(
                        "authenticated",
                        &claims.identity.owner_key,
                        Some(claims.expires_at_ms),
                    ),
                };
                let peer = Rc::new(StreamPeer {
                    id: Uuid::new_v4().to_string(),
                    authority,
                    socket: Rc::downgrade(socket),
                    controller: Rc::clone(&self.controller),
                    owned: RefCell::default(),
                    queue: RefCell::default(),
                    retired: Cell::new(false),
                    closed: CancellationToken::new(),
                });
                if let Some(expiry) = peer.authority.expires_at_ms {
                    let clock = self.clock.clone();
                    let weak = Rc::downgrade(&peer);
                    let closed = peer.closed.clone();
                    tokio::task::spawn_local(async move {
                        loop {
                            let remaining = i128::from(expiry) - i128::from(clock.now_ms());
                            if remaining <= 0 {
                                if let Some(peer) = weak.upgrade() {
                                    peer.expire();
                                }
                                break;
                            }
                            let delay = Duration::from_millis(remaining.min(2_147_000_000) as u64);
                            tokio::select! {
                                biased;
                                () = closed.cancelled() => break,
                                () = tokio::time::sleep(delay) => {}
                            }
                        }
                    });
                }
                peer
            })
            .clone()
    }

    pub fn closed(&self, socket: &Rc<PrimaryPeer>) {
        if let Some(peer) = self.peers.borrow_mut().shift_remove(&Rc::as_ptr(socket)) {
            peer.retire();
        }
    }

    pub fn drained(&self, socket: &Rc<PrimaryPeer>) {
        let peer = self.peers.borrow().get(&Rc::as_ptr(socket)).cloned();
        if let Some(peer) = peer {
            peer.drain(socket);
        }
    }
}

impl StreamPeer {
    fn detach(&self) {
        self.controller.detach_peer(&self.authority, self);
    }

    fn retire(&self) {
        self.closed.cancel();
        self.queue.replace(TerminalOutputQueue::default());
        if !self.retired.replace(true) {
            self.detach();
        }
    }

    fn expire(&self) {
        if self.retired.get() {
            return;
        }
        let backpressured = self.queue.borrow().backpressured;
        self.queue.replace(TerminalOutputQueue::default());
        self.queue.borrow_mut().backpressured = backpressured;
        self.send_error(
            None,
            None,
            TerminalError::with_status(
                Code::TERMINAL_AUTH_EXPIRED,
                "Terminal authorization expired.",
                401,
            ),
        );
        self.retired.set(true);
        self.detach();
    }

    fn send_error(
        &self,
        terminal_id: Option<String>,
        attachment_id: Option<String>,
        error: TerminalError,
    ) {
        let message = if error.code == Code::TERMINAL_INTERNAL {
            "Terminal stream operation failed.".into()
        } else {
            error.message
        };
        self.send_terminal_message(TerminalStreamServerMessage {
            payload: TerminalStreamServerPayload::TerminalError {
                terminal_id,
                code: error.code,
                message,
            },
            attachment_id,
        });
    }

    fn send_delivery(&self, socket: &PrimaryPeer, message: &TerminalStreamServerMessage) -> bool {
        let Ok(payload) = serialize_terminal_message(message) else {
            self.fail(socket, SEND_FAILED);
            return false;
        };
        let payload = Bytes::from(payload.payload);
        if self.queue.borrow().should_enqueue() {
            if self.queue.borrow_mut().enqueue(message, payload) {
                return true;
            }
            let Some(id) = terminal_id_for_message(message) else {
                self.fail(socket, BACKPRESSURE);
                return false;
            };
            let attachment = message.attachment_id.clone();
            self.queue
                .borrow_mut()
                .clear_attachment(&id, attachment.as_deref());
            self.controller
                .detach(&self.authority, self, &id, attachment.as_deref());
            let error = TerminalStreamServerMessage {
                payload: TerminalStreamServerPayload::TerminalError {
                    terminal_id: Some(id),
                    code: Code::TERMINAL_BACKPRESSURE,
                    message: "Terminal output exceeded this client connection capacity.".into(),
                },
                attachment_id: attachment,
            };
            if !serialize_terminal_message(&error).is_ok_and(|payload| {
                self.queue
                    .borrow_mut()
                    .enqueue(&error, Bytes::from(payload.payload))
            }) {
                self.fail(socket, BACKPRESSURE);
            }
            return false;
        }
        self.send(socket, payload)
    }

    fn send(&self, socket: &PrimaryPeer, payload: Bytes) -> bool {
        match socket.send(payload) {
            SendResult::Sent(_) => true,
            SendResult::Queued => {
                self.queue.borrow_mut().backpressured = true;
                true
            }
            SendResult::Dropped => {
                self.fail(socket, SEND_FAILED);
                false
            }
        }
    }

    fn drain(&self, socket: &PrimaryPeer) {
        self.queue.borrow_mut().backpressured = false;
        while socket.is_open() {
            let next = {
                let mut queue = self.queue.borrow_mut();
                if queue.backpressured {
                    break;
                }
                queue.next()
            };
            let Some(payload) = next else {
                break;
            };
            if !self.send(socket, payload) {
                break;
            }
        }
    }

    fn fail(&self, socket: &PrimaryPeer, close: BrowserClose) {
        self.retire();
        socket.close(close);
    }
}

impl TerminalPeer for StreamPeer {
    fn connection_id(&self) -> &str {
        &self.id
    }
    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.owned
    }

    fn send_terminal_message(&self, message: TerminalStreamServerMessage) {
        if self.retired.get() {
            return;
        }
        let Some(socket) = self.socket.upgrade().filter(|socket| socket.is_open()) else {
            return;
        };
        let Ok(parts) = expand_terminal_message_for_delivery(&message) else {
            self.fail(&socket, SEND_FAILED);
            return;
        };
        for part in parts {
            if !self.send_delivery(&socket, &part) {
                break;
            }
        }
    }
}
