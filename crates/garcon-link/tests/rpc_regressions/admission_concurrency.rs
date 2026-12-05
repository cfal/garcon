use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use futures::FutureExt;
use garcon_link::cli_admission::{CliAdmission, CliAdmissionLease};
use garcon_link::cli_protocol::CliPool;
use garcon_link::message_queue_budget::{
    CapacityChanges, MessageQueueBudget, MessageQueueLimits, MessageQueueReservation,
};
use garcon_link::rpc_admission::{RpcAdmission, RpcAdmissionBudgets, RpcAdmissionLease};
use garcon_link::rpc_lane::RpcLane;
use garcon_link::socket_admission::{ExecutorSocketAdmission, SocketAdmissionLease};

#[test]
fn admission_handles_and_leases_are_send_and_sync() {
    fn shared<T: Send + Sync>() {}
    shared::<CliAdmission>();
    shared::<CliAdmissionLease>();
    shared::<MessageQueueBudget>();
    shared::<MessageQueueReservation>();
    shared::<CapacityChanges>();
    shared::<RpcAdmission>();
    shared::<RpcAdmissionBudgets>();
    shared::<RpcAdmissionLease>();
    shared::<ExecutorSocketAdmission>();
    shared::<SocketAdmissionLease>();
}

async fn contend<T, F>(attempt: F) -> [T; 2]
where
    T: Send + 'static,
    F: Fn() -> T + Clone + Send + 'static,
{
    let start = Arc::new(Barrier::new(2));
    let spawn = |attempt: F, start: Arc<Barrier>| {
        tokio::task::spawn_blocking(move || {
            start.wait();
            attempt()
        })
    };
    let first = spawn(attempt.clone(), Arc::clone(&start));
    let second = spawn(attempt, start);
    [first.await.unwrap(), second.await.unwrap()]
}

async fn queue_last_slot_is_exclusive() {
    // Both attempts sample the clock before either may reserve. A check above
    // the clock with a separate reserve below it admits both attempts.
    let clock = Arc::new(Barrier::new(2));
    let samples = Arc::new(AtomicUsize::new(0));
    let budget = Arc::new(MessageQueueBudget::with_clock(
        MessageQueueLimits {
            bytes: 10,
            messages: 2,
            bulk_bytes: 6,
            bulk_messages: 1,
            control_bytes: 4,
            control_messages: 1,
        },
        move || {
            if samples.fetch_add(1, Ordering::Relaxed) < 2 {
                clock.wait();
            }
            0.0
        },
    ));
    let attempts = contend({
        let budget = Arc::clone(&budget);
        move || budget.reserve(RpcLane::Bulk, 6).ok()
    })
    .await;
    assert_eq!(attempts.iter().flatten().count(), 1);
    assert_eq!((budget.queued_bytes(), budget.queued_messages()), (6, 1));
    assert!(budget.reserve(RpcLane::Primary, 1).is_err());
    let control = budget.reserve_control(4).unwrap();
    let mut changes = budget.capacity_changes();
    let lease = Arc::new(attempts.into_iter().flatten().next().unwrap());
    contend(move || lease.release()).await;
    assert_eq!(changes.changed().now_or_never(), Some(true));
    assert_eq!((budget.queued_bytes(), budget.queued_messages()), (4, 1));
    drop(control);
    assert_eq!((budget.queued_bytes(), budget.queued_messages()), (0, 0));
}

async fn rpc_last_bulk_slot_is_exclusive() {
    let admission = RpcAdmission::new(2, 1);
    let attempts = contend({
        let admission = admission.clone();
        move || admission.acquire(RpcLane::Bulk).ok()
    })
    .await;
    assert_eq!(attempts.iter().flatten().count(), 1);
    let primary = admission.acquire(RpcLane::Primary).unwrap();
    assert_eq!((admission.size(), admission.snapshot().bulk), (2, 1));
    drop(attempts);
    assert_eq!((admission.size(), admission.snapshot().bulk), (1, 0));
    drop(primary);
    assert_eq!(admission.size(), 0);
}

async fn socket_promotion_racing_release_reclaims_both_quotas() {
    let admission = ExecutorSocketAdmission::new(1, 1);
    let lease = Arc::new(admission.acquire().unwrap());
    let next = Arc::new(AtomicUsize::new(0));
    contend({
        let lease = Arc::clone(&lease);
        move || {
            if next.fetch_add(1, Ordering::Relaxed) == 0 {
                lease.promote(RpcLane::Primary);
            } else {
                lease.release();
            }
        }
    })
    .await;
    assert!(!lease.promote(RpcLane::Primary));
    let active = admission.acquire().unwrap();
    assert!(active.promote(RpcLane::Primary));
    let bulk = admission.acquire().unwrap();
    assert!(!bulk.promote(RpcLane::Primary));
    assert!(bulk.promote(RpcLane::Bulk));
}

async fn cli_last_bulk_slot_preserves_primary_reserve() {
    let admission = Arc::new(CliAdmission::default());
    let acquire_bulk =
        |admission: &CliAdmission| admission.acquire("synthetic", CliPool::Short, RpcLane::Bulk);
    let initial: Vec<_> = (0..3).map(|_| acquire_bulk(&admission).unwrap()).collect();
    let attempts = contend({
        let admission = Arc::clone(&admission);
        move || acquire_bulk(&admission).ok()
    })
    .await;
    assert_eq!(attempts.iter().flatten().count(), 1);
    let primary: Vec<_> = (0..2)
        .map(|_| {
            admission
                .acquire("synthetic", CliPool::Short, RpcLane::Primary)
                .unwrap()
        })
        .collect();
    assert!(
        admission
            .acquire("synthetic", CliPool::Short, RpcLane::Primary)
            .is_err()
    );
    drop(attempts);
    assert!(acquire_bulk(&admission).is_ok());
    drop((initial, primary));
}

async fn exercise_contention() {
    for _ in 0..200 {
        queue_last_slot_is_exclusive().await;
        rpc_last_bulk_slot_is_exclusive().await;
        socket_promotion_racing_release_reclaims_both_quotas().await;
        cli_last_bulk_slot_preserves_primary_reserve().await;
    }
}

#[tokio::test]
async fn holds_under_contention_from_current_thread_runtime() {
    exercise_contention().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn holds_under_contention_from_multi_thread_runtime() {
    exercise_contention().await;
}
