//! An ordered message session over an attached socket, with bounded queued
//! bytes and messages.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::error::Error;
use std::rc::Rc;
use std::time::Duration;

use futures::future::LocalBoxFuture;
use garcon_base::subscription::Subscription;
use garcon_js::is_safe_integer;
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::{Instant, sleep_until};

use crate::limits::{BULK_CONTROL_BYTES, RPC_QUEUE_BYTES, RPC_QUEUE_MESSAGES};
use crate::message_queue_budget::{
    MessageQueueBudget, MessageQueueReservation, MessageQueueSnapshot,
};
use crate::rpc_lane::{BulkConnectionControl, RpcLane};

pub type SessionError = Rc<dyn Error>;
pub type DeliverMessage = Rc<dyn Fn(String) -> Result<(), SessionError>>;
pub type SessionFailed = Rc<dyn Fn(SessionError)>;
pub type AvailabilityChanged = Rc<dyn Fn(bool)>;
#[cfg(any(test, feature = "test-support"))]
pub type TestSendHook = Rc<dyn Fn(&str) -> bool>;

/// Faults a test installs on one session; production sessions never set them.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct TestHooks {
    absorb_send: RefCell<Option<TestSendHook>>,
    refuse_offer: RefCell<Option<TestSendHook>>,
    refuse_admission_once: RefCell<Option<TestSendHook>>,
    attach_failure: RefCell<Option<SessionError>>,
}

#[cfg(any(test, feature = "test-support"))]
impl TestHooks {
    fn refuses_admission_once(&self, body: &str) -> bool {
        let hook = self.refuse_admission_once.borrow().clone();
        let refused = hook.is_some_and(|hook| hook(body));
        if refused {
            self.refuse_admission_once.take();
        }
        refused
    }

    fn refuses_offer(&self, body: &str) -> bool {
        self.refuse_offer
            .borrow()
            .as_ref()
            .is_some_and(|refuse| refuse(body))
    }

    fn absorbs_send(&self, body: &str) -> bool {
        let hook = self.absorb_send.borrow().clone();
        hook.is_some_and(|hook| hook(body))
    }
}

pub trait SessionSocket {
    fn send(&self, encoded: String) -> Result<(), SessionError>;
    fn close(&self);
    fn can_send(&self, _bytes: usize) -> bool {
        true
    }
    /// Waits for capacity, returning false on retirement. Manual test sockets may omit this.
    fn wait_writable(&self) -> Option<LocalBoxFuture<'_, bool>> {
        None
    }
}

pub struct MessageSessionOptions {
    pub deliver: DeliverMessage,
    pub failed: SessionFailed,
    pub availability_changed: Option<AvailabilityChanged>,
    pub max_queued_bytes: Option<usize>,
    pub max_queued_frames: Option<usize>,
    pub max_frame_bytes: Option<usize>,
    pub budget: Option<Rc<MessageQueueBudget>>,
    pub lane: RpcLane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct MessageContinuityError(pub &'static str);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Session limits must be positive safe integers")]
pub struct InvalidSessionLimits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Message session already attached")]
struct AlreadyAttached;

struct Limits {
    bytes: usize,
    count: usize,
    frame: usize,
}

struct QueuedMessage {
    body: String,
    reservation: Option<MessageQueueReservation>,
}

impl QueuedMessage {
    fn release(&self) {
        if let Some(reservation) = &self.reservation {
            reservation.release();
        }
    }
}

#[derive(Default)]
struct State {
    pending: VecDeque<QueuedMessage>,
    bytes: usize,
    socket: Option<Rc<dyn SessionSocket>>,
    failure: Option<SessionError>,
    flushing: bool,
    retry: Option<JoinHandle<()>>,
    closed_queues: Option<MessageQueueSnapshot>,
}

pub struct MessageSession {
    options: MessageSessionOptions,
    limits: Limits,
    state: RefCell<State>,
    #[cfg(any(test, feature = "test-support"))]
    test_hooks: TestHooks,
}

impl MessageSession {
    pub fn new(options: MessageSessionOptions) -> Result<Rc<Self>, InvalidSessionLimits> {
        let limits = Limits {
            bytes: options.max_queued_bytes.unwrap_or(RPC_QUEUE_BYTES),
            count: options.max_queued_frames.unwrap_or(RPC_QUEUE_MESSAGES),
            frame: options.max_frame_bytes.unwrap_or(1024 * 1024),
        };
        if [limits.bytes, limits.count, limits.frame]
            .into_iter()
            .any(|limit| limit == 0 || !is_safe_integer(limit as f64))
        {
            return Err(InvalidSessionLimits);
        }
        Ok(Rc::new(Self {
            options,
            limits,
            state: RefCell::default(),
            #[cfg(any(test, feature = "test-support"))]
            test_hooks: TestHooks::default(),
        }))
    }

    pub fn connected(&self) -> bool {
        self.state.borrow().socket.is_some()
    }

    pub fn failure(&self) -> Option<SessionError> {
        self.state.borrow().failure.clone()
    }

    pub fn queued_bytes(&self) -> usize {
        self.state.borrow().bytes
    }

    pub fn queued_frames(&self) -> usize {
        self.state.borrow().pending.len()
    }

    #[cfg(test)]
    pub(crate) fn first_queued_frame_for_test(&self) -> Option<String> {
        self.state
            .borrow()
            .pending
            .front()
            .map(|frame| frame.body.clone())
    }

    pub fn queue_snapshot(&self) -> Option<MessageQueueSnapshot> {
        let closed = self.state.borrow().closed_queues;
        closed.or_else(|| self.options.budget.as_ref().map(|budget| budget.snapshot()))
    }

    pub fn fits_frame(&self, body: &str) -> bool {
        body.len() <= self.limits.frame
    }

    pub fn can_admit(&self, body: &str) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.test_hooks.refuses_admission_once(body) {
            return false;
        }
        let bytes = body.len();
        let state = self.state.borrow();
        state.socket.is_some()
            && self.fits_frame(body)
            && state.bytes + bytes <= self.limits.bytes
            && state.pending.len() < self.limits.count
            && self
                .options
                .budget
                .as_ref()
                .is_none_or(|budget| budget.can_admit(self.options.lane, bytes))
    }

    pub fn offer_bulk_control(self: &Rc<Self>, frame: &BulkConnectionControl) -> bool {
        let Ok(body) = garcon_js::json::to_string(frame) else {
            return false;
        };
        let bytes = body.len();
        let Some(budget) = &self.options.budget else {
            return false;
        };
        if self.options.lane == RpcLane::Bulk
            || !self.connected()
            || self.failure().is_some()
            || bytes > BULK_CONTROL_BYTES
            || !self.fits_frame(&body)
            || self.queued_bytes() + bytes > self.limits.bytes
            || self.queued_frames() >= self.limits.count
        {
            return false;
        }
        let Ok(reservation) = budget.reserve_control(bytes) else {
            return false;
        };
        self.enqueue(body, Some(reservation));
        self.connected()
    }

    pub fn on_capacity(self: &Rc<Self>, listener: Rc<dyn Fn()>) -> Option<Subscription> {
        if self.failure().is_some() {
            return None;
        }
        let budget = self.options.budget.as_ref()?;
        let session = Rc::downgrade(self);
        Some(budget.on_capacity(Rc::new(move || {
            if session
                .upgrade()
                .is_some_and(|session| session.failure().is_none())
            {
                listener();
            }
        })))
    }

    pub fn offer(self: &Rc<Self>, body: String) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.test_hooks.refuses_offer(&body) {
            return false;
        }
        if !self.can_admit(&body) {
            return false;
        }
        let exceeds_share = self.queued_bytes() + body.len()
            > (self.limits.bytes / 4).min(4 * 1024 * 1024)
            || self.queued_frames() >= self.limits.count.div_ceil(4).min(512);
        if self.queued_frames() > 0 && exceeds_share {
            return false;
        }
        self.send(body).is_ok() && self.connected()
    }

    pub fn try_send(self: &Rc<Self>, body: String) -> bool {
        self.try_send_batch(vec![body])
    }

    /// Queues every frame of one message, or none. Only the first frame needs
    /// socket capacity: the rest drain behind it in order. A socket whose
    /// writer runs on another task counts frames as buffered when they are
    /// handed over, so admitting them one at a time would cut a message split
    /// for delivery short once that count crosses the socket's threshold.
    pub fn try_send_batch(self: &Rc<Self>, frames: Vec<String>) -> bool {
        let Some(first) = frames.first() else {
            return false;
        };
        let Some(socket) = self.state.borrow().socket.clone() else {
            return false;
        };
        #[cfg(any(test, feature = "test-support"))]
        if frames
            .iter()
            .any(|frame| self.test_hooks.refuses_admission_once(frame))
        {
            return false;
        }
        let bytes = frames
            .iter()
            .fold(0usize, |total, frame| total.saturating_add(frame.len()));
        let count = frames.len();
        if !frames.iter().all(|frame| self.fits_frame(frame))
            || self.queued_bytes().saturating_add(bytes)
                > (self.limits.bytes / 2).min(2 * 1024 * 1024)
            || self.queued_frames().saturating_add(count) > self.limits.count.div_ceil(2).min(256)
            || !self
                .options
                .budget
                .as_ref()
                .is_none_or(|budget| budget.can_admit_batch(self.options.lane, bytes, count))
            || !socket.can_send(first.len())
        {
            return false;
        }
        frames.into_iter().all(|frame| self.send(frame).is_ok()) && self.connected()
    }

    pub fn send(self: &Rc<Self>, body: String) -> Result<(), SessionError> {
        #[cfg(any(test, feature = "test-support"))]
        if self.failure().is_none() && self.test_hooks.absorbs_send(&body) {
            return Ok(());
        }
        self.send_frame(body)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_send_hook(&self, hook: TestSendHook) {
        self.test_hooks.absorb_send.replace(Some(hook));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_offer_hook(&self, refuse: TestSendHook) {
        self.test_hooks.refuse_offer.replace(Some(refuse));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_test_admission_once(&self, hook: TestSendHook) {
        self.test_hooks.refuse_admission_once.replace(Some(hook));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn send_test_held(self: &Rc<Self>, body: String) -> Result<(), SessionError> {
        self.send_frame(body)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_test_attachment(&self, error: SessionError) {
        self.test_hooks.attach_failure.replace(Some(error));
    }

    fn send_frame(self: &Rc<Self>, body: String) -> Result<(), SessionError> {
        if let Some(error) = self.failure() {
            return Err(error);
        }
        if !self.can_admit(&body) {
            let error: SessionError = Rc::new(MessageContinuityError(
                "Message queue unavailable or budget exhausted",
            ));
            self.close(Some(Rc::clone(&error)));
            return Err(error);
        }
        let reservation = self
            .options
            .budget
            .as_ref()
            .map(|budget| budget.reserve(self.options.lane, body.len()))
            .transpose()
            .map_err(|error| Rc::new(error) as SessionError)?;
        self.enqueue(body, reservation);
        match self.failure() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn enqueue(self: &Rc<Self>, body: String, reservation: Option<MessageQueueReservation>) {
        {
            let mut state = self.state.borrow_mut();
            state.bytes += body.len();
            state.pending.push_back(QueuedMessage { body, reservation });
        }
        self.flush();
    }

    pub fn attach(
        self: &Rc<Self>,
        socket: Rc<dyn SessionSocket>,
    ) -> Result<MessageSessionAttachment, SessionError> {
        {
            let mut state = self.state.borrow_mut();
            if let Some(error) = &state.failure {
                return Err(Rc::clone(error));
            }
            if state.socket.is_some() {
                return Err(Rc::new(AlreadyAttached));
            }
            state.socket = Some(Rc::clone(&socket));
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(error) = self.test_hooks.attach_failure.take() {
            return Err(error);
        }
        if let Some(changed) = &self.options.availability_changed {
            changed(true);
        }
        Ok(MessageSessionAttachment {
            session: Rc::clone(self),
            socket,
        })
    }

    pub fn close(&self, error: Option<SessionError>) {
        let (socket, pending, error) = {
            let mut state = self.state.borrow_mut();
            if state.failure.is_some() {
                return;
            }
            let error =
                error.unwrap_or_else(|| Rc::new(MessageContinuityError("Message session closed")));
            state.closed_queues = self.options.budget.as_ref().map(|budget| budget.snapshot());
            state.failure = Some(Rc::clone(&error));
            if let Some(retry) = state.retry.take() {
                retry.abort();
            }
            state.bytes = 0;
            (
                state.socket.take(),
                std::mem::take(&mut state.pending),
                error,
            )
        };
        for message in pending {
            message.release();
        }
        if let Some(socket) = socket {
            socket.close();
        }
        if let Some(changed) = &self.options.availability_changed {
            changed(false);
        }
        (self.options.failed)(error);
    }

    fn flush(self: &Rc<Self>) {
        {
            let mut state = self.state.borrow_mut();
            if state.flushing {
                return;
            }
            state.flushing = true;
        }
        if let Err(error) = self.flush_pending() {
            self.close(Some(error));
        }
        self.state.borrow_mut().flushing = false;
    }

    fn flush_pending(self: &Rc<Self>) -> Result<(), SessionError> {
        loop {
            let next = {
                let state = self.state.borrow();
                state
                    .socket
                    .clone()
                    .zip(state.pending.front().map(|message| message.body.len()))
            };
            let Some((socket, bytes)) = next else {
                return Ok(());
            };
            if !socket.can_send(bytes) {
                self.schedule_retry(socket);
                return Ok(());
            }
            let message = {
                let mut state = self.state.borrow_mut();
                let Some(message) = state.pending.pop_front() else {
                    return Ok(());
                };
                state.bytes -= message.body.len();
                message
            };
            message.release();
            socket.send(message.body)?;
        }
    }

    fn schedule_retry(self: &Rc<Self>, socket: Rc<dyn SessionSocket>) {
        let mut state = self.state.borrow_mut();
        if state.retry.is_none() && state.failure.is_none() {
            let session = Rc::clone(self);
            let deadline = Instant::now() + Duration::from_millis(10);
            state.retry = Some(spawn_local(async move {
                let ready = if let Some(wait) = socket.wait_writable() {
                    wait.await
                } else {
                    sleep_until(deadline).await;
                    true
                };
                session.state.borrow_mut().retry = None;
                if ready {
                    session.flush();
                }
            }));
        }
    }
}

pub struct MessageSessionAttachment {
    session: Rc<MessageSession>,
    socket: Rc<dyn SessionSocket>,
}

impl MessageSessionAttachment {
    pub fn receive(&self, body: String) {
        let session = &self.session;
        if !session
            .state
            .borrow()
            .socket
            .as_ref()
            .is_some_and(|socket| Rc::ptr_eq(socket, &self.socket))
        {
            return;
        }
        if !session.fits_frame(&body) {
            session.close(Some(Rc::new(MessageContinuityError(
                "Message exceeds frame budget",
            ))));
        } else if let Err(error) = (session.options.deliver)(body) {
            session.close(Some(error));
        }
    }

    pub fn disconnected(&self) {
        self.session.close(Some(Rc::new(MessageContinuityError(
            "Executor connection lost",
        ))));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use crate::message_queue_budget::{LaneQueueSnapshot, MessageQueueLimits};
    use crate::rpc_lane::BulkControlType;

    use super::*;

    #[derive(Default)]
    struct TestSocket {
        writable: Cell<bool>,
        sent: RefCell<Vec<String>>,
        fail_next_write: Cell<bool>,
    }

    impl SessionSocket for TestSocket {
        fn send(&self, body: String) -> Result<(), SessionError> {
            if self.fail_next_write.replace(false) {
                return Err(Rc::new(MessageContinuityError("write failed")));
            }
            self.sent.borrow_mut().push(body);
            Ok(())
        }

        fn close(&self) {}

        fn can_send(&self, _bytes: usize) -> bool {
            self.writable.get()
        }
    }

    fn session(
        budget: &Rc<MessageQueueBudget>,
        lane: RpcLane,
        writable: bool,
    ) -> (Rc<MessageSession>, Rc<TestSocket>) {
        let session = MessageSession::new(MessageSessionOptions {
            deliver: Rc::new(|_| Ok(())),
            failed: Rc::new(|_| {}),
            availability_changed: None,
            max_queued_bytes: None,
            max_queued_frames: None,
            max_frame_bytes: None,
            budget: Some(Rc::clone(budget)),
            lane,
        })
        .unwrap();
        let socket = Rc::new(TestSocket {
            writable: Cell::new(writable),
            ..Default::default()
        });
        assert!(session.attach(socket.clone()).is_ok());
        (session, socket)
    }

    #[tokio::test]
    async fn a_closed_session_does_not_dispatch_shared_capacity() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = Rc::new(MessageQueueBudget::new(MessageQueueLimits::default()));
                let (primary, _) = session(&budget, RpcLane::Primary, false);
                let calls = Rc::new(Cell::new(0));
                let listen = || -> Rc<dyn Fn()> {
                    let calls = calls.clone();
                    Rc::new(move || calls.set(calls.get() + 1))
                };
                let _subscription = primary.on_capacity(listen()).unwrap();
                budget.reserve(RpcLane::Bulk, 1).unwrap().release();
                tokio::task::yield_now().await;
                assert_eq!(
                    calls.get(),
                    1,
                    "an open session receives the shared notification"
                );

                budget.reserve(RpcLane::Bulk, 1).unwrap().release();
                primary.close(None);
                tokio::task::yield_now().await;
                assert_eq!(
                    calls.get(),
                    1,
                    "a queued notification cannot reach a closed session"
                );
                assert!(primary.on_capacity(listen()).is_none());
            })
            .await;
    }

    #[tokio::test]
    async fn queue_diagnostics_retain_pre_close_pressure_and_ages_without_retaining_payloads() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let now = Rc::new(Cell::new(100.0));
                let budget = Rc::new(MessageQueueBudget::with_clock(
                    MessageQueueLimits::default(),
                    {
                        let now = Rc::clone(&now);
                        move || now.get()
                    },
                ));
                let (primary, _) = session(&budget, RpcLane::Primary, false);
                let (bulk, _) = session(&budget, RpcLane::Bulk, false);
                assert!(primary.send("synthetic-primary".to_owned()).is_ok());
                now.set(120.0);
                assert!(bulk.send("synthetic-bulk".to_owned()).is_ok());
                now.set(150.0);
                let snapshot = MessageQueueSnapshot {
                    total: LaneQueueSnapshot {
                        bytes: 31,
                        messages: 2,
                        oldest_age_ms: 50,
                    },
                    primary: LaneQueueSnapshot {
                        bytes: 17,
                        messages: 1,
                        oldest_age_ms: 50,
                    },
                    bulk: LaneQueueSnapshot {
                        bytes: 14,
                        messages: 1,
                        oldest_age_ms: 30,
                    },
                };
                assert_eq!(primary.queue_snapshot(), Some(snapshot));
                primary.close(None);
                now.set(200.0);
                assert_eq!(primary.queue_snapshot(), Some(snapshot));
                assert_eq!(
                    bulk.queue_snapshot().unwrap().total,
                    LaneQueueSnapshot {
                        bytes: 14,
                        messages: 1,
                        oldest_age_ms: 80
                    }
                );
                bulk.close(None);
                assert_eq!(budget.snapshot(), MessageQueueSnapshot::default());
                assert!(
                    !serde_json::to_string(&primary.queue_snapshot())
                        .unwrap()
                        .contains("synthetic")
                );
            })
            .await;
    }

    #[tokio::test]
    async fn full_ordinary_queues_cannot_retire_primary_through_bulk_controls() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = Rc::new(MessageQueueBudget::new(MessageQueueLimits {
                    bytes: 1000,
                    messages: 8,
                    bulk_bytes: 600,
                    bulk_messages: 4,
                    control_bytes: 200,
                    control_messages: 2,
                }));
                let (primary, _) = session(&budget, RpcLane::Primary, false);
                let (bulk, _) = session(&budget, RpcLane::Bulk, false);
                assert!(bulk.send("b".repeat(600)).is_ok());
                assert!(!bulk.can_admit("b"));
                assert!(primary.send("p".repeat(200)).is_ok());
                assert!(!primary.can_admit("p"));
                let frame = BulkConnectionControl::new(
                    BulkControlType::Prepare,
                    "22222222-2222-4222-8222-222222222222".to_owned(),
                );
                assert!(!bulk.offer_bulk_control(&frame));
                assert!(primary.offer_bulk_control(&frame));
                assert!(primary.offer_bulk_control(&frame));
                assert!(!primary.offer_bulk_control(&frame));
                assert!(primary.connected());
                assert_eq!(budget.queued_messages(), 4);
                let notifications = Rc::new(Cell::new(0));
                let unsubscribe = primary.on_capacity(Rc::new({
                    let notifications = Rc::clone(&notifications);
                    move || notifications.set(notifications.get() + 1)
                }));
                bulk.close(None);
                tokio::task::yield_now().await;
                assert_eq!(notifications.get(), 1);
                assert!(primary.connected());
                assert!(primary.can_admit("p"));
                drop(unsubscribe);
                primary.close(None);
                assert_eq!(budget.queued_bytes(), 0);
                assert_eq!(budget.queued_messages(), 0);
                assert!(!primary.offer_bulk_control(&frame));
                assert_eq!(budget.queued_messages(), 0);
            })
            .await;
    }

    #[tokio::test]
    async fn bulk_control_frames_are_bounded_before_reserving_primary_capacity() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = Rc::new(MessageQueueBudget::new(MessageQueueLimits {
                    bytes: BULK_CONTROL_BYTES * 4,
                    control_bytes: BULK_CONTROL_BYTES * 2,
                    ..MessageQueueLimits::default()
                }));
                let (primary, socket) = session(&budget, RpcLane::Primary, false);
                let oversized = BulkConnectionControl::new(
                    BulkControlType::Prepare,
                    "x".repeat(BULK_CONTROL_BYTES),
                );
                assert!(budget.can_admit_control(serde_json::to_vec(&oversized).unwrap().len()));
                assert!(!primary.offer_bulk_control(&oversized));
                assert_eq!(budget.queued_messages(), 0);
                assert!(primary.connected());

                socket.writable.set(true);
                let control = BulkConnectionControl::new(
                    BulkControlType::Prepare,
                    "22222222-2222-4222-8222-222222222222".to_owned(),
                );
                assert!(primary.offer_bulk_control(&control));
                assert_eq!(socket.sent.borrow().len(), 1);
                primary.close(None);
            })
            .await;
    }

    #[tokio::test]
    async fn terminal_offers_stop_at_each_half_queue_limit_to_leave_room_for_rpc() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for (queued_frames, frame_bytes) in [(1, 50), (4, 1)] {
                    let observed = Rc::new(Observations::default());
                    let session = observed.session((Some(8), Some(100), Some(100)));
                    let socket = Rc::new(TestSocket::default());
                    let _attachment = session.attach(socket.clone()).unwrap();
                    for _ in 0..queued_frames {
                        session.send("x".repeat(frame_bytes)).unwrap();
                    }
                    assert_eq!(session.queued_frames(), queued_frames);
                    socket.writable.set(true);
                    assert!(session.can_admit("t"));
                    assert!(
                        !session.try_send("t".into()),
                        "{queued_frames}/{frame_bytes}"
                    );
                    assert_eq!(session.queued_frames(), queued_frames);
                    assert!(socket.sent.borrow().is_empty());
                    session.send("rpc".into()).unwrap();
                    assert_eq!(session.queued_frames(), 0);
                    assert_eq!(session.queued_bytes(), 0);
                    assert_eq!(socket.sent.borrow().last().unwrap(), "rpc");
                    assert!(session.connected());
                    session.close(None);
                }
            })
            .await;
    }

    /// Counts a frame as buffered once handed over, as a socket whose writer
    /// runs on another task does, and refuses more at `limit`.
    #[derive(Default)]
    struct BufferingSocket {
        limit: Cell<usize>,
        sent: RefCell<Vec<String>>,
    }

    impl SessionSocket for BufferingSocket {
        fn send(&self, body: String) -> Result<(), SessionError> {
            self.sent.borrow_mut().push(body);
            Ok(())
        }

        fn close(&self) {}

        fn can_send(&self, _bytes: usize) -> bool {
            self.sent.borrow().len() < self.limit.get()
        }
    }

    #[tokio::test]
    async fn a_split_terminal_message_is_admitted_whole_or_not_at_all() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let observed = Rc::new(Observations::default());
                let session = observed.session((Some(8), Some(100), Some(100)));
                let socket = Rc::new(BufferingSocket {
                    limit: Cell::new(1),
                    ..Default::default()
                });
                let _attachment = session.attach(socket.clone()).unwrap();
                let frames = |count: usize, bytes: usize| -> Vec<String> {
                    (0..count)
                        .map(|index| format!("{index}{}", "x".repeat(bytes - 1)))
                        .collect()
                };
                assert!(!session.try_send_batch(frames(5, 1)));
                assert!(!session.try_send_batch(frames(3, 20)));
                assert!(socket.sent.borrow().is_empty());
                assert_eq!(session.queued_frames(), 0);

                let message = frames(4, 10);
                assert!(session.try_send_batch(message.clone()));
                assert_eq!(*socket.sent.borrow(), message[..1]);
                assert_eq!(session.queued_frames(), 3);
                assert!(!session.try_send("later".into()));
                socket.limit.set(usize::MAX);
                while session.queued_frames() > 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                assert_eq!(*socket.sent.borrow(), message);
                assert!(session.connected());
                assert!(observed.failed.borrow().is_empty());
                session.close(None);
            })
            .await;
    }

    #[tokio::test]
    async fn terminal_offers_refuse_aggregate_pressure_without_retiring_primary() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = Rc::new(MessageQueueBudget::new(MessageQueueLimits {
                    bytes: 1000,
                    messages: 8,
                    bulk_bytes: 800,
                    bulk_messages: 4,
                    control_bytes: 200,
                    control_messages: 2,
                }));
                let (primary, socket) = session(&budget, RpcLane::Primary, true);
                let hold = budget.reserve(RpcLane::Bulk, 800).unwrap();
                assert!(!primary.try_send("terminal output".to_owned()));
                assert!(primary.connected());
                hold.release();
                assert!(primary.try_send("terminal output".to_owned()));
                assert_eq!(*socket.sent.borrow(), ["terminal output"]);
                primary.close(None);
            })
            .await;
    }

    /// Writable from its third capacity check on, as a socket that was blocked comes back.
    #[derive(Default)]
    struct ReturningSocket {
        checks: Cell<usize>,
        sent: RefCell<Vec<(String, Instant)>>,
    }

    impl SessionSocket for ReturningSocket {
        fn send(&self, body: String) -> Result<(), SessionError> {
            self.sent.borrow_mut().push((body, Instant::now()));
            Ok(())
        }

        fn close(&self) {}

        fn can_send(&self, _bytes: usize) -> bool {
            let checks = self.checks.get() + 1;
            self.checks.set(checks);
            checks >= 3
        }
    }

    #[tokio::test(start_paused = true)]
    async fn defers_backpressured_frames_then_flushes_once_in_socket_order() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = Rc::new(MessageQueueBudget::default());
                let session = MessageSession::new(MessageSessionOptions {
                    deliver: Rc::new(|_| Ok(())),
                    failed: Rc::new(|_| {}),
                    availability_changed: None,
                    max_queued_bytes: None,
                    max_queued_frames: None,
                    max_frame_bytes: None,
                    budget: Some(Rc::clone(&budget)),
                    lane: RpcLane::Primary,
                })
                .unwrap();
                let socket = Rc::new(ReturningSocket::default());
                assert!(session.attach(socket.clone()).is_ok());
                let started = Instant::now();
                session.send("first".to_owned()).unwrap();
                session.send("second".to_owned()).unwrap();
                assert_eq!(session.queued_frames(), 2);
                assert_eq!(session.queued_bytes(), 11);
                assert!(socket.sent.borrow().is_empty());
                // Only the retry makes the third check, and it comes after its delay.
                tokio::time::advance(Duration::from_millis(9)).await;
                tokio::task::yield_now().await;
                assert!(
                    socket.sent.borrow().is_empty(),
                    "the retry waits for its delay"
                );
                tokio::time::advance(Duration::from_millis(2)).await;
                tokio::task::yield_now().await;
                {
                    let sent = socket.sent.borrow();
                    assert_eq!(
                        sent.iter()
                            .map(|(body, _)| body.as_str())
                            .collect::<Vec<_>>(),
                        ["first", "second"]
                    );
                    assert!(sent[0].1 >= started + Duration::from_millis(10));
                }
                assert_eq!(session.queued_frames(), 0);
                assert_eq!(session.queued_bytes(), 0);
                assert_eq!(budget.queued_bytes(), 0);
                session.close(None);
            })
            .await;
    }

    #[derive(Default)]
    struct Observations {
        delivered: RefCell<Vec<String>>,
        failed: RefCell<Vec<String>>,
        reject_inbound: Cell<bool>,
    }

    impl Observations {
        fn session(
            self: &Rc<Self>,
            limits: (Option<usize>, Option<usize>, Option<usize>),
        ) -> Rc<MessageSession> {
            let (max_queued_frames, max_queued_bytes, max_frame_bytes) = limits;
            MessageSession::new(MessageSessionOptions {
                deliver: Rc::new({
                    let observed = self.clone();
                    move |body| {
                        if observed.reject_inbound.get() {
                            return Err(Rc::new(MessageContinuityError("invalid payload")));
                        }
                        observed.delivered.borrow_mut().push(body);
                        Ok(())
                    }
                }),
                failed: Rc::new({
                    let observed = self.clone();
                    move |error| observed.failed.borrow_mut().push(error.to_string())
                }),
                max_queued_frames,
                max_queued_bytes,
                max_frame_bytes,
                availability_changed: None,
                budget: None,
                lane: RpcLane::Primary,
            })
            .unwrap()
        }
    }

    #[test]
    fn writable_socket_delivers_in_order_without_retaining_sent_messages() {
        let observed = Rc::new(Observations::default());
        let peer = observed.session((None, None, None));
        let socket = Rc::new(TestSocket {
            writable: Cell::new(true),
            ..Default::default()
        });
        let attachment = peer.attach(socket.clone()).unwrap();
        peer.send("first".into()).unwrap();
        peer.send("second".into()).unwrap();
        attachment.receive("reply".into());
        assert_eq!(*socket.sent.borrow(), ["first", "second"]);
        assert_eq!(*observed.delivered.borrow(), ["reply"]);
        assert_eq!((peer.queued_frames(), peer.queued_bytes()), (0, 0));
        peer.close(None);
    }

    #[tokio::test(start_paused = true)]
    async fn producer_offers_preserve_the_rest_of_the_queue_for_rpc() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let observed = Rc::new(Observations::default());
                let peer = observed.session((None, Some(64), None));
                let socket = Rc::new(TestSocket::default());
                let _connection = peer.attach(socket.clone()).unwrap();
                assert!(peer.offer("producer-1".into()));
                assert!(!peer.offer("producer-2".into()));
                peer.send("rpc-reply".into()).unwrap();
                assert_eq!(peer.queued_frames(), 2);
                assert!(!peer.try_send("terminal output".repeat(2)));
                socket.writable.set(true);
                tokio::time::advance(Duration::from_millis(30)).await;
                tokio::task::yield_now().await;
                let last = format!("producer-2:{}", "x".repeat(30));
                assert!(peer.offer(last.clone()));
                assert_eq!(
                    *socket.sent.borrow(),
                    ["producer-1".to_owned(), "rpc-reply".to_owned(), last]
                );
                assert_eq!(peer.queued_bytes(), 0);
                assert!(observed.failed.borrow().is_empty());
                peer.close(None);
                assert!(!peer.offer("late".into()));
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn large_queues_keep_their_capped_share_for_small_offers_and_sends() {
        tokio::task::LocalSet::new()
            .run_until(async {
                // Queue limit and a backlog under the uncapped share. An offer gets a quarter of
                // the queue up to 4 MiB; a terminal send gets half up to 2 MiB.
                for (limit, backlog, terminal) in [
                    (64 * 1024, 9_000, false),
                    (8 * 1024 * 1024, 1_200_000, false),
                    (16 * 1024, 5_000, true),
                    (4 * 1024 * 1024, 1_500_000, true),
                ] {
                    let observed = Rc::new(Observations::default());
                    let peer = observed.session((None, Some(limit), Some(limit)));
                    let socket = Rc::new(TestSocket::default());
                    let _connection = peer.attach(socket.clone()).unwrap();
                    peer.send("x".repeat(backlog)).unwrap();
                    assert_eq!(peer.queued_frames(), 1);
                    // The backlog is still queued when the socket turns writable, before the retry.
                    socket.writable.set(true);
                    if terminal {
                        assert!(peer.try_send("t".into()), "{limit}");
                    } else {
                        assert!(peer.offer("t".into()), "{limit}");
                    }
                    assert!(observed.failed.borrow().is_empty());
                    peer.close(None);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn producer_offers_respect_the_exact_byte_and_frame_shares_independently() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for (frames, bytes, size) in [(16, 64, 8), (8, 128, 1)] {
                    let observed = Rc::new(Observations::default());
                    let peer = observed.session((Some(frames), Some(bytes), None));
                    let _connection = peer.attach(Rc::new(TestSocket::default())).unwrap();
                    assert!(peer.offer("x".repeat(size)));
                    assert!(peer.offer("y".repeat(size)), "{frames}/{bytes}");
                    assert!(!peer.offer("z".into()), "{frames}/{bytes}");
                    assert_eq!(peer.queued_frames(), 2);
                    assert!(peer.can_admit("rpc"));
                    peer.close(None);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn terminal_offers_admit_a_frame_that_reaches_the_half_queue_limit_exactly() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let observed = Rc::new(Observations::default());
                let peer = observed.session((Some(8), Some(100), Some(100)));
                let socket = Rc::new(TestSocket::default());
                let _connection = peer.attach(socket.clone()).unwrap();
                peer.send("x".repeat(49)).unwrap();
                socket.writable.set(true);
                assert!(
                    peer.try_send("t".into()),
                    "49 queued bytes and one more fill the half"
                );
                socket.writable.set(false);
                peer.send("x".repeat(50)).unwrap();
                socket.writable.set(true);
                assert!(
                    !peer.try_send("t".into()),
                    "one byte beyond the half stays for RPC traffic"
                );
                assert_eq!(peer.queued_bytes(), 50);
                assert!(peer.connected());
                assert!(observed.failed.borrow().is_empty());
                peer.close(None);
            })
            .await;
    }

    /// Reports a lost connection while `send` still returns `Ok`, as the session socket
    /// frames do when the encrypted socket rejects the write.
    struct LosingSocket {
        connection: RefCell<Option<Rc<MessageSessionAttachment>>>,
    }

    impl SessionSocket for LosingSocket {
        fn send(&self, _: String) -> Result<(), SessionError> {
            self.connection.borrow().as_ref().unwrap().disconnected();
            Ok(())
        }

        fn close(&self) {}
    }

    #[tokio::test]
    async fn offers_report_failure_when_the_connection_is_lost_during_their_write() {
        tokio::task::LocalSet::new()
            .run_until(async {
                // A budget-keeping primary session with no socket attached yet.
                let fresh = |budget: &Rc<MessageQueueBudget>| {
                    MessageSession::new(MessageSessionOptions {
                        deliver: Rc::new(|_| Ok(())),
                        failed: Rc::new(|_| {}),
                        availability_changed: None,
                        max_queued_bytes: None,
                        max_queued_frames: None,
                        max_frame_bytes: None,
                        budget: Some(Rc::clone(budget)),
                        lane: RpcLane::Primary,
                    })
                    .unwrap()
                };
                for try_send in [false, true] {
                    let budget = Rc::new(MessageQueueBudget::default());
                    let peer = fresh(&budget);
                    let socket = Rc::new(LosingSocket {
                        connection: RefCell::default(),
                    });
                    let connection = peer.attach(socket.clone()).unwrap();
                    *socket.connection.borrow_mut() = Some(Rc::new(connection));
                    let offered = if try_send {
                        peer.try_send("terminal output".to_owned())
                    } else {
                        peer.offer("producer".to_owned())
                    };
                    assert!(!offered, "try_send: {try_send}");
                    assert!(!peer.connected(), "try_send: {try_send}");
                    assert_eq!((peer.queued_frames(), peer.queued_bytes()), (0, 0));
                    assert_eq!(budget.queued_bytes(), 0);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn bulk_controls_stop_exactly_at_their_frame_and_session_limits() {
        tokio::task::LocalSet::new()
            .run_until(async {
                // A control frame of a chosen serialized size.
                let control_of = |bytes: usize| {
                    let empty = BulkConnectionControl::new(BulkControlType::Prepare, String::new());
                    let overhead = serde_json::to_vec(&empty).unwrap().len();
                    BulkConnectionControl::new(
                        BulkControlType::Prepare,
                        "x".repeat(bytes - overhead),
                    )
                };

                // The frame limit itself passes; one byte more is refused before any reservation.
                let budget = Rc::new(MessageQueueBudget::new(MessageQueueLimits {
                    bytes: BULK_CONTROL_BYTES * 4,
                    control_bytes: BULK_CONTROL_BYTES * 2,
                    ..MessageQueueLimits::default()
                }));
                let (primary, socket) = session(&budget, RpcLane::Primary, true);
                assert!(
                    primary.offer_bulk_control(&control_of(BULK_CONTROL_BYTES)),
                    "a frame of exactly the limit passes"
                );
                assert!(!primary.offer_bulk_control(&control_of(BULK_CONTROL_BYTES + 1)));
                assert_eq!(socket.sent.borrow().len(), 1, "only the fitting frame left");
                assert_eq!(
                    budget.queued_messages(),
                    0,
                    "nothing was reserved for the refusal"
                );
                assert!(primary.connected());

                // Queued bytes and the control may fill the session exactly.
                for (queued, frames, control_bytes, accepted) in
                    [(40, 1, 60, true), (40, 1, 61, false), (20, 2, 40, false)]
                {
                    let budget = Rc::new(MessageQueueBudget::default());
                    let peer = MessageSession::new(MessageSessionOptions {
                        deliver: Rc::new(|_| Ok(())),
                        failed: Rc::new(|_| {}),
                        availability_changed: None,
                        max_queued_bytes: Some(100),
                        max_queued_frames: Some(2),
                        max_frame_bytes: None,
                        budget: Some(Rc::clone(&budget)),
                        lane: RpcLane::Primary,
                    })
                    .unwrap();
                    let _connection = peer.attach(Rc::new(TestSocket::default())).unwrap();
                    for _ in 0..frames {
                        peer.send("x".repeat(queued / frames)).unwrap();
                    }
                    assert_eq!(peer.queued_bytes(), queued);
                    assert_eq!(
                        peer.offer_bulk_control(&control_of(control_bytes)),
                        accepted,
                        "{queued} queued bytes, {frames} frames, {control_bytes} control bytes"
                    );
                    assert_eq!(budget.queued_messages(), frames + usize::from(accepted));
                    assert_eq!(
                        peer.queued_bytes(),
                        queued + if accepted { control_bytes } else { 0 }
                    );
                    assert!(peer.connected());
                    peer.close(None);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn disconnect_clears_the_queue_once_and_never_accepts_a_replacement_socket() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let observed = Rc::new(Observations::default());
                let peer = observed.session((None, None, None));
                let connection = peer.attach(Rc::new(TestSocket::default())).unwrap();
                peer.send("unsent".into()).unwrap();
                connection.disconnected();
                connection.receive("late".into());
                assert!(!peer.connected());
                assert_eq!(peer.queued_bytes(), 0);
                assert!(observed.delivered.borrow().is_empty());
                assert_eq!(
                    peer.send("retry".into()).unwrap_err().to_string(),
                    "Executor connection lost"
                );
                let error = peer.attach(Rc::new(TestSocket::default())).err().unwrap();
                assert_eq!(error.to_string(), "Executor connection lost");
                connection.disconnected();
                assert_eq!(*observed.failed.borrow(), ["Executor connection lost"]);
            })
            .await;
    }

    #[tokio::test]
    async fn exhausted_frame_and_queue_limits_retire_the_session() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for limits in [
                    (Some(1), None, None),
                    (None, Some(5), None),
                    (None, None, Some(5)),
                ] {
                    let observed = Rc::new(Observations::default());
                    let peer = observed.session(limits);
                    let _connection = peer.attach(Rc::new(TestSocket::default())).unwrap();
                    if limits.0.is_some() {
                        peer.send("first".into()).unwrap();
                    }
                    assert!(!peer.can_admit("second"));
                    let error = peer.send("second".into()).unwrap_err();
                    assert!(error.to_string().contains("budget exhausted"));
                    assert_eq!(observed.failed.borrow().len(), 1);
                    assert_eq!(peer.queued_frames(), 0);
                    assert!(!peer.connected());
                }
            })
            .await;
    }

    #[tokio::test]
    async fn a_write_failure_retires_the_session_and_clears_its_pending_queue() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let observed = Rc::new(Observations::default());
                let peer = observed.session((None, None, None));
                let socket = Rc::new(TestSocket::default());
                let _connection = peer.attach(socket.clone()).unwrap();
                peer.send("queued".into()).unwrap();
                socket.writable.set(true);
                socket.fail_next_write.set(true);
                assert_eq!(
                    peer.send("first write".into()).unwrap_err().to_string(),
                    "write failed"
                );
                assert!(!peer.connected());
                assert_eq!(peer.queued_frames(), 0);
                assert!(socket.sent.borrow().is_empty());
                assert_eq!(*observed.failed.borrow(), ["write failed"]);
            })
            .await;
    }

    #[test]
    fn inbound_frame_size_and_receiver_errors_both_retire_the_session() {
        for (body, reason) in [
            ("oversized", "Message exceeds frame budget"),
            ("valid", "invalid payload"),
        ] {
            let observed = Rc::new(Observations::default());
            observed.reject_inbound.set(true);
            let peer = observed.session((None, None, Some(5)));
            let socket = Rc::new(TestSocket::default());
            let connection = peer.attach(socket).unwrap();
            connection.receive(body.into());
            assert!(!peer.connected());
            assert_eq!(*observed.failed.borrow(), [reason]);
        }
    }
}
