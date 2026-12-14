use std::cell::RefCell;
use std::future::poll_fn;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use super::server_sockets::{IdleAction, IdleTimer};
use super::transport::PreviewTransport;
use crate::browser_hub::PreviewFrame;
use garcon_base::event_loop::yield_to_event_loop;
use garcon_contract::browser::BrowserPreviewClientMessage;
use garcon_contract::ws_auth::{AUTH_REVOKED_CLOSE_CODE, AUTH_REVOKED_CLOSE_REASON};
use garcon_contract::ws_protocol::BrowserPreviewControlServerMessage;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use indexmap::IndexMap;
use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until, timeout_at};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use yawc::OpCode;

use super::transport::{BrowserRead, BrowserTransport, PrimaryTransport, SendResult};
use super::{BrowserSockets, PrimaryPeer};
use crate::websocket_auth::{BrowserClose, BrowserPrincipal};
use crate::websocket_capacity::Reservation;

const PAIR_TIMEOUT: Duration = Duration::from_secs(10);
const ACK_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_LIMIT: usize = 2 * 1024 * 1024;
const HEADER: usize = 10;
const ACK_LIMIT: usize = 4096;
pub(super) const PARENT_GONE: BrowserClose = BrowserClose {
    code: 1001,
    reason: "Primary unavailable",
};
const EXPIRED: BrowserClose = BrowserClose {
    code: AUTH_REVOKED_CLOSE_CODE,
    reason: AUTH_REVOKED_CLOSE_REASON,
};
const INVALID: BrowserClose = BrowserClose {
    code: 1008,
    reason: "Invalid browser preview message",
};
const TOO_LARGE: BrowserClose = BrowserClose {
    code: 1009,
    reason: "Browser preview message too large",
};
const STALLED: BrowserClose = BrowserClose {
    code: 1013,
    reason: "Preview stalled",
};

#[derive(Default)]
pub(crate) struct BrowserPreviewPair {
    ticket: RefCell<Option<BrowserPreviewTicket>>,
    requests: RefCell<std::collections::VecDeque<Instant>>,
    epoch: RefCell<CancellationToken>,
    child: RefCell<Option<Rc<dyn PrimaryTransport>>>,
    watches: RefCell<IndexMap<(String, String), Credit>>,
    changed: Notify,
}

struct BrowserPreviewTicket {
    value: String,
    request_id: String,
    deadline: Instant,
}

struct Credit {
    watch_id: String,
    latest: Rc<RefCell<Option<PreviewFrame>>>,
    sent: Option<u64>,
    deadline: Option<Instant>,
}

pub(super) struct BrowserPreviewUpgrade {
    request_id: String,
    deadline: Instant,
    parent: Rc<PrimaryPeer>,
    epoch: CancellationToken,
}

impl Drop for BrowserPreviewUpgrade {
    fn drop(&mut self) {
        if !self.epoch.is_cancelled() {
            self.parent.browser_preview.child.take();
            if self.parent.is_open() && !self.parent.principal_expired() {
                let message = BrowserPreviewControlServerMessage::BrowserPreviewRetired {
                    request_id: std::mem::take(&mut self.request_id),
                };
                if let Ok(bytes) = serde_json::to_vec(&message) {
                    self.parent.send(bytes.into());
                }
            }
        }
    }
}

impl PrimaryPeer {
    pub(super) fn issue_ticket(
        &self,
        request_id: &str,
    ) -> Option<BrowserPreviewControlServerMessage> {
        if !self.is_open() || self.principal_expired() {
            return None;
        }
        let mut requests = self.browser_preview.requests.borrow_mut();
        let now = Instant::now();
        requests.retain(|time| now.duration_since(*time) < Duration::from_secs(1));
        if requests.len() >= 8 {
            let remaining = (*requests.front()? + Duration::from_secs(1)) - now;
            let retry_after_ms = u16::try_from(remaining.as_nanos().div_ceil(1_000_000)).ok()?;
            return Some(
                BrowserPreviewControlServerMessage::BrowserPreviewTicketRefused {
                    request_id: request_id.to_owned(),
                    retry_after_ms,
                },
            );
        }
        requests.push_back(now);
        self.browser_preview.retire(PARENT_GONE);
        self.browser_preview.epoch.replace(CancellationToken::new());
        let ticket = Uuid::new_v4().to_string();
        self.browser_preview
            .ticket
            .replace(Some(BrowserPreviewTicket {
                value: ticket.clone(),
                request_id: request_id.to_owned(),
                deadline: Instant::now() + PAIR_TIMEOUT,
            }));
        Some(BrowserPreviewControlServerMessage::BrowserPreviewTicket {
            request_id: request_id.to_owned(),
            ticket,
        })
    }

    pub(super) fn consume_ticket(
        self: &Rc<Self>,
        ticket: &str,
        principal: &BrowserPrincipal,
    ) -> Option<BrowserPreviewUpgrade> {
        let matches = match (&self.principal, principal) {
            (BrowserPrincipal::Local, BrowserPrincipal::Local) => true,
            (BrowserPrincipal::Authenticated(parent), BrowserPrincipal::Authenticated(child)) => {
                parent == child
            }
            _ => false,
        };
        if !matches || !self.is_open() || self.principal_expired() {
            return None;
        }
        let issued = self
            .browser_preview
            .ticket
            .borrow_mut()
            .take_if(|issued| issued.value == ticket && Instant::now() < issued.deadline)?;
        Some(BrowserPreviewUpgrade {
            request_id: issued.request_id,
            deadline: issued.deadline,
            parent: self.clone(),
            epoch: self.browser_preview.epoch.borrow().clone(),
        })
    }
}

impl BrowserPreviewPair {
    pub(super) fn retire(&self, reason: BrowserClose) {
        self.ticket.take();
        self.epoch.borrow().cancel();
        if let Some(child) = self.child.take() {
            if child.buffered_amount() > 0 {
                child.terminate();
                return;
            }
            child.close(if matches!(reason.code, 4001 | 4002) {
                reason
            } else {
                PARENT_GONE
            });
        }
    }

    pub(crate) fn watch(
        &self,
        key: (String, String),
        watch_id: String,
        latest: Rc<RefCell<Option<PreviewFrame>>>,
    ) {
        self.watches.borrow_mut().insert(
            key,
            Credit {
                watch_id,
                latest,
                sent: None,
                deadline: None,
            },
        );
        self.offer();
    }

    pub(crate) fn unwatch(&self, key: &(String, String)) {
        self.watches.borrow_mut().shift_remove(key);
        self.offer();
    }

    pub(crate) fn offer(&self) {
        self.changed.notify_one();
    }

    pub(crate) fn attach(&self, transport: Rc<dyn PrimaryTransport>) {
        self.child.replace(Some(transport));
        for credit in self.watches.borrow_mut().values_mut() {
            credit.sent = None;
            credit.deadline = None;
        }
    }

    pub(crate) fn ack(&self, message: BrowserPreviewClientMessage) {
        let BrowserPreviewClientMessage::BrowserFrameAck {
            executor_id,
            runtime_id,
            tab_id,
            watch_id,
            seq,
        } = message;
        if let Some(credit) = self.watches.borrow_mut().get_mut(&(executor_id, tab_id))
            && credit.watch_id == watch_id
            && credit.sent == Some(seq)
            && credit
                .latest
                .borrow()
                .as_ref()
                .is_some_and(|frame| frame.runtime_id == runtime_id)
        {
            credit.deadline = None;
        }
    }

    pub(crate) fn drain(
        &self,
        wire: &dyn PreviewTransport,
    ) -> Result<Option<Instant>, BrowserClose> {
        let mut watches = self.watches.borrow_mut();
        let mut deadline = watches.values().filter_map(|credit| credit.deadline).min();
        if deadline.is_some_and(|due| due <= Instant::now()) {
            return Err(STALLED);
        }
        for index in 0..watches.len() {
            let Some(((executor, _), credit)) = watches.get_index_mut(index) else {
                break;
            };
            let latest = credit.latest.borrow();
            let Some(frame) = latest.as_ref() else {
                continue;
            };
            if credit.deadline.is_some() || credit.sent == Some(frame.seq) {
                continue;
            }
            if wire.buffered_amount() != 0 {
                break;
            }
            let payload = frame.for_watch(executor, &credit.watch_id).ok_or(INVALID)?;
            if payload.len() > WRITE_LIMIT - HEADER
                || wire.send_binary(payload.into()) == SendResult::Dropped
            {
                return Err(STALLED);
            }
            credit.sent = Some(frame.seq);
            let due = Instant::now() + ACK_TIMEOUT;
            credit.deadline = Some(due);
            deadline = Some(deadline.map_or(due, |old| old.min(due)));
            drop(latest);
            let last = watches.len() - 1;
            watches.move_index(index, last);
            self.offer();
            break;
        }
        Ok(deadline)
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(due) => sleep_until(due).await,
        None => std::future::pending().await,
    }
}

impl BrowserSockets {
    pub(super) fn begin_browser_preview(
        self: &Rc<Self>,
        upgrade: OnUpgrade,
        reservation: Reservation,
        pairing: BrowserPreviewUpgrade,
    ) {
        let sockets = self.clone();
        self.tasks.spawn_local(async move {
            let socket = tokio::select! {
                biased;
                result = timeout_at(pairing.deadline, upgrade) => match result { Ok(Ok(socket)) => socket, _ => return },
                () = pairing.epoch.cancelled() => return,
                () = sockets.pending_upgrades.cancelled() => return,
            };
            let Ok(wire) = BrowserTransport::browser_preview(TokioIo::new(socket), ACK_LIMIT, WRITE_LIMIT) else { return; };
            let peer = &pairing.parent;
            let pair = &peer.browser_preview;
            let expiry = match &peer.principal {
                BrowserPrincipal::Local => None,
                BrowserPrincipal::Authenticated(claims) => {
                    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
                    crate::listener::timer_deadline(Instant::now(), Duration::from_millis(claims.expires_at_ms).saturating_sub(now))
                }
            };
            if let Some(close) = sockets.auth.rejection(&peer.principal) { wire.close(close); }
            else if pairing.epoch.is_cancelled() || !peer.is_open() || sockets.options.shutting_down.get() || reservation.confirm().is_err() || Instant::now() >= pairing.deadline { wire.close(PARENT_GONE); }
            else if peer.principal_expired() { wire.close(EXPIRED); }
            else {
                pair.attach(wire.clone());
                let session = pairing.drive(wire.as_ref(), expiry, sockets.options.limits.idle_timeout);
                if let Err(report) = garcon_base::panic_containment::contain_future("ws.browser_preview.session", session).await {
                    wire.terminate();
                    report.log(&sockets.logger, "Browser preview WebSocket session failed");
                }
            }
            pairing.finish(wire.as_ref()).await;
            drop(reservation);
        });
    }
}

impl BrowserPreviewUpgrade {
    async fn finish<S>(self, wire: &BrowserTransport<S>)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        wire.finish().await;
        drop(self);
    }

    async fn drive<S>(
        &self,
        wire: &BrowserTransport<S>,
        expiry: Option<Instant>,
        idle_timeout: Duration,
    ) where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let peer = &self.parent;
        let pair = &peer.browser_preview;
        let mut idle = IdleTimer::new(idle_timeout, wire.last_input());
        let mut blocked = None;
        while !self.epoch.is_cancelled() {
            idle.observe(wire.last_input());
            if peer.principal_expired() || expiry.is_some_and(|due| due <= Instant::now()) {
                if wire.buffered_amount() > 0 {
                    wire.terminate();
                } else {
                    wire.close(EXPIRED);
                }
                break;
            }
            if wire.buffered_amount() == 0 {
                blocked = None;
            }
            let deadline = match pair.drain(wire) {
                Ok(deadline) => deadline,
                Err(close) => {
                    wire.close(close);
                    break;
                }
            };
            if wire.buffered_amount() != 0 {
                blocked.get_or_insert_with(|| Instant::now() + ACK_TIMEOUT);
            }
            let read = tokio::select! {
                () = self.epoch.cancelled() => break,
                () = wait_until(expiry) => continue,
                () = wait_until(blocked) => { wire.close(STALLED); break; },
                () = idle.wait() => {
                    idle.observe(wire.last_input());
                    match idle.tick(Instant::now()) {
                        IdleAction::Wait => (),
                        IdleAction::Ping if wire.ping().is_ok() => (),
                        _ => { wire.terminate(); break; }
                    }
                    continue;
                },
                () = wait_until(deadline) => { wire.close(STALLED); break; },
                () = pair.changed.notified() => { yield_to_event_loop().await; continue; },
                read = poll_fn(|cx| {
                    let pending = wire.buffered_amount() > 0;
                    let result = wire.poll_frame(cx);
                    if pending && wire.buffered_amount() == 0 { pair.offer(); }
                    result
                }) => read,
            };
            if self.epoch.is_cancelled() {
                break;
            }
            match read {
                Ok(BrowserRead::NextBatch) => yield_to_event_loop().await,
                Ok(BrowserRead::Closed) => break,
                Ok(BrowserRead::Frame(frame)) => match frame.opcode() {
                    OpCode::Close => break,
                    OpCode::Ping | OpCode::Pong => (),
                    _ if frame.payload().len() > ACK_LIMIT => {
                        wire.close(TOO_LARGE);
                        break;
                    }
                    OpCode::Text => {
                        let Ok(message) = garcon_js::json::from_slice(frame.payload()) else {
                            wire.close(INVALID);
                            break;
                        };
                        pair.ack(message);
                    }
                    _ => {
                        wire.close(INVALID);
                        break;
                    }
                },
                Err(yawc::WebSocketError::FrameTooLarge) => {
                    wire.close(TOO_LARGE);
                    break;
                }
                Err(_) => {
                    wire.close(INVALID);
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
