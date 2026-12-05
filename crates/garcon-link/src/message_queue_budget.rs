//! Ports `legacy/server/remote/transport/message-queue-budget.ts`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use garcon_js::math_round;
use serde::Serialize;
use tokio::sync::watch;
use tokio::time::Instant;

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

#[derive(Default)]
struct State {
    primary: Queued,
    bulk: Queued,
    control_bytes: usize,
    control_messages: usize,
    next_id: u64,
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

struct SharedBudget {
    state: Mutex<State>,
    capacity: watch::Sender<()>,
}

impl SharedBudget {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct MessageQueueBudget {
    limits: MessageQueueLimits,
    shared: Arc<SharedBudget>,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
}

pub struct CapacityChanges(watch::Receiver<()>);

impl CapacityChanges {
    pub async fn changed(&mut self) -> bool {
        self.0.changed().await.is_ok()
    }
}

impl Default for MessageQueueBudget {
    fn default() -> Self {
        Self::new(MessageQueueLimits::default())
    }
}

impl MessageQueueBudget {
    pub fn new(limits: MessageQueueLimits) -> Self {
        let origin = Instant::now();
        Self::with_clock(limits, move || origin.elapsed().as_secs_f64() * 1000.0)
    }

    pub fn with_clock(
        limits: MessageQueueLimits,
        now: impl Fn() -> f64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            limits,
            shared: Arc::new(SharedBudget {
                state: Mutex::default(),
                capacity: watch::channel(()).0,
            }),
            now: Arc::new(now),
        }
    }

    pub fn queued_bytes(&self) -> usize {
        self.shared.state().queued_bytes()
    }

    pub fn queued_messages(&self) -> usize {
        self.shared.state().queued_messages()
    }

    pub fn snapshot(&self) -> MessageQueueSnapshot {
        let now = (self.now)();
        let state = self.shared.state();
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
        self.admits_ordinary(&self.shared.state(), lane, bytes)
    }

    fn admits_ordinary(&self, state: &State, lane: RpcLane, bytes: usize) -> bool {
        self.limits
            .bytes
            .checked_sub(self.limits.control_bytes)
            .is_some_and(|limit| state.queued_bytes().saturating_add(bytes) <= limit)
            && state.queued_messages()
                < self
                    .limits
                    .messages
                    .saturating_sub(self.limits.control_messages)
            && (lane == RpcLane::Primary
                || state.bulk.bytes.saturating_add(bytes) <= self.limits.bulk_bytes
                    && state.bulk.entries.len() < self.limits.bulk_messages)
    }

    pub fn can_admit_control(&self, bytes: usize) -> bool {
        self.admits_control(&self.shared.state(), bytes)
    }

    fn admits_control(&self, state: &State, bytes: usize) -> bool {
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
        self.reserve_queued(lane, bytes, false)
    }

    pub fn reserve_control(
        &self,
        bytes: usize,
    ) -> Result<MessageQueueReservation, QueueBudgetExhausted> {
        self.reserve_queued(RpcLane::Primary, bytes, true)
    }

    pub fn capacity_changes(&self) -> CapacityChanges {
        CapacityChanges(self.shared.capacity.subscribe())
    }

    fn reserve_queued(
        &self,
        lane: RpcLane,
        bytes: usize,
        control: bool,
    ) -> Result<MessageQueueReservation, QueueBudgetExhausted> {
        let at = (self.now)();
        let mut state = self.shared.state();
        if control {
            if !self.admits_control(&state, bytes) {
                return Err(QueueBudgetExhausted::Control);
            }
        } else if !self.admits_ordinary(&state, lane, bytes) {
            return Err(QueueBudgetExhausted::Message);
        }
        let id = state.allocate_id();
        let queued = state.lane(lane);
        queued.entries.insert(id, at);
        queued.bytes += bytes;
        if control {
            state.control_bytes += bytes;
            state.control_messages += 1;
        }
        Ok(MessageQueueReservation {
            shared: Arc::clone(&self.shared),
            id,
            lane,
            bytes,
            control,
        })
    }
}

pub struct MessageQueueReservation {
    shared: Arc<SharedBudget>,
    id: u64,
    lane: RpcLane,
    bytes: usize,
    control: bool,
}

impl MessageQueueReservation {
    pub fn release(&self) {
        {
            let mut state = self.shared.state();
            let queued = state.lane(self.lane);
            if queued.entries.remove(&self.id).is_none() {
                return;
            }
            queued.bytes -= self.bytes;
            if self.control {
                state.control_bytes -= self.bytes;
                state.control_messages -= 1;
            }
        }
        self.shared.capacity.send_replace(());
    }
}

impl Drop for MessageQueueReservation {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use futures::FutureExt;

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
                let mut capacity = budget.capacity_changes();
                assert_eq!(capacity.changed().now_or_never(), None);
                bulk.release();
                bulk.release();
                primary.release();
                assert_eq!(capacity.changed().now_or_never(), Some(true));
                assert_eq!(capacity.changed().now_or_never(), None);
                assert!(budget.can_admit(RpcLane::Primary, 1));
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
                let now = Arc::new(AtomicU64::new(100));
                let budget = MessageQueueBudget::with_clock(MessageQueueLimits::default(), {
                    let now = Arc::clone(&now);
                    move || now.load(Ordering::Relaxed) as f64
                });
                let first = budget.reserve(RpcLane::Primary, 17).unwrap();
                now.store(120, Ordering::Relaxed);
                let second = budget.reserve(RpcLane::Bulk, 14).unwrap();
                now.store(150, Ordering::Relaxed);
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
                now.store(200, Ordering::Relaxed);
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
