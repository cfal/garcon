//! Ports `legacy/server/remote/transport/socket-admission.ts`.

use std::sync::{Arc, Mutex, PoisonError};

use crate::rpc_lane::RpcLane;

pub const EXECUTOR_SOCKET_LIMIT: usize = 192;
pub const EXECUTOR_PENDING_SOCKET_LIMIT: usize = 64;

#[derive(Clone, Copy, Default)]
struct Counts {
    pending: usize,
    primary: usize,
    bulk: usize,
}

impl Counts {
    fn active(&mut self, lane: RpcLane) -> &mut usize {
        match lane {
            RpcLane::Primary => &mut self.primary,
            RpcLane::Bulk => &mut self.bulk,
        }
    }
}

pub struct ExecutorSocketAdmission {
    counts: Arc<Mutex<Counts>>,
    role_limit: usize,
    pending_limit: usize,
}

impl Default for ExecutorSocketAdmission {
    fn default() -> Self {
        Self::new(64, EXECUTOR_PENDING_SOCKET_LIMIT)
    }
}

impl ExecutorSocketAdmission {
    pub fn new(role_limit: usize, pending_limit: usize) -> Self {
        Self {
            counts: Arc::default(),
            role_limit,
            pending_limit,
        }
    }

    pub fn acquire(&self) -> Option<SocketAdmissionLease> {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if counts.pending >= self.pending_limit {
            return None;
        }
        counts.pending += 1;
        Some(SocketAdmissionLease {
            counts: Arc::clone(&self.counts),
            role_limit: self.role_limit,
            state: Mutex::new(LeaseState::Pending),
        })
    }
}

#[derive(Clone, Copy)]
enum LeaseState {
    Pending,
    Active(RpcLane),
    Released,
}

pub struct SocketAdmissionLease {
    counts: Arc<Mutex<Counts>>,
    role_limit: usize,
    state: Mutex<LeaseState>,
}

impl SocketAdmissionLease {
    pub fn promote(&self, lane: RpcLane) -> bool {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*state, LeaseState::Pending) || *counts.active(lane) >= self.role_limit {
            return false;
        }
        counts.pending -= 1;
        *counts.active(lane) += 1;
        *state = LeaseState::Active(lane);
        true
    }

    pub fn release(&self) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match std::mem::replace(&mut *state, LeaseState::Released) {
            LeaseState::Pending => counts.pending -= 1,
            LeaseState::Active(lane) => *counts.active(lane) -= 1,
            LeaseState::Released => {}
        }
    }
}

impl Drop for SocketAdmissionLease {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use garcon_base::panic_containment::contain_sync;

    use super::*;

    #[test]
    fn a_lease_dropped_while_unwinding_returns_its_pending_or_lane_capacity_once() {
        let admission = ExecutorSocketAdmission::new(1, 1);
        let counts = || {
            let counts = admission
                .counts
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (counts.pending, counts.primary, counts.bulk)
        };
        for lane in [None, Some(RpcLane::Primary), Some(RpcLane::Bulk)] {
            let unwound = contain_sync("test.socket_admission", || {
                let lease = admission.acquire().unwrap();
                if let Some(lane) = lane {
                    assert!(lease.promote(lane));
                }
                panic!("synthetic failure while admitted");
            });
            assert!(unwound.is_err());
            assert_eq!(counts(), (0, 0, 0));
        }
        let released = admission.acquire().unwrap();
        assert!(released.promote(RpcLane::Primary));
        released.release();
        drop(released);
        let held = admission.acquire().unwrap();
        assert!(held.promote(RpcLane::Primary));
        assert_eq!(counts(), (0, 1, 0));
        drop(held);
        assert_eq!(counts(), (0, 0, 0));
    }

    #[test]
    fn pending_and_each_active_lane_have_independent_capacity() {
        let admission = ExecutorSocketAdmission::new(1, 1);
        let primary = admission.acquire().unwrap();
        assert!(admission.acquire().is_none());
        assert!(primary.promote(RpcLane::Primary));
        assert!(!primary.promote(RpcLane::Bulk));
        let bulk = admission.acquire().unwrap();
        assert!(!bulk.promote(RpcLane::Primary));
        assert!(admission.acquire().is_none());
        assert!(bulk.promote(RpcLane::Bulk));
        let pending = admission.acquire().unwrap();
        assert!(!pending.promote(RpcLane::Bulk));
        primary.release();
        primary.release();
        assert!(!primary.promote(RpcLane::Primary));
        assert!(pending.promote(RpcLane::Primary));
        pending.release();
        bulk.release();
    }

    #[test]
    fn a_released_lease_returns_its_pending_or_lane_capacity_exactly_once() {
        let admission = ExecutorSocketAdmission::new(1, 1);
        // A handshake that never completes releases while still pending.
        let aborted = admission.acquire().unwrap();
        assert!(admission.acquire().is_none());
        aborted.release();
        aborted.release();
        assert!(!aborted.promote(RpcLane::Primary));
        let promoted = admission.acquire().unwrap();
        assert!(admission.acquire().is_none());
        assert!(promoted.promote(RpcLane::Primary));
        assert!(!promoted.promote(RpcLane::Primary));
        // Promotion moved the first lease out of the pending count and into its lane,
        // which holds one socket.
        let pending = admission.acquire().unwrap();
        assert!(!pending.promote(RpcLane::Primary));
        assert!(pending.promote(RpcLane::Bulk));

        // Releasing an active lease frees its lane, not the pending count.
        promoted.release();
        promoted.release();
        let primary = admission.acquire().unwrap();
        assert!(primary.promote(RpcLane::Primary));
        primary.release();
        pending.release();
    }
}
