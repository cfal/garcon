use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use indexmap::IndexMap;
use uuid::Uuid;

use crate::websocket_auth::{BrowserClose, BrowserPrincipal};
use crate::websocket_capacity::Reservation;

use super::{
    BroadcastTopic,
    browser_preview::{BrowserPreviewPair, BrowserPreviewUpgrade, PARENT_GONE},
    transport::{BroadcastDeflate, BroadcastMessage, PrimaryTransport, SendResult},
};

const SERVER_SHUTTING_DOWN: BrowserClose = BrowserClose {
    code: 1001,
    reason: "Server shutting down",
};

pub(crate) struct PrimaryPeer {
    pub(crate) browser_preview: BrowserPreviewPair,
    pub(crate) principal: BrowserPrincipal,
    transport: Rc<dyn PrimaryTransport>,
    reservation: RefCell<Option<Reservation>>,
    topics: RefCell<HashSet<BroadcastTopic>>,
    budget: usize,
}

impl PrimaryPeer {
    pub(crate) fn is_open(&self) -> bool {
        self.reservation.borrow().is_some()
    }

    pub(crate) fn subscribe(&self, topic: BroadcastTopic) -> bool {
        if !self.is_open() {
            return false;
        }
        self.topics.borrow_mut().insert(topic);
        true
    }

    pub(crate) fn send(&self, payload: Bytes) -> SendResult {
        self.deliver(|transport| transport.send(payload))
    }

    fn send_broadcast(&self, message: &BroadcastMessage<'_>) -> SendResult {
        self.deliver(|transport| transport.send_broadcast(message))
    }

    fn deliver(&self, send: impl FnOnce(&dyn PrimaryTransport) -> SendResult) -> SendResult {
        if !self.is_open() {
            return SendResult::Dropped;
        }
        let result = send(self.transport.as_ref());
        if self.transport.buffered_amount() > self.budget {
            self.retire(PARENT_GONE);
            self.transport.terminate();
            return SendResult::Dropped;
        }
        if result == SendResult::Dropped {
            self.retire(PARENT_GONE);
        }
        result
    }

    fn retire(&self, close: BrowserClose) -> bool {
        if self.reservation.borrow_mut().take().is_none() {
            return false;
        }
        self.browser_preview.retire(close);
        true
    }

    pub(crate) fn principal_remaining(&self) -> Option<Duration> {
        let BrowserPrincipal::Authenticated(claims) = &self.principal else {
            return None;
        };
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        Some(Duration::from_millis(claims.expires_at_ms).saturating_sub(now))
    }

    pub(crate) fn principal_expired(&self) -> bool {
        match &self.principal {
            BrowserPrincipal::Local => false,
            BrowserPrincipal::Authenticated(claims) => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .is_ok_and(|now| now.as_millis() >= u128::from(claims.expires_at_ms)),
        }
    }

    pub(crate) fn close(&self, close: BrowserClose) {
        if self.retire(close) {
            self.transport.close(close);
        }
    }
}

pub(crate) struct PrimarySocketDelivery {
    peers: RefCell<IndexMap<Uuid, Rc<PrimaryPeer>>>,
    closed: Cell<bool>,
    budget: usize,
    deflate: BroadcastDeflate,
}

impl PrimarySocketDelivery {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            peers: RefCell::new(IndexMap::new()),
            closed: Cell::new(false),
            budget,
            deflate: BroadcastDeflate::default(),
        }
    }

    pub(crate) fn add(
        &self,
        reservation: Reservation,
        principal: BrowserPrincipal,
        transport: Rc<dyn PrimaryTransport>,
    ) -> Rc<PrimaryPeer> {
        let id = reservation.id();
        let peer = Rc::new(PrimaryPeer {
            browser_preview: BrowserPreviewPair::default(),
            principal,
            transport,
            reservation: RefCell::new(Some(reservation)),
            topics: RefCell::new(HashSet::new()),
            budget: self.budget,
        });
        if self.closed.get() {
            peer.close(SERVER_SHUTTING_DOWN);
        } else {
            self.peers.borrow_mut().insert(id, Rc::clone(&peer));
        }
        peer
    }

    pub(crate) fn remove(&self, id: Uuid) -> Option<Rc<PrimaryPeer>> {
        let peer = self.peers.borrow_mut().shift_remove(&id)?;
        peer.retire(PARENT_GONE);
        Some(peer)
    }

    pub(crate) fn close(&self) {
        self.closed.set(true);
        self.retire_where(|_| Some(SERVER_SHUTTING_DOWN));
    }

    pub(crate) fn retire_where(
        &self,
        reason: impl Fn(&BrowserPrincipal) -> Option<BrowserClose>,
    ) -> usize {
        let mut retired = Vec::new();
        self.peers.borrow_mut().retain(|_, peer| {
            let Some(close) = reason(&peer.principal) else {
                return true;
            };
            if peer.retire(close) {
                retired.push((Rc::clone(peer), close));
            }
            false
        });
        for (peer, close) in &retired {
            peer.transport.close(*close);
        }
        retired.len()
    }

    pub(super) fn consume_ticket(
        &self,
        ticket: &str,
        principal: &BrowserPrincipal,
    ) -> Option<BrowserPreviewUpgrade> {
        self.peers
            .borrow()
            .values()
            .find_map(|peer| peer.consume_ticket(ticket, principal))
    }

    pub(crate) fn publish(&self, topic: BroadcastTopic, payload: &Bytes) -> isize {
        let message = BroadcastMessage::new(payload, &self.deflate);
        let mut sent = 0_isize;
        let mut queued = false;
        let peers: Vec<_> = self
            .peers
            .borrow()
            .values()
            .filter(|peer| peer.topics.borrow().contains(&topic))
            .cloned()
            .collect();
        for peer in peers {
            if topic == super::BROWSER_TOPIC && peer.principal_expired() {
                continue;
            }
            match peer.send_broadcast(&message) {
                SendResult::Sent(bytes) => {
                    sent = sent.saturating_add(isize::try_from(bytes).unwrap_or(isize::MAX))
                }
                SendResult::Queued => queued = true,
                SendResult::Dropped => {}
            }
        }
        if sent != 0 {
            sent
        } else if queued {
            -1
        } else {
            0
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::websocket_capacity::WebSocketAdmissionController;

    #[derive(Default)]
    pub(crate) struct RecordingWire {
        pub(crate) buffered: Cell<usize>,
        pub(crate) deliveries: RefCell<Vec<Bytes>>,
    }

    impl crate::ws::transport::PreviewTransport for RecordingWire {
        fn send_binary(&self, payload: Bytes) -> SendResult {
            self.send(payload)
        }
    }
    impl PrimaryTransport for RecordingWire {
        fn send(&self, payload: Bytes) -> SendResult {
            self.buffered.set(self.buffered.get() + payload.len());
            self.deliveries.borrow_mut().push(payload);
            SendResult::Queued
        }
        fn buffered_amount(&self) -> usize {
            self.buffered.get()
        }
        fn close(&self, _: BrowserClose) {}
        fn terminate(&self) {}
    }

    pub(crate) fn peer(budget: usize) -> (Rc<PrimaryPeer>, Rc<RecordingWire>) {
        peer_with_principal(budget, BrowserPrincipal::Local)
    }

    pub(crate) fn peer_with_principal(
        budget: usize,
        principal: BrowserPrincipal,
    ) -> (Rc<PrimaryPeer>, Rc<RecordingWire>) {
        let admission = WebSocketAdmissionController::new(1).expect("capacity");
        let delivery = PrimarySocketDelivery::new(budget);
        let wire = Rc::new(RecordingWire::default());
        let slot = admission
            .try_reserve(Uuid::from_u128(1))
            .expect("reservation");
        let peer = delivery.add(slot, principal, wire.clone());
        (peer, wire)
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::auth::AuthTokenIdentity;
    use garcon_stores::auth::token::VerifiedAuthClaims;

    use super::*;
    use crate::websocket_capacity::WebSocketAdmissionController;
    use crate::ws::CHAT_TOPIC;

    #[derive(Default)]
    struct FixtureWire {
        buffered: Cell<usize>,
        immediate: Cell<bool>,
        terminated: Cell<bool>,
        deliveries: RefCell<Vec<Bytes>>,
        close: Cell<Option<BrowserClose>>,
        on_close: RefCell<Option<Box<dyn FnOnce()>>>,
        on_send: RefCell<Option<Box<dyn FnOnce()>>>,
    }

    impl PrimaryTransport for FixtureWire {
        fn send(&self, payload: Bytes) -> SendResult {
            let on_send = self.on_send.borrow_mut().take();
            if let Some(on_send) = on_send {
                on_send();
            }
            self.deliveries.borrow_mut().push(payload.clone());
            if self.immediate.get() {
                return SendResult::Sent(payload.len());
            }
            self.buffered.set(self.buffered.get() + payload.len());
            SendResult::Queued
        }
        fn buffered_amount(&self) -> usize {
            self.buffered.get()
        }
        fn close(&self, close: BrowserClose) {
            self.close.set(Some(close));
            if let Some(on_close) = self.on_close.borrow_mut().take() {
                on_close();
            }
        }
        fn terminate(&self) {
            self.terminated.set(true);
        }
    }

    fn attach(
        delivery: &PrimarySocketDelivery,
        admission: &Rc<WebSocketAdmissionController>,
        id: u128,
    ) -> (Rc<PrimaryPeer>, Rc<FixtureWire>) {
        attach_principal(delivery, admission, id, BrowserPrincipal::Local)
    }

    fn attach_principal(
        delivery: &PrimarySocketDelivery,
        admission: &Rc<WebSocketAdmissionController>,
        id: u128,
        principal: BrowserPrincipal,
    ) -> (Rc<PrimaryPeer>, Rc<FixtureWire>) {
        let transport = Rc::new(FixtureWire::default());
        let slot = admission.try_reserve(Uuid::from_u128(id)).unwrap();
        let peer = delivery.add(slot, principal, transport.clone());
        (peer, transport)
    }

    fn credentials(revision: u64) -> BrowserPrincipal {
        BrowserPrincipal::Authenticated(VerifiedAuthClaims {
            identity: AuthTokenIdentity {
                owner_key: "synthetic-owner".into(),
                credential_revision: revision,
                session_id: format!("{revision:064}"),
            },
            username: "synthetic-owner".into(),
            expires_at_ms: 60_000,
        })
    }

    #[test]
    fn expired_peers_receive_no_browser_topic() {
        let delivery = PrimarySocketDelivery::new(1024);
        let admission = WebSocketAdmissionController::new(1).expect("capacity");
        let (peer, wire) = attach_principal(&delivery, &admission, 1, credentials(1));
        peer.subscribe(crate::ws::BROWSER_TOPIC);
        delivery.publish(crate::ws::BROWSER_TOPIC, &Bytes::from_static(b"browser"));
        assert!(wire.deliveries.borrow().is_empty());
    }

    #[test]
    fn publishing_allows_transport_to_remove_a_peer_reentrantly() {
        let admission = WebSocketAdmissionController::new(2).unwrap();
        let delivery = Rc::new(PrimarySocketDelivery::new(1024));
        let (first, first_wire) = attach(&delivery, &admission, 1);
        let (second, second_wire) = attach(&delivery, &admission, 2);
        assert!(first.subscribe(CHAT_TOPIC));
        assert!(second.subscribe(CHAT_TOPIC));
        let owner = delivery.clone();
        *first_wire.on_send.borrow_mut() = Some(Box::new(move || {
            assert!(owner.remove(Uuid::from_u128(2)).is_some());
        }));

        assert_eq!(
            delivery.publish(CHAT_TOPIC, &Bytes::from_static(b"event")),
            -1
        );
        assert!(!second.is_open());
        assert!(second_wire.deliveries.borrow().is_empty());
    }

    #[test]
    fn credential_retirement_fences_every_old_peer_before_cleanup_and_permits_replacements() {
        let admission = WebSocketAdmissionController::new(3).unwrap();
        let delivery = Rc::new(PrimarySocketDelivery::new(1024));
        let (first, first_wire) = attach_principal(&delivery, &admission, 1, credentials(1));
        let (second, second_wire) = attach_principal(&delivery, &admission, 2, credentials(1));
        let (local, local_wire) = attach(&delivery, &admission, 3);
        for peer in [&first, &second, &local] {
            assert!(peer.subscribe(CHAT_TOPIC));
        }
        let cleaned = Rc::new(RefCell::new(Vec::new()));
        for (id, wire) in [(1, &first_wire), (2, &second_wire)] {
            let first = Rc::downgrade(&first);
            let second = Rc::downgrade(&second);
            let delivery = Rc::downgrade(&delivery);
            let cleaned = cleaned.clone();
            *wire.on_close.borrow_mut() = Some(Box::new(move || {
                let delivery = delivery.upgrade().unwrap();
                assert!(!first.upgrade().unwrap().is_open());
                assert!(!second.upgrade().unwrap().is_open());
                assert!(delivery.remove(Uuid::from_u128(1)).is_none());
                assert!(delivery.remove(Uuid::from_u128(2)).is_none());
                cleaned.borrow_mut().push(id);
            }));
        }
        let revoked = BrowserClose {
            code: 4001,
            reason: "AUTH_REVOKED",
        };
        assert_eq!(
            delivery.retire_where(|principal| matches!(
                principal,
                BrowserPrincipal::Authenticated(_)
            )
            .then_some(revoked)),
            2
        );
        assert_eq!(cleaned.borrow().as_slice(), [1, 2]);
        assert_eq!(first_wire.close.get(), Some(revoked));
        assert_eq!(second_wire.close.get(), Some(revoked));
        assert!(local.is_open());
        let (replacement, replacement_wire) =
            attach_principal(&delivery, &admission, 4, credentials(2));
        assert!(replacement.subscribe(CHAT_TOPIC));
        let after = Bytes::from_static(b"after");
        assert_eq!(delivery.publish(CHAT_TOPIC, &after), -1);
        assert!(first_wire.deliveries.borrow().is_empty());
        assert!(second_wire.deliveries.borrow().is_empty());
        assert_eq!(
            local_wire.deliveries.borrow().as_slice(),
            std::slice::from_ref(&after)
        );
        assert_eq!(
            replacement_wire.deliveries.borrow().as_slice(),
            std::slice::from_ref(&after)
        );
    }

    #[test]
    fn bounds_direct_json_replies_and_rejects_late_writes_after_overflow() {
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(16);
        let (peer, wire) = attach(&delivery, &admission, 1);
        assert_eq!(
            peer.send(Bytes::from_static(b"0123456789abcdef")),
            SendResult::Queued
        );
        assert_eq!(
            peer.send(Bytes::from_static(b"overflow")),
            SendResult::Dropped
        );
        assert!(wire.terminated.get());
        assert_eq!(wire.close.get(), None);
        assert_eq!(peer.send(Bytes::from_static(b"late")), SendResult::Dropped);
        assert_eq!(wire.deliveries.borrow().len(), 2);
        assert!(admission.try_reserve(Uuid::from_u128(2)).is_ok());
    }

    #[test]
    fn broadcasts_share_the_direct_budget_without_dropping_healthy_subscribers() {
        let admission = WebSocketAdmissionController::new(3).unwrap();
        let delivery = PrimarySocketDelivery::new(16);
        let (slow, slow_wire) = attach(&delivery, &admission, 1);
        let (fast, fast_wire) = attach(&delivery, &admission, 2);
        let (other, other_wire) = attach(&delivery, &admission, 3);
        slow.subscribe(CHAT_TOPIC);
        fast.subscribe(CHAT_TOPIC);
        assert!(fast.subscribe(CHAT_TOPIC));
        other.subscribe(BroadcastTopic("other"));
        slow.send(Bytes::from_static(b"already buffered"));
        let broadcast = Bytes::from_static(b"broadcast");
        assert_eq!(delivery.publish(CHAT_TOPIC, &broadcast), -1);
        assert!(slow_wire.terminated.get());
        assert!(!fast_wire.terminated.get());
        assert!(other_wire.deliveries.borrow().is_empty());

        fast_wire.buffered.set(0);
        fast_wire.immediate.set(true);
        let large = Bytes::from(vec![b'a'; 128]);
        assert_eq!(delivery.publish(CHAT_TOPIC, &large), 128);
        assert_eq!(slow_wire.deliveries.borrow().len(), 2);
        assert!(fast.is_open());
        assert_eq!(delivery.publish(BroadcastTopic("missing"), &large), 0);
    }

    #[test]
    fn shutdown_fences_current_peers_and_upgrades_admitted_before_shutdown() {
        let admission = WebSocketAdmissionController::new(2).unwrap();
        let delivery = PrimarySocketDelivery::new(16);
        let (first, first_wire) = attach(&delivery, &admission, 1);
        delivery.close();
        let (second, second_wire) = attach(&delivery, &admission, 2);
        for (peer, wire) in [(first, first_wire), (second, second_wire)] {
            assert!(!peer.is_open());
            assert_eq!(peer.send(Bytes::from_static(b"late")), SendResult::Dropped);
            assert_eq!(wire.close.get(), Some(SERVER_SHUTTING_DOWN));
        }
    }

    #[test]
    fn retires_every_selected_peer_before_beginning_any_close() {
        let admission = WebSocketAdmissionController::new(2).unwrap();
        let delivery = PrimarySocketDelivery::new(16);
        let (first, first_wire) = attach(&delivery, &admission, 1);
        let (second, second_wire) = attach(&delivery, &admission, 2);
        let second_during_close = Rc::clone(&second);
        let available_slots = Rc::clone(&admission);
        *first_wire.on_close.borrow_mut() = Some(Box::new(move || {
            assert_eq!(
                second_during_close.send(Bytes::from_static(b"late")),
                SendResult::Dropped
            );
            assert!(available_slots.try_reserve(Uuid::from_u128(3)).is_ok());
        }));
        let revoked = BrowserClose {
            code: 4001,
            reason: "AUTH_REVOKED",
        };
        assert_eq!(delivery.retire_where(|_| Some(revoked)), 2);
        assert!(!first.is_open());
        assert_eq!(first_wire.close.get(), Some(revoked));
        assert_eq!(second_wire.close.get(), Some(revoked));
    }

    #[test]
    fn keeps_socket_identity_across_callbacks_and_prunes_closed_peers() {
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(16);
        let (peer, wire) = attach(&delivery, &admission, 1);
        peer.subscribe(CHAT_TOPIC);
        let removed = delivery.remove(Uuid::from_u128(1)).unwrap();
        assert!(Rc::ptr_eq(&peer, &removed));
        assert!(delivery.remove(Uuid::from_u128(1)).is_none());
        assert_eq!(peer.send(Bytes::from_static(b"late")), SendResult::Dropped);
        assert_eq!(
            delivery.publish(CHAT_TOPIC, &Bytes::from_static(b"late")),
            0
        );
        assert!(wire.deliveries.borrow().is_empty());
    }

    #[test]
    fn counts_native_buffered_bytes_not_the_uncompressed_message_size() {
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(16);
        let (peer, wire) = attach(&delivery, &admission, 1);
        wire.immediate.set(true);
        let large = Bytes::from("large immediately delivered message".repeat(100));
        assert_eq!(peer.send(large.clone()), SendResult::Sent(large.len()));
        assert_eq!(wire.buffered_amount(), 0);
        assert!(peer.is_open());
        assert!(!wire.terminated.get());
    }

    #[test]
    fn counts_native_buffered_bytes_of_shared_compressed_broadcasts() {
        use super::super::transport::BrowserTransport;

        let admission = WebSocketAdmissionController::new(2).unwrap();
        let delivery = PrimarySocketDelivery::new(16 * 1024);
        let (socket, _compressed_client) = tokio::io::duplex(1);
        let compressed = delivery.add(
            admission.try_reserve(Uuid::from_u128(1)).unwrap(),
            BrowserPrincipal::Local,
            BrowserTransport::new(socket, true, 65_535, 0).unwrap(),
        );
        let (socket, _plain_client) = tokio::io::duplex(1);
        let plain = delivery.add(
            admission.try_reserve(Uuid::from_u128(2)).unwrap(),
            BrowserPrincipal::Local,
            BrowserTransport::new(socket, false, 65_535, 0).unwrap(),
        );
        assert!(compressed.subscribe(CHAT_TOPIC));
        assert!(plain.subscribe(CHAT_TOPIC));
        let row = Bytes::from("large broadcast row ".repeat(3_000));
        assert_eq!(delivery.publish(CHAT_TOPIC, &row), -1);
        assert!(compressed.is_open());
        assert!(compressed.transport.buffered_amount() < 1024);
        assert!(!plain.is_open());
    }

    #[test]
    fn stops_delivery_during_a_locally_initiated_close() {
        let admission = WebSocketAdmissionController::new(1).unwrap();
        let delivery = PrimarySocketDelivery::new(16);
        let (peer, wire) = attach(&delivery, &admission, 1);
        assert!(peer.subscribe(CHAT_TOPIC));
        let close = BrowserClose {
            code: 1013,
            reason: "closing",
        };
        peer.close(close);
        assert_eq!(wire.close.get(), Some(close));
        let late = Bytes::from_static(b"late");
        assert_eq!(peer.send(late.clone()), SendResult::Dropped);
        assert_eq!(delivery.publish(CHAT_TOPIC, &late), 0);
        assert!(wire.deliveries.borrow().is_empty());
    }
}
