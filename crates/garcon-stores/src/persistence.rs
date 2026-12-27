use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    error::Error,
    future::Future,
    rc::Rc,
};

use garcon_base::{event_loop::spawn_started, keyed_lock::KeyedLock};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
use tokio::{
    sync::{Mutex, MutexGuard},
    task::{JoinError, JoinHandle},
};
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TaskTrackerToken},
};

#[derive(Clone, Default)]
pub struct Persistence(Rc<State>);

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

#[derive(Clone, Default)]
pub struct DetachedWrites(TaskTracker);

impl DetachedWrites {
    pub fn new() -> Self {
        Self(TaskTracker::new())
    }

    pub fn spawn_local<F>(&self, work: F) -> JoinHandle<F::Output>
    where
        F: Future + 'static,
        F::Output: 'static,
    {
        self.0.spawn_local(work)
    }

    pub fn run<T, E, F>(&self, work: F) -> impl Future<Output = Result<T, E>> + use<T, E, F>
    where
        T: 'static,
        E: From<JoinError> + 'static,
        F: Future<Output = Result<T, E>> + 'static,
    {
        let task = tokio::task::spawn_local(self.0.track_future(work));
        async move { task.await? }
    }

    pub fn run_started<T, E, F>(&self, work: F) -> impl Future<Output = Result<T, E>> + use<T, E, F>
    where
        T: 'static,
        E: From<JoinError> + 'static,
        F: Future<Output = Result<T, E>> + 'static,
    {
        let task = spawn_started(self.0.track_future(work));
        async move { task.await? }
    }

    pub fn close(&self) {
        self.0.close();
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub async fn wait(&self) {
        self.0.wait().await;
    }

    pub async fn drain(&self) {
        self.0.close();
        self.0.wait().await;
    }
}

#[derive(Default)]
pub struct AdmittedWrites {
    next: Cell<u64>,
    pending: RefCell<BTreeMap<u64, CancellationToken>>,
}

#[must_use = "dropping the admission reports the write as settled"]
pub struct WriteAdmission {
    writes: Rc<AdmittedWrites>,
    id: u64,
}

impl AdmittedWrites {
    pub fn admit(self: &Rc<Self>) -> WriteAdmission {
        let id = self.next.get();
        self.next.set(id + 1);
        self.pending
            .borrow_mut()
            .insert(id, CancellationToken::new());
        WriteAdmission {
            writes: self.clone(),
            id,
        }
    }

    pub async fn settled(&self) {
        let admitted: Vec<_> = self.pending.borrow().values().cloned().collect();
        for settled in admitted {
            settled.cancelled().await;
        }
    }
}

impl Drop for WriteAdmission {
    fn drop(&mut self) {
        let settled = self.writes.pending.borrow_mut().remove(&self.id);
        if let Some(settled) = settled {
            settled.cancel();
        }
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

    #[tokio::test]
    async fn settling_waits_for_earlier_admissions_and_not_for_later_ones() {
        let writes = Rc::new(AdmittedWrites::default());
        writes.settled().await;
        let (first, second) = (writes.admit(), writes.admit());
        let mut settled = std::pin::pin!(writes.settled());
        assert!(futures::poll!(&mut settled).is_pending());
        let _later = writes.admit();
        drop(second);
        assert!(futures::poll!(&mut settled).is_pending());
        drop(first);
        settled.await;
    }

    #[tokio::test]
    async fn detached_writes_complete_and_drain_after_caller_cancellation() {
        use std::cell::Cell;
        use tokio::sync::Notify;

        tokio::task::LocalSet::new()
            .run_until(async {
                let writes = DetachedWrites::new();
                let started = Rc::new(Cell::new(false));
                let settled = Rc::new(Cell::new(false));
                let gate = Rc::new(Notify::new());
                let caller = tokio::task::spawn_local({
                    let writes = writes.clone();
                    let started = started.clone();
                    let settled = settled.clone();
                    let gate = gate.clone();
                    async move {
                        writes
                            .run_started(async move {
                                started.set(true);
                                gate.notified().await;
                                settled.set(true);
                                Ok::<_, Box<dyn Error>>(())
                            })
                            .await
                    }
                });
                tokio::task::yield_now().await;
                assert!(started.get());
                assert!(!writes.is_empty());
                caller.abort();
                assert!(caller.await.unwrap_err().is_cancelled());
                assert!(!settled.get());
                gate.notify_one();
                writes.drain().await;
                assert!(settled.get());
                assert!(writes.is_closed());
                assert!(writes.is_empty());
            })
            .await;
    }
}
