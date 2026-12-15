use std::collections::HashMap;
use std::future::{Future, pending};
use std::sync::{Arc, Mutex as RegistryMutex, MutexGuard, PoisonError};

use crate::errors::{DiagnosticError, ErrorMetadata};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The operation was aborted.")]
pub struct LockAborted;

impl LockAborted {
    pub const NAME: &'static str = "AbortError";
}

#[derive(Default)]
pub struct KeyedLock {
    locks: RegistryMutex<HashMap<String, Slot>>,
}

#[derive(Default)]
struct Slot {
    mutex: Arc<Mutex<()>>,
    contenders: usize,
}

impl KeyedLock {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn run_exclusive<T, F, Fut>(
        &self,
        key: &str,
        work: F,
        signal: Option<&CancellationToken>,
    ) -> Result<T, LockAborted>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        self.run_exclusive_until(key, work, signal, None).await
    }

    pub async fn run_exclusive_with_wait<T>(
        &self,
        key: &str,
        on_wait: impl FnOnce(),
        work: impl Future<Output = T>,
    ) -> T {
        let entry = self.entry(key);
        let _guard = match entry.mutex.try_lock() {
            Ok(guard) => guard,
            Err(_) => {
                on_wait();
                entry.mutex.lock().await
            }
        };
        work.await
    }

    pub async fn run_exclusive_until<T, F, Fut>(
        &self,
        key: &str,
        work: F,
        signal: Option<&CancellationToken>,
        shutdown: Option<&CancellationToken>,
    ) -> Result<T, LockAborted>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let stopped = || {
            signal.is_some_and(CancellationToken::is_cancelled)
                || shutdown.is_some_and(CancellationToken::is_cancelled)
        };
        if stopped() {
            return Err(LockAborted);
        }
        let entry = self.entry(key);
        let _guard = if signal.is_some() || shutdown.is_some() {
            tokio::select! {
                biased;
                () = cancelled(signal) => return Err(LockAborted),
                () = cancelled(shutdown) => return Err(LockAborted),
                guard = entry.mutex.lock() => guard,
            }
        } else {
            entry.mutex.lock().await
        };
        if stopped() {
            return Err(LockAborted);
        }
        Ok(work().await)
    }

    pub async fn run_exclusive_with_abort_reason<T, F, Fut, E>(
        &self,
        key: &str,
        work: F,
        signal: &CancellationToken,
        reason: impl FnOnce() -> E,
    ) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        self.run_exclusive(key, work, Some(signal))
            .await
            .map_err(|_| reason())
    }

    pub async fn run_exclusive_many<T, F, Fut>(&self, keys: &[&str], work: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let mut keys = keys.to_vec();
        keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        keys.dedup();
        let mut acquired = Entries(Vec::with_capacity(keys.len()));
        for key in keys {
            let entry = self.entry(key);
            let guard = Arc::clone(&entry.mutex).lock_owned().await;
            acquired.0.push((guard, entry));
        }
        work().await
    }

    fn registry(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
        self.locks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn entry<'a>(&'a self, key: &'a str) -> Entry<'a> {
        let mut registry = self.registry();
        let slot = registry.entry(key.into()).or_default();
        slot.contenders += 1;
        Entry {
            owner: self,
            key,
            mutex: Arc::clone(&slot.mutex),
        }
    }
}

async fn cancelled(signal: Option<&CancellationToken>) {
    match signal {
        Some(signal) => signal.cancelled().await,
        None => pending().await,
    }
}

struct Entry<'a> {
    owner: &'a KeyedLock,
    key: &'a str,
    mutex: Arc<Mutex<()>>,
}

impl Drop for Entry<'_> {
    fn drop(&mut self) {
        let mut registry = self.owner.registry();
        if let Some(slot) = registry.get_mut(self.key) {
            if slot.contenders <= 1 {
                registry.remove(self.key);
            } else {
                slot.contenders -= 1;
            }
        }
    }
}

struct Entries<'a>(Vec<(OwnedMutexGuard<()>, Entry<'a>)>);

impl Drop for Entries<'_> {
    fn drop(&mut self) {
        while self.0.pop().is_some() {}
    }
}

impl DiagnosticError for LockAborted {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named(Self::NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        future::poll_fn,
        rc::Rc,
        sync::mpsc,
        task::Poll,
        thread,
        time::Duration,
    };
    use tokio::runtime::Builder;
    use tokio::sync::oneshot;

    const WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn lock_and_send_work_can_cross_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        fn assert_send<T: Send>(_: T) {}
        let lock = KeyedLock::new();
        assert_send_sync::<KeyedLock>();
        assert_send(lock.run_exclusive("one", || async {}, None));
        assert_send(lock.run_exclusive_many(&["two", "one"], || async {}));
    }

    #[test]
    fn threaded_waiters_acquire_in_queue_order_and_leave_no_entries() {
        let lock = KeyedLock::new();
        let owner = lock.entry("shared");
        let held = owner.mutex.try_lock().unwrap();
        let (entered, order) = mpsc::channel();
        let acquired = thread::scope(|scope| {
            let held = held;
            let mut waiters = Vec::new();
            for index in 0..4 {
                let (queued, registered) = mpsc::channel();
                let lock = &lock;
                let entered = entered.clone();
                waiters.push(scope.spawn(move || {
                    run_after_registering(
                        lock.run_exclusive(
                            "shared",
                            || async { entered.send(index).unwrap() },
                            None,
                        ),
                        queued,
                    )
                    .unwrap();
                }));
                registered.recv_timeout(WAIT).unwrap();
            }
            drop(held);
            for waiter in waiters {
                waiter.join().unwrap();
            }
            order.try_iter().collect::<Vec<_>>()
        });
        assert_eq!(acquired, [0, 1, 2, 3]);
        drop(owner);
        assert!(lock.registry().is_empty());
    }

    #[test]
    fn cancelling_a_threaded_waiter_reclaims_its_entry_without_unlocking_the_owner() {
        let lock = KeyedLock::new();
        let owner = lock.entry("shared");
        let held = owner.mutex.try_lock().unwrap();
        let signal = CancellationToken::new();
        thread::scope(|scope| {
            let (queued, registered) = mpsc::channel();
            let waiter = scope.spawn(|| {
                run_after_registering(
                    lock.run_exclusive(
                        "shared",
                        || async { panic!("cancelled work ran") },
                        Some(&signal),
                    ),
                    queued,
                )
            });
            registered.recv_timeout(WAIT).unwrap();
            signal.cancel();
            assert_eq!(waiter.join().unwrap(), Err(LockAborted));
            assert_eq!(lock.registry()["shared"].contenders, 1);
            assert!(owner.mutex.try_lock().is_err());
            drop(held);
        });
        drop(owner);
        assert!(lock.registry().is_empty());
    }

    #[test]
    fn panicking_holder_releases_its_key_to_a_threaded_waiter_without_leaking() {
        let lock = KeyedLock::new();
        let (entered, holding) = mpsc::channel();
        let (fail_holder, held) = oneshot::channel();
        thread::scope(|scope| {
            let owner = scope.spawn(|| {
                let runtime = Builder::new_current_thread().enable_time().build().unwrap();
                runtime
                    .block_on(lock.run_exclusive(
                        "shared",
                        || async {
                            entered.send(()).unwrap();
                            tokio::time::timeout(WAIT, held).await.unwrap().unwrap();
                            panic!("synthetic holder panic");
                        },
                        None,
                    ))
                    .unwrap();
            });
            holding.recv_timeout(WAIT).unwrap();

            let (queued, registered) = mpsc::channel();
            let waiter = scope.spawn(|| {
                run_after_registering(
                    lock.run_exclusive("shared", || async { "acquired" }, None),
                    queued,
                )
            });
            registered.recv_timeout(WAIT).unwrap();
            fail_holder.send(()).unwrap();
            let panic = owner.join().expect_err("owner did not panic");
            assert_eq!(
                panic.downcast_ref::<&str>(),
                Some(&"synthetic holder panic")
            );
            assert_eq!(waiter.join().unwrap(), Ok("acquired"));
        });
        assert!(lock.registry().is_empty());
    }

    #[test]
    fn threaded_lock_sets_sort_and_deduplicate_overlapping_keys() {
        let lock = KeyedLock::new();
        let owner = lock.entry("a");
        let held = owner.mutex.try_lock().unwrap();
        thread::scope(|scope| {
            let (queued, registered) = mpsc::channel();
            let lock = &lock;
            let set = scope.spawn(move || {
                run_after_registering(
                    lock.run_exclusive_many(&["b", "a", "b"], || async { "both" }),
                    queued,
                )
            });
            registered.recv_timeout(WAIT).unwrap();
            scope
                .spawn(|| {
                    let runtime = Builder::new_current_thread().enable_time().build().unwrap();
                    runtime.block_on(async {
                        tokio::time::timeout(
                            WAIT,
                            lock.run_exclusive_many(&["c", "b"], || async {}),
                        )
                        .await
                    })
                })
                .join()
                .unwrap()
                .unwrap();
            drop(held);
            assert_eq!(set.join().unwrap(), "both");
        });
        drop(owner);
        assert!(lock.registry().is_empty());
    }

    fn run_after_registering<F: Future>(future: F, queued: mpsc::Sender<()>) -> F::Output {
        let runtime = Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            let mut future = std::pin::pin!(future);
            let mut queued = Some(queued);
            tokio::time::timeout(
                WAIT,
                poll_fn(|cx| {
                    let poll = future.as_mut().poll(cx);
                    if let Some(queued) = queued.take() {
                        assert!(matches!(poll, Poll::Pending));
                        queued.send(()).unwrap();
                    }
                    poll
                }),
            )
            .await
            .unwrap()
        })
    }

    #[tokio::test]
    async fn a_default_abort_has_buns_message() {
        let signal = CancellationToken::new();
        signal.cancel();
        let error = KeyedLock::new()
            .run_exclusive("repo", || async {}, Some(&signal))
            .await
            .unwrap_err();
        assert_eq!(LockAborted::NAME, "AbortError");
        assert_eq!(error.to_string(), "The operation was aborted.");
    }

    #[tokio::test]
    async fn forwards_the_callers_abort_reason_unchanged() {
        let lock = KeyedLock::new();
        let signal = CancellationToken::new();
        assert_eq!(
            lock.run_exclusive_with_abort_reason(
                "repo",
                || async { "acquired" },
                &signal,
                || {
                    panic!("a reason must not be read on success");
                }
            )
            .await,
            Ok::<_, Rc<String>>("acquired"),
        );

        let custom = Rc::new("synthetic reason".to_owned());
        let (release, hold) = oneshot::channel();
        let owner = lock.run_exclusive("repo", || async { hold.await.unwrap() }, None);
        let cancelled = async {
            let work = lock.run_exclusive_with_abort_reason(
                "repo",
                || async {},
                &signal,
                || Rc::clone(&custom),
            );
            let signal_while_waiting = async {
                tokio::task::yield_now().await;
                signal.cancel();
            };
            let (result, ()) = tokio::join!(work, signal_while_waiting);
            let reason = result.unwrap_err();
            assert!(Rc::ptr_eq(&reason, &custom));
            release.send(()).unwrap();
        };
        let (owner, ()) = tokio::join!(owner, cancelled);
        assert!(owner.is_ok());
    }

    #[tokio::test]
    async fn deduplicates_and_sorts_keys_before_acquisition() {
        let lock = KeyedLock::new();
        let sequence = RefCell::new(Vec::new());
        let (entered, wait) = oneshot::channel();
        let (release, hold) = oneshot::channel();
        let owner = lock.run_exclusive(
            "a",
            || async {
                entered.send(()).unwrap();
                hold.await.unwrap();
            },
            None,
        );
        let first = async {
            wait.await.unwrap();
            lock.run_exclusive_many(&["b", "a", "a"], || async {
                sequence.borrow_mut().push("first");
            })
            .await;
        };
        let independent = async {
            tokio::task::yield_now().await;
            lock.run_exclusive_many(&["b"], || async {
                sequence.borrow_mut().push("independent");
            })
            .await;
            release.send(()).unwrap();
        };
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            let (result, (), ()) = tokio::join!(owner, first, independent);
            assert_eq!(result, Ok(()));
        })
        .await
        .unwrap();
        assert_eq!(sequence.into_inner(), ["independent", "first"]);
        assert!(lock.registry().is_empty());
    }

    #[tokio::test]
    async fn releases_every_key_after_rejection_without_blocking_independent_keys() {
        let lock = KeyedLock::new();
        let (entered, wait) = oneshot::channel();
        let (release, hold) = oneshot::channel();
        let failing = lock.run_exclusive_many(&["b", "a"], || async {
            entered.send(()).unwrap();
            hold.await.unwrap();
            Err::<(), _>("synthetic failure")
        });
        let independent = async {
            wait.await.unwrap();
            assert_eq!(
                lock.run_exclusive_many(&["c"], || async { "independent" })
                    .await,
                "independent"
            );
            release.send(()).unwrap();
        };
        let (failed, ()) = tokio::join!(failing, independent);
        assert_eq!(failed, Err("synthetic failure"));
        assert!(lock.registry().is_empty());
        assert_eq!(
            lock.run_exclusive_many(&[], || async { "empty" }).await,
            "empty"
        );
    }

    #[tokio::test]
    async fn removes_aborted_waiters_without_releasing_their_active_owner() {
        let lock = KeyedLock::new();
        let (release, hold) = oneshot::channel();
        let signal = CancellationToken::new();
        let ran = Cell::new(false);
        let owner = lock.run_exclusive("repo", || async { hold.await.unwrap() }, None);
        let waiter = async {
            tokio::task::yield_now().await;
            lock.run_exclusive("repo", || async { ran.set(true) }, Some(&signal))
                .await
        };
        let controller = async {
            while lock
                .registry()
                .get("repo")
                .is_none_or(|entry| entry.contenders < 2)
            {
                tokio::task::yield_now().await;
            }
            signal.cancel();
            tokio::task::yield_now().await;
            assert!(!ran.get());
            release.send(()).unwrap();
        };
        let (owner_result, waiter_result, ()) = tokio::join!(owner, waiter, controller);
        assert_eq!(owner_result, Ok(()));
        assert_eq!(waiter_result, Err(LockAborted));
        assert!(lock.registry().is_empty());
        assert!(!ran.get());
        assert_eq!(
            lock.run_exclusive("repo", || async { "released" }, None)
                .await,
            Ok("released")
        );
    }
}
