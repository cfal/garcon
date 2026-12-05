//! Ports `legacy/server/remote/transport/cli-admission.ts`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;

use crate::cli_protocol::CliPool;
use crate::rpc_lane::RpcLane;

#[derive(Clone, Copy, Default)]
struct Counts {
    short: usize,
    long: usize,
    bulk_short: usize,
}

impl Counts {
    fn pool(&mut self, pool: CliPool) -> &mut usize {
        match pool {
            CliPool::Short => &mut self.short,
            CliPool::Long => &mut self.long,
        }
    }
}

#[derive(Default)]
struct State {
    executors: HashMap<String, Counts>,
    total: Counts,
}

#[derive(Default)]
pub struct CliAdmission {
    state: Arc<Mutex<State>>,
}

impl CliAdmission {
    pub fn acquire(
        &self,
        executor_id: &str,
        pool: CliPool,
        lane: RpcLane,
    ) -> Result<CliAdmissionLease, DomainError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut counts = state
            .executors
            .get(executor_id)
            .copied()
            .unwrap_or_default();
        let bulk_short = pool == CliPool::Short && lane == RpcLane::Bulk;
        let (executor_limit, global_limit) = match pool {
            CliPool::Short => (6, 32),
            CliPool::Long => (2, 8),
        };
        if *counts.pool(pool) >= executor_limit
            || *state.total.pool(pool) >= global_limit
            || bulk_short && (counts.bulk_short >= 4 || state.total.bulk_short >= 24)
        {
            return Err(DomainError::new(
                ErrorCode::CLI_SERVICE_BUSY,
                "CLI service is busy; try again after current requests finish",
                503,
                true,
            ));
        }
        *counts.pool(pool) += 1;
        *state.total.pool(pool) += 1;
        if bulk_short {
            counts.bulk_short += 1;
            state.total.bulk_short += 1;
        }
        state.executors.insert(executor_id.to_owned(), counts);
        Ok(CliAdmissionLease {
            state: Arc::clone(&self.state),
            executor_id: executor_id.to_owned(),
            pool,
            bulk_short,
            released: AtomicBool::new(false),
        })
    }
}

pub struct CliAdmissionLease {
    state: Arc<Mutex<State>>,
    executor_id: String,
    pool: CliPool,
    bulk_short: bool,
    released: AtomicBool,
}

impl CliAdmissionLease {
    pub fn release(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if self.released.swap(true, Ordering::Relaxed) {
            return;
        }
        let State { executors, total } = &mut *state;
        *total.pool(self.pool) -= 1;
        if self.bulk_short {
            total.bulk_short -= 1;
        }
        // Counts are retained until the last acquired lease releases.
        let Some(counts) = executors.get_mut(&self.executor_id) else {
            return;
        };
        *counts.pool(self.pool) -= 1;
        if self.bulk_short {
            counts.bulk_short -= 1;
        }
        if counts.short == 0 && counts.long == 0 {
            executors.remove(&self.executor_id);
        }
    }
}

impl Drop for CliAdmissionLease {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use garcon_base::panic_containment::contain_sync;

    use super::*;

    fn state(admission: &CliAdmission) -> std::sync::MutexGuard<'_, State> {
        admission
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn a_lease_dropped_while_unwinding_returns_its_admission_once() {
        let admission = CliAdmission::default();
        let totals = || {
            let total = state(&admission).total;
            (total.short, total.long, total.bulk_short)
        };
        let unwound = contain_sync("test.cli_admission", || {
            let _short = admission
                .acquire("synthetic", CliPool::Short, RpcLane::Bulk)
                .unwrap();
            let _long = admission
                .acquire("synthetic", CliPool::Long, RpcLane::Primary)
                .unwrap();
            panic!("synthetic failure while admitted");
        });
        assert!(unwound.is_err());
        assert_eq!(totals(), (0, 0, 0));
        assert!(state(&admission).executors.is_empty());

        let released = admission
            .acquire("synthetic", CliPool::Short, RpcLane::Bulk)
            .unwrap();
        let held = admission
            .acquire("synthetic", CliPool::Short, RpcLane::Bulk)
            .unwrap();
        released.release();
        drop(released);
        assert_eq!(totals(), (1, 0, 1));
        drop(held);
        assert_eq!(totals(), (0, 0, 0));
        assert!(state(&admission).executors.is_empty());
    }

    #[test]
    fn bulk_short_work_preserves_primary_capacity_and_long_has_its_own_pool() {
        let admission = CliAdmission::default();
        let bulk: Vec<_> = (0..4)
            .map(|_| {
                admission
                    .acquire("synthetic", CliPool::Short, RpcLane::Bulk)
                    .unwrap()
            })
            .collect();
        let Err(error) = admission.acquire("synthetic", CliPool::Short, RpcLane::Bulk) else {
            panic!("accepted an extra bulk short call");
        };
        assert_eq!(
            (error.code, error.status, error.retryable),
            (ErrorCode::CLI_SERVICE_BUSY, 503, true)
        );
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
        let long: Vec<_> = (0..2)
            .map(|_| {
                admission
                    .acquire("synthetic", CliPool::Long, RpcLane::Bulk)
                    .unwrap()
            })
            .collect();
        assert!(
            admission
                .acquire("synthetic", CliPool::Long, RpcLane::Bulk)
                .is_err()
        );
        bulk[0].release();
        bulk[0].release();
        let replacement = admission
            .acquire("synthetic", CliPool::Short, RpcLane::Bulk)
            .unwrap();
        assert!(
            admission
                .acquire("synthetic", CliPool::Short, RpcLane::Bulk)
                .is_err()
        );
        for lease in bulk
            .into_iter()
            .chain(primary)
            .chain(long)
            .chain([replacement])
        {
            lease.release();
        }
        assert!(state(&admission).executors.is_empty());
    }

    #[test]
    fn a_released_lease_restores_every_counter_it_took() {
        let admission = CliAdmission::default();
        let short = |executor: &str, lane: RpcLane| {
            admission.acquire(executor, CliPool::Short, lane).unwrap()
        };
        // A long lease keeps this executor's counts while its short leases come and go.
        let long = admission
            .acquire("executor", CliPool::Long, RpcLane::Primary)
            .unwrap();
        let bulk_short: Vec<_> = (0..4).map(|_| short("executor", RpcLane::Bulk)).collect();
        let primary_short: Vec<_> = (0..2)
            .map(|_| short("executor", RpcLane::Primary))
            .collect();
        // Thirty-two short leases in all, twenty-four of them bulk short.
        let other_short: Vec<_> = (0..6)
            .map(|index| short(&format!("short-{index}"), RpcLane::Primary))
            .collect();
        let other_bulk_short: Vec<_> = (0..20)
            .map(|index| short(&format!("bulk-{index}"), RpcLane::Bulk))
            .collect();
        let full = || {
            assert!(
                admission
                    .acquire("executor", CliPool::Short, RpcLane::Primary)
                    .is_err()
            );
            assert!(
                admission
                    .acquire("elsewhere", CliPool::Short, RpcLane::Primary)
                    .is_err()
            );
            assert!(
                admission
                    .acquire("elsewhere", CliPool::Short, RpcLane::Bulk)
                    .is_err()
            );
        };
        full();

        // Each released lease gives back exactly one place of its kind: the executor's
        // bulk short place is still taken until a second bulk short lease returns.
        bulk_short[0].release();
        other_short[0].release();
        let executor_short = short("executor", RpcLane::Primary);
        let elsewhere_bulk = short("elsewhere", RpcLane::Bulk);
        full();
        bulk_short[1].release();
        let executor_bulk = short("executor", RpcLane::Bulk);
        full();

        // Releasing everything admits the same leases again from zero.
        for lease in bulk_short.into_iter().skip(2).chain(primary_short) {
            lease.release();
        }
        executor_short.release();
        executor_bulk.release();
        // The executor's counts survive through its long lease, so a stale one would show.
        let bulk_again = short("executor", RpcLane::Bulk);
        for lease in other_short.into_iter().skip(1).chain(other_bulk_short) {
            lease.release();
        }
        elsewhere_bulk.release();
        let short_again = short("elsewhere", RpcLane::Primary);
        let bulk_elsewhere_again = short("elsewhere", RpcLane::Bulk);
        // A lease releases through its method, never through drop.
        for lease in [bulk_again, short_again, bulk_elsewhere_again, long] {
            lease.release();
        }
        assert!(state(&admission).executors.is_empty());
    }
}
