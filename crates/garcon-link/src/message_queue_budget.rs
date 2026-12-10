//! The outbound message queue budget shared by the primary and bulk lanes.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use garcon_js::{math_round, performance_now_ms};
use serde::Serialize;
use tokio::task::spawn_local;

use crate::limits::{
    BULK_CONTROL_RESERVE_BYTES, BULK_CONTROL_RESERVE_MESSAGES, BULK_QUEUE_BYTES,
    BULK_QUEUE_MESSAGES, RPC_QUEUE_BYTES, RPC_QUEUE_MESSAGES,
};
use crate::rpc_lane::RpcLane;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageQueueLimits {
    pub bytes: usize,
    pub messages: usize,
    pub bulk_bytes: usize,
    pub bulk_messages: usize,
    pub control_bytes: usize,
    pub control_messages: usize,
}

impl Default for MessageQueueLimits {
    fn default() -> Self {
        Self {
            bytes: RPC_QUEUE_BYTES,
            messages: RPC_QUEUE_MESSAGES,
            bulk_bytes: BULK_QUEUE_BYTES,
            bulk_messages: BULK_QUEUE_MESSAGES,
            control_bytes: BULK_CONTROL_RESERVE_BYTES,
            control_messages: BULK_CONTROL_RESERVE_MESSAGES,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneQueueSnapshot {
    pub bytes: usize,
    pub messages: usize,
    pub oldest_age_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct MessageQueueSnapshot {
    pub total: LaneQueueSnapshot,
    pub primary: LaneQueueSnapshot,
    pub bulk: LaneQueueSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QueueBudgetExhausted {
    #[error("Message queue budget exhausted")]
    Message,
    #[error("Control queue budget exhausted")]
    Control,
}

#[derive(Default)]
struct Queued {
    bytes: usize,
    entries: BTreeMap<u64, f64>,
}

impl Queued {
    fn snapshot(&self, now: f64) -> LaneQueueSnapshot {
        LaneQueueSnapshot {
            bytes: self.bytes,
            messages: self.entries.len(),
            oldest_age_ms: self
                .entries
                .first_key_value()
                .map_or(0, |(_, at)| math_round(now - at).max(0.0) as u64),
        }
    }
}

type CapacityListener = Rc<dyn Fn()>;

#[derive(Default)]
struct State {
    primary: Queued,
    bulk: Queued,
    control_bytes: usize,
    control_messages: usize,
    notifying: bool,
    next_id: u64,
    listeners: Rc<ListenerSet<dyn Fn()>>,
}

impl State {
    fn lane(&mut self, lane: RpcLane) -> &mut Queued {
        match lane {
            RpcLane::Primary => &mut self.primary,
            RpcLane::Bulk => &mut self.bulk,
        }
    }

    fn queued_bytes(&self) -> usize {
        self.primary.bytes + self.bulk.bytes
    }

    fn queued_messages(&self) -> usize {
        self.primary.entries.len() + self.bulk.entries.len()
    }

    fn allocate_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

pub struct MessageQueueBudget {
    limits: MessageQueueLimits,
    state: Rc<RefCell<State>>,
    now: Rc<dyn Fn() -> f64>,
}

impl Default for MessageQueueBudget {
    fn default() -> Self {
        Self::new(MessageQueueLimits::default())
    }
}

impl MessageQueueBudget {
    pub fn new(limits: MessageQueueLimits) -> Self {
        Self::with_clock(limits, performance_now_ms)
    }

    pub fn with_clock(limits: MessageQueueLimits, now: impl Fn() -> f64 + 'static) -> Self {
        Self {
            limits,
            state: Rc::default(),
            now: Rc::new(now),
        }
    }

    pub fn queued_bytes(&self) -> usize {
        self.state.borrow().queued_bytes()
    }

    pub fn queued_messages(&self) -> usize {
        self.state.borrow().queued_messages()
    }

    pub fn snapshot(&self) -> MessageQueueSnapshot {
        let now = (self.now)();
        let state = self.state.borrow();
        let primary = state.primary.snapshot(now);
        let bulk = state.bulk.snapshot(now);
        MessageQueueSnapshot {
            total: LaneQueueSnapshot {
                bytes: state.queued_bytes(),
                messages: state.queued_messages(),
                oldest_age_ms: primary.oldest_age_ms.max(bulk.oldest_age_ms),
            },
            primary,
            bulk,
        }
    }

    pub fn can_admit(&self, lane: RpcLane, bytes: usize) -> bool {
        self.can_admit_batch(lane, bytes, 1)
    }

    /// Whether `count` messages totalling `bytes` fit together.
    pub fn can_admit_batch(&self, lane: RpcLane, bytes: usize, count: usize) -> bool {
        let state = self.state.borrow();
        self.limits
            .bytes
            .checked_sub(self.limits.control_bytes)
            .is_some_and(|limit| state.queued_bytes().saturating_add(bytes) <= limit)
            && state.queued_messages().saturating_add(count)
                <= self
                    .limits
                    .messages
                    .saturating_sub(self.limits.control_messages)
            && (lane == RpcLane::Primary
                || state.bulk.bytes.saturating_add(bytes) <= self.limits.bulk_bytes
                    && state.bulk.entries.len().saturating_add(count) <= self.limits.bulk_messages)
    }

    pub fn can_admit_control(&self, bytes: usize) -> bool {
        let state = self.state.borrow();
        state.queued_bytes().saturating_add(bytes) <= self.limits.bytes
            && state.queued_messages() < self.limits.messages
            && state.control_bytes.saturating_add(bytes) <= self.limits.control_bytes
            && state.control_messages < self.limits.control_messages
    }

    pub fn reserve(
        &self,
        lane: RpcLane,
        bytes: usize,
    ) -> Result<MessageQueueReservation, QueueBudgetExhausted> {
        if !self.can_admit(lane, bytes) {
            return Err(QueueBudgetExhausted::Message);
        }
        Ok(self.reserve_queued(lane, bytes, false))
    }

    pub fn reserve_control(
        &self,
        bytes: usize,
    ) -> Result<MessageQueueReservation, QueueBudgetExhausted> {
        if !self.can_admit_control(bytes) {
            return Err(QueueBudgetExhausted::Control);
        }
        Ok(self.reserve_queued(RpcLane::Primary, bytes, true))
    }

    pub fn on_capacity(&self, listener: CapacityListener) -> Subscription {
        self.state.borrow().listeners.subscribe_unique(listener)
    }

    fn reserve_queued(
        &self,
        lane: RpcLane,
        bytes: usize,
        control: bool,
    ) -> MessageQueueReservation {
        let at = (self.now)();
        let mut state = self.state.borrow_mut();
        let id = state.allocate_id();
        let queued = state.lane(lane);
        queued.entries.insert(id, at);
        queued.bytes += bytes;
        if control {
            state.control_bytes += bytes;
            state.control_messages += 1;
        }
        MessageQueueReservation {
            state: Rc::clone(&self.state),
            released: Cell::new(false),
            id,
            lane,
            bytes,
            control,
        }
    }
}

pub struct MessageQueueReservation {
    state: Rc<RefCell<State>>,
    released: Cell<bool>,
    id: u64,
    lane: RpcLane,
    bytes: usize,
    control: bool,
}

impl MessageQueueReservation {
    pub fn release(&self) {
        if self.released.replace(true) {
            return;
        }
        let mut state = self.state.borrow_mut();
        let queued = state.lane(self.lane);
        queued.entries.remove(&self.id);
        queued.bytes -= self.bytes;
        if self.control {
            state.control_bytes -= self.bytes;
            state.control_messages -= 1;
        }
        if !state.notifying {
            state.notifying = true;
            let state = Rc::clone(&self.state);
            spawn_local(async move { notify_capacity(&state) });
        }
    }
}

fn notify_capacity(state: &RefCell<State>) {
    let listeners = {
        let mut state = state.borrow_mut();
        state.notifying = false;
        state.listeners.clone()
    };
    for listener in listeners.iter_live() {
        listener();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_exact_bulk_frame_limit_still_leaves_primary_capacity() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = MessageQueueBudget::new(MessageQueueLimits {
                    bytes: 100,
                    messages: 8,
                    bulk_bytes: 50,
                    bulk_messages: 2,
                    control_bytes: 10,
                    control_messages: 1,
                });
                let bulk = [
                    budget.reserve(RpcLane::Bulk, 1).unwrap(),
                    budget.reserve(RpcLane::Bulk, 1).unwrap(),
                ];
                assert!(budget.reserve(RpcLane::Bulk, 1).is_err());
                let primary = budget.reserve(RpcLane::Primary, 1).unwrap();
                bulk[0].release();
                let next = budget.reserve(RpcLane::Bulk, 1).unwrap();
                bulk[1].release();
                next.release();
                primary.release();
            })
            .await;
    }

    #[tokio::test]
    async fn a_batch_is_admitted_only_when_every_message_fits() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = MessageQueueBudget::new(MessageQueueLimits {
                    bytes: 100,
                    messages: 8,
                    bulk_bytes: 50,
                    bulk_messages: 3,
                    control_bytes: 10,
                    control_messages: 1,
                });
                let queued = budget.reserve(RpcLane::Primary, 10).unwrap();
                assert!(budget.can_admit_batch(RpcLane::Primary, 80, 6));
                assert!(!budget.can_admit_batch(RpcLane::Primary, 81, 6));
                assert!(!budget.can_admit_batch(RpcLane::Primary, 80, 7));
                assert!(budget.can_admit_batch(RpcLane::Bulk, 50, 3));
                assert!(!budget.can_admit_batch(RpcLane::Bulk, 51, 3));
                assert!(!budget.can_admit_batch(RpcLane::Bulk, 50, 4));
                queued.release();
            })
            .await;
    }

    #[tokio::test]
    async fn releasing_controls_restores_the_entire_control_reserve_once() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = MessageQueueBudget::new(MessageQueueLimits {
                    bytes: 1000,
                    messages: 8,
                    bulk_bytes: 600,
                    bulk_messages: 4,
                    control_bytes: 200,
                    control_messages: 1,
                });
                let ordinary = budget.reserve(RpcLane::Primary, 800).unwrap();
                for _ in 0..3 {
                    let control = budget.reserve_control(200).unwrap();
                    assert!(!budget.can_admit_control(1));
                    control.release();
                    control.release();
                    assert!(budget.can_admit_control(200));
                    assert!(!budget.can_admit_control(201));
                }
                assert_eq!(budget.queued_bytes(), 800);
                assert_eq!(budget.queued_messages(), 1);
                ordinary.release();
            })
            .await;
    }

    #[tokio::test]
    async fn ordinary_capacity_leaves_room_for_controls_and_notifies_once_per_turn() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = MessageQueueBudget::new(MessageQueueLimits {
                    bytes: 1000,
                    messages: 8,
                    bulk_bytes: 600,
                    bulk_messages: 4,
                    control_bytes: 200,
                    control_messages: 2,
                });
                let bulk = budget.reserve(RpcLane::Bulk, 600).unwrap();
                let primary = budget.reserve(RpcLane::Primary, 200).unwrap();
                assert!(!budget.can_admit(RpcLane::Bulk, 1));
                assert!(!budget.can_admit(RpcLane::Primary, 1));
                let controls = [
                    budget.reserve_control(100).unwrap(),
                    budget.reserve_control(100).unwrap(),
                ];
                assert!(!budget.can_admit_control(0));
                assert_eq!(budget.queued_messages(), 4);
                let notified = Rc::new(Cell::new(0));
                let unsubscribe = budget.on_capacity(Rc::new({
                    let notified = Rc::clone(&notified);
                    move || notified.set(notified.get() + 1)
                }));
                bulk.release();
                bulk.release();
                primary.release();
                assert_eq!(notified.get(), 0);
                tokio::task::yield_now().await;
                assert_eq!(notified.get(), 1);
                assert!(budget.can_admit(RpcLane::Primary, 1));
                drop(unsubscribe);
                for control in controls {
                    control.release();
                }
                assert_eq!(budget.snapshot(), MessageQueueSnapshot::default());
            })
            .await;
    }

    #[tokio::test]
    async fn controls_keep_their_reserves_and_ordinary_traffic_cannot_take_them() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let budget = MessageQueueBudget::new(MessageQueueLimits {
                    bytes: 1000,
                    messages: 4,
                    control_bytes: 40,
                    control_messages: 2,
                    ..MessageQueueLimits::default()
                });
                let controls = [
                    budget.reserve_control(20).unwrap(),
                    budget.reserve_control(20).unwrap(),
                ];
                assert_eq!((budget.queued_bytes(), budget.queued_messages()), (40, 2));
                // Each control reserve alone has room; only both together admit a control.
                assert!(!budget.can_admit_control(1), "control bytes are full");
                assert!(!budget.can_admit_control(0), "control messages are full");
                controls[0].release();
                assert!(budget.can_admit_control(20));
                assert!(!budget.can_admit_control(21));
                let replacement = budget.reserve_control(20).unwrap();
                assert!(!budget.can_admit_control(0), "control messages are full");
                // Controls queue as messages, so a full control reserve leaves ordinary traffic
                // without a slot until the limit's last two messages are free for it.
                assert!(!budget.can_admit(RpcLane::Primary, 10));
                assert!(!budget.can_admit(RpcLane::Bulk, 10));
                controls[1].release();
                replacement.release();
                assert_eq!(budget.snapshot(), MessageQueueSnapshot::default());

                // Ordinary traffic stops two messages short of the limit, where the reserve
                // for controls starts, whether or not a control is queued.
                let first = budget.reserve(RpcLane::Primary, 10).unwrap();
                let second = budget.reserve(RpcLane::Bulk, 10).unwrap();
                assert!(!budget.can_admit(RpcLane::Primary, 10));
                assert!(!budget.can_admit(RpcLane::Bulk, 10));
                let Err(full) = budget.reserve(RpcLane::Primary, 10) else {
                    panic!("an ordinary message took a place kept for controls");
                };
                assert!(budget.reserve(RpcLane::Bulk, 10).is_err());
                assert_eq!(
                    (budget.queued_bytes(), budget.queued_messages()),
                    (20, 2),
                    "{full}"
                );
                // The controls' reserve is still theirs beside a full ordinary queue.
                let control = budget.reserve_control(20).unwrap();
                assert!(budget.can_admit_control(20));
                control.release();
                first.release();
                second.release();
                assert_eq!(budget.snapshot(), MessageQueueSnapshot::default());
            })
            .await;
    }

    #[tokio::test]
    async fn queue_snapshot_ages_the_oldest_reservation_per_lane() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let now = Rc::new(Cell::new(100.0));
                let budget = MessageQueueBudget::with_clock(MessageQueueLimits::default(), {
                    let now = Rc::clone(&now);
                    move || now.get()
                });
                let first = budget.reserve(RpcLane::Primary, 17).unwrap();
                now.set(120.0);
                let second = budget.reserve(RpcLane::Bulk, 14).unwrap();
                now.set(150.0);
                let snapshot = budget.snapshot();
                assert_eq!(
                    snapshot.total,
                    LaneQueueSnapshot {
                        bytes: 31,
                        messages: 2,
                        oldest_age_ms: 50
                    }
                );
                assert_eq!(snapshot.primary.oldest_age_ms, 50);
                assert_eq!(snapshot.bulk.oldest_age_ms, 30);
                first.release();
                now.set(200.0);
                assert_eq!(
                    budget.snapshot().total,
                    LaneQueueSnapshot {
                        bytes: 14,
                        messages: 1,
                        oldest_age_ms: 80
                    }
                );
                second.release();
                assert_eq!(budget.snapshot(), MessageQueueSnapshot::default());
            })
            .await;
    }
}
