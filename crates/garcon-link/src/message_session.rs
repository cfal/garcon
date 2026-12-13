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
pub trait SessionFaults {
    fn intercepts_send(&self, _session: &MessageSession, _body: &str) -> bool {
        false
    }

    fn refuses_admission(&self, _session: &MessageSession, _body: &str) -> bool {
        false
    }
}

pub trait SessionSocket {
    fn send(&self, encoded: String) -> Result<(), SessionError>;
    fn close(&self);
    fn can_send(&self, _bytes: usize) -> bool {
        true
    }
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
    #[cfg(any(test, feature = "test-support"))]
    pub faults: Option<Rc<dyn SessionFaults>>,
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
        if self
            .options
            .faults
            .as_ref()
            .is_some_and(|faults| faults.refuses_admission(self, body))
        {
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

    pub fn try_send_batch(self: &Rc<Self>, frames: Vec<String>) -> bool {
        let Some(first) = frames.first() else {
            return false;
        };
        let Some(socket) = self.state.borrow().socket.clone() else {
            return false;
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(faults) = &self.options.faults
            && frames
                .iter()
                .any(|frame| faults.refuses_admission(self, frame))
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
        if let Some(faults) = &self.options.faults
            && self.failure().is_none()
            && faults.intercepts_send(self, &body)
        {
            return Ok(());
        }
        self.send_frame(body)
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
mod tests;
