//! Ports `legacy/server/remote/transport/rpc-admission.ts`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use serde::Serialize;

use crate::limits::{BULK_RPC_CALL_LIMIT, RPC_CALL_LIMIT};
use crate::rpc_lane::RpcLane;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct RpcAdmissionSnapshot {
    pub total: usize,
    pub primary: usize,
    pub bulk: usize,
}

#[derive(Clone)]
pub struct RpcAdmission {
    counts: Arc<Mutex<RpcAdmissionSnapshot>>,
    total_limit: usize,
    bulk_limit: usize,
}

impl Default for RpcAdmission {
    fn default() -> Self {
        Self::new(RPC_CALL_LIMIT, BULK_RPC_CALL_LIMIT)
    }
}

impl RpcAdmission {
    pub fn new(total_limit: usize, bulk_limit: usize) -> Self {
        Self {
            counts: Arc::default(),
            total_limit,
            bulk_limit,
        }
    }

    pub fn size(&self) -> usize {
        self.snapshot().total
    }

    pub fn snapshot(&self) -> RpcAdmissionSnapshot {
        *self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn acquire(&self, lane: RpcLane) -> Result<RpcAdmissionLease, Box<AgentCallError>> {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if counts.total >= self.total_limit
            || lane == RpcLane::Bulk && counts.bulk >= self.bulk_limit
        {
            return Err(Box::new(AgentCallError::with_code(
                AgentDeliveryOutcome::NotDispatched,
                "The executor is handling too many requests. Try again shortly.",
                AgentIntegrationErrorCode::EXECUTOR_BUSY,
            )));
        }
        counts.total += 1;
        match lane {
            RpcLane::Primary => counts.primary += 1,
            RpcLane::Bulk => counts.bulk += 1,
        }
        Ok(RpcAdmissionLease {
            counts: Arc::clone(&self.counts),
            lane,
            released: AtomicBool::new(false),
        })
    }
}

pub struct RpcAdmissionLease {
    counts: Arc<Mutex<RpcAdmissionSnapshot>>,
    lane: RpcLane,
    released: AtomicBool,
}

impl RpcAdmissionLease {
    pub fn release(&self) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        if self.released.swap(true, Ordering::Relaxed) {
            return;
        }
        counts.total -= 1;
        match self.lane {
            RpcLane::Primary => counts.primary -= 1,
            RpcLane::Bulk => counts.bulk -= 1,
        }
    }
}

impl Drop for RpcAdmissionLease {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Default)]
pub struct RpcAdmissionBudgets {
    pub incoming: RpcAdmission,
    pub outgoing: RpcAdmission,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RpcAdmissionBudgetsSnapshot {
    pub incoming: RpcAdmissionSnapshot,
    pub outgoing: RpcAdmissionSnapshot,
}

impl RpcAdmissionBudgets {
    pub fn snapshot(&self) -> RpcAdmissionBudgetsSnapshot {
        RpcAdmissionBudgetsSnapshot {
            incoming: self.incoming.snapshot(),
            outgoing: self.outgoing.snapshot(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_lease_releases_only_its_slot() {
        let admission = RpcAdmission::new(2, 1);
        let bulk = admission.acquire(RpcLane::Bulk).unwrap();
        let primary = admission.acquire(RpcLane::Primary).unwrap();
        bulk.release();
        drop(bulk);
        assert_eq!(admission.size(), 1);
        drop(primary);
        assert_eq!(admission.snapshot(), RpcAdmissionSnapshot::default());
    }

    #[test]
    fn shared_admission_reserves_primary_capacity_and_releases_exactly_once() {
        let admission = RpcAdmission::new(4, 3);
        let bulk: Vec<_> = (0..3)
            .map(|_| admission.acquire(RpcLane::Bulk).unwrap())
            .collect();
        let Err(error) = admission.acquire(RpcLane::Bulk) else {
            panic!("admitted an extra bulk request");
        };
        assert_eq!(error.code, AgentIntegrationErrorCode::EXECUTOR_BUSY);
        assert_eq!(error.outcome, AgentDeliveryOutcome::NotDispatched);
        let primary = admission.acquire(RpcLane::Primary).unwrap();
        assert_eq!(
            admission.snapshot(),
            RpcAdmissionSnapshot {
                total: 4,
                primary: 1,
                bulk: 3
            }
        );
        assert!(admission.acquire(RpcLane::Primary).is_err());
        bulk[0].release();
        bulk[0].release();
        assert_eq!(admission.size(), 3);
        primary.release();
        for lease in bulk {
            lease.release();
        }
        assert_eq!(admission.snapshot(), RpcAdmissionSnapshot::default());
    }
}
