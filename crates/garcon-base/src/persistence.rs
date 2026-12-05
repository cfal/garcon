//! Shutdown cancels admission to persistence, never an active lock owner.

use std::{error::Error, future::Future, sync::Arc};

use garcon_contract::error_codes::ErrorCode;
use tokio::sync::{Mutex, MutexGuard};
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

use crate::{domain_error::DomainError, keyed_lock::KeyedLock};

#[derive(Clone, Default)]
pub struct Persistence(Arc<State>);

#[derive(Default)]
struct State {
    queued: CancellationToken,
    owners: TaskTracker,
}

pub struct WriteGuard<'a, T> {
    _lock: MutexGuard<'a, T>,
    _owner: TaskTrackerToken,
}

impl Persistence {
    pub fn check(&self) -> Result<(), DomainError> {
        if self.0.queued.is_cancelled() {
            return Err(shutting_down());
        }
        Ok(())
    }

    pub fn enter(&self) -> Result<TaskTrackerToken, DomainError> {
        self.check()?;
        Ok(self.0.owners.token())
    }

    pub async fn acquire<F: Future>(&self, wait: F) -> Result<F::Output, DomainError> {
        tokio::select! {
            biased;
            () = self.0.queued.cancelled() => Err(shutting_down()),
            guard = wait => Ok(guard),
        }
    }

    pub async fn lock<'a, T>(&self, lock: &'a Mutex<T>) -> Result<WriteGuard<'a, T>, DomainError> {
        Ok(WriteGuard {
            _lock: self.acquire(lock.lock()).await?,
            _owner: self.enter()?,
        })
    }

    pub async fn run_exclusive<T, F: Future<Output = T>>(
        &self,
        lock: &KeyedLock,
        key: &str,
        work: impl FnOnce() -> F,
    ) -> Result<T, DomainError> {
        lock.run_exclusive_with_abort_reason(
            key,
            || async {
                let _owner = self.0.owners.token();
                work().await
            },
            &self.0.queued,
            shutting_down,
        )
        .await
    }

    /// Cancels only the lock wait. The preflight admits persistence separately.
    pub async fn run_preflight<T, F: Future<Output = T>>(
        &self,
        lock: &KeyedLock,
        key: &str,
        work: impl FnOnce() -> F,
        request: Option<&CancellationToken>,
    ) -> Result<T, Box<dyn Error>> {
        lock.run_exclusive_until(key, work, request, Some(&self.0.queued))
            .await
            .map_err(|aborted| match self.check() {
                Ok(()) => aborted.into(),
                Err(shutdown) => shutdown.into(),
            })
    }

    pub fn seal(&self) {
        self.0.queued.cancel();
        self.0.owners.close();
    }

    pub async fn wait(&self) {
        self.0.owners.wait().await;
    }
}

fn shutting_down() -> DomainError {
    DomainError::new(
        ErrorCode::SERVER_SHUTTING_DOWN,
        "The server is shutting down",
        503,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sealing_refuses_waiters_without_releasing_the_owner() {
        let writes = Persistence::default();
        let lock = Mutex::new(());
        let owner = writes.lock(&lock).await.unwrap();
        let mut waiter = std::pin::pin!(writes.lock(&lock));
        assert!(futures::poll!(&mut waiter).is_pending());
        writes.seal();
        assert_eq!(
            waiter.await.err().unwrap().code,
            ErrorCode::SERVER_SHUTTING_DOWN
        );
        let mut drained = std::pin::pin!(writes.wait());
        assert!(futures::poll!(&mut drained).is_pending());
        drop(owner);
        drained.await;
        assert!(writes.lock(&lock).await.is_err());
    }
}
