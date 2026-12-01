//! Tasks that shutdown drains, and may cancel.

use std::{future::Future, rc::Rc};

use tokio::task::JoinHandle;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    event_loop::spawn_started,
    log::Logger,
    panic_containment::{PanicReport, log_contained},
};

/// Tasks that `wait` drains at shutdown. Cancellation drops a running task
/// without polling it again, so it can neither publish nor admit work afterwards.
#[derive(Clone, Default)]
pub struct TrackedTasks {
    tracker: TaskTracker,
    cancel: CancellationToken,
}

impl TrackedTasks {
    /// Runs `task` on the current `LocalSet`. The handle answers `None` when
    /// cancellation ended the task first.
    pub fn spawn_local<F: Future + 'static>(&self, task: F) -> JoinHandle<Option<F::Output>>
    where
        F::Output: 'static,
    {
        self.tracker
            .spawn_local(until_cancelled(self.cancel.clone(), task))
    }

    /// Tracks the task before running its synchronous prefix, unless already cancelled.
    /// The prefix's one inline poll spends none of the caller's cooperative budget. A `yield_now`
    /// in the prefix degrades to a local hop without polling the I/O driver, and a panic in the
    /// prefix unwinds into the caller instead of resolving the handle to an error.
    /// Like [`spawn_started`], this must not be called while holding a RefCell borrow.
    /// The inline poll can pass a synchronous Rust await; use
    /// [`crate::event_loop::microtask_hop`] at the original's first await boundary in that case.
    pub fn spawn_started<F: Future + 'static>(&self, task: F) -> JoinHandle<Option<F::Output>>
    where
        F::Output: 'static,
    {
        spawn_started(
            self.tracker
                .track_future(until_cancelled(self.cancel.clone(), task)),
        )
    }

    pub fn spawn_local_contained<F: Future + 'static>(
        &self,
        site: &'static str,
        logger: Rc<dyn Logger>,
        task: F,
    ) -> JoinHandle<Option<Result<F::Output, PanicReport>>>
    where
        F::Output: 'static,
    {
        self.spawn_local(log_contained(site, logger, task))
    }

    pub fn spawn_started_contained<F: Future + 'static>(
        &self,
        site: &'static str,
        logger: Rc<dyn Logger>,
        task: F,
    ) -> JoinHandle<Option<Result<F::Output, PanicReport>>>
    where
        F::Output: 'static,
    {
        self.spawn_started(log_contained(site, logger, task))
    }

    /// Lets `wait` return once no task is running.
    pub fn close(&self) {
        self.tracker.close();
    }

    pub fn is_closed(&self) -> bool {
        self.tracker.is_closed()
    }

    /// Whether no task is running.
    pub fn is_empty(&self) -> bool {
        self.tracker.is_empty()
    }

    pub async fn wait(&self) {
        self.tracker.wait().await;
    }

    /// Ends every task that is still running.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}

async fn until_cancelled<F: Future>(cancel: CancellationToken, task: F) -> Option<F::Output> {
    tokio::select! { biased;
        () = cancel.cancelled() => None,
        result = task => Some(result),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, future::poll_fn, pin::pin, rc::Rc, task::Poll, time::Duration};
    use tokio::{
        net::TcpListener,
        sync::oneshot,
        task::{LocalSet, spawn_local},
    };

    #[tokio::test]
    async fn tracks_the_inline_prefix_and_drains_its_continuation_after_socket_io() {
        LocalSet::new()
            .run_until(async {
                let tasks = TrackedTasks::default();
                let started = Rc::new(Cell::new(false));
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let addr = listener.local_addr().unwrap();
                let (armed, waiting) = oneshot::channel();
                let (resume, continuation) = oneshot::channel();
                let reader = spawn_local({
                    let started = started.clone();
                    async move {
                        let mut accept = pin!(listener.accept());
                        assert!(futures::poll!(&mut accept).is_pending());
                        armed.send(()).unwrap();
                        let _socket = accept.await.unwrap();
                        assert!(started.get(), "later I/O must see the prefix");
                        resume.send(()).unwrap();
                    }
                });
                waiting.await.unwrap();

                let task = tasks.spawn_started({
                    let tasks = tasks.clone();
                    let started = started.clone();
                    async move {
                        assert!(!tasks.is_empty(), "the first poll must already be tracked");
                        started.set(true);
                        continuation.await.unwrap();
                    }
                });
                assert!(started.get(), "the caller must see the prefix");
                tasks.close();
                let mut drain = pin!(tasks.wait());
                assert!(futures::poll!(&mut drain).is_pending());

                let _peer = std::net::TcpStream::connect(addr).unwrap();
                reader.await.unwrap();
                drain.await;
                assert_eq!(task.await.unwrap(), Some(()));
            })
            .await;
    }

    #[tokio::test]
    async fn returns_a_value_ready_in_the_prefix() {
        LocalSet::new()
            .run_until(async {
                let tasks = TrackedTasks::default();
                let task = tasks.spawn_started(async { 42 });
                assert!(tasks.is_empty(), "inline work has already completed");
                assert_eq!(task.await.unwrap(), Some(42));
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn progresses_after_a_wake_during_the_prefix() {
        LocalSet::new()
            .run_until(async {
                let tasks = TrackedTasks::default();
                let mut woke = false;
                let task = tasks.spawn_started(poll_fn(move |cx| {
                    if woke {
                        return Poll::Ready(42);
                    }
                    woke = true;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }));
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(1), task)
                        .await
                        .expect("the inline wake must not strand the task")
                        .unwrap(),
                    Some(42)
                );
            })
            .await;
    }

    #[tokio::test]
    async fn finishes_the_prefix_after_the_caller_spends_its_cooperative_budget() {
        LocalSet::new()
            .run_until(async {
                tokio::task::spawn_local(async {
                    let tasks = TrackedTasks::default();
                    let lock = tokio::sync::Mutex::new(());
                    let locked = Rc::new(Cell::new(false));
                    // Each uncontended lock costs one unit of the polling task's budget.
                    for _ in 0..128 {
                        let mut guard = pin!(lock.lock());
                        assert!(futures::poll!(&mut guard).is_ready());
                    }
                    assert!(!tokio::task::coop::has_budget_remaining());
                    let task = tasks.spawn_started({
                        let locked = locked.clone();
                        async move {
                            let _guard = lock.lock().await;
                            locked.set(true);
                            std::future::pending::<()>().await;
                        }
                    });
                    assert!(
                        locked.get(),
                        "the prefix must pass the uncontended lock without budget"
                    );
                    task.abort();
                })
                .await
                .unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn cancellation_before_spawn_never_polls_the_prefix() {
        LocalSet::new()
            .run_until(async {
                let tasks = TrackedTasks::default();
                tasks.cancel();
                let task = tasks.spawn_started(async {
                    panic!("an already cancelled task must not be polled");
                });
                assert_eq!(task.await.unwrap(), None);
                assert!(tasks.is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn contained_inline_panic_releases_tracking_before_returning_the_handle() {
        LocalSet::new()
            .run_until(async {
                let tasks = TrackedTasks::default();
                let logger = Rc::new(crate::log::create_logger("test"));
                let handle =
                    tasks.spawn_started_contained("test.tracked_prefix", logger.clone(), {
                        let tasks = tasks.clone();
                        async move {
                            assert!(!tasks.is_empty());
                            panic!("synthetic tracked prefix");
                        }
                    });
                assert!(tasks.is_empty());
                let report = handle.await.unwrap().unwrap().unwrap_err();
                assert_eq!(report.message, "synthetic tracked prefix");
                tasks.close();
                tasks.wait().await;

                tasks.cancel();
                let cancelled =
                    tasks.spawn_local_contained("test.tracked_cancelled", logger, async {
                        panic!("an already cancelled task must not be polled");
                    });
                assert!(cancelled.await.unwrap().is_none());
            })
            .await;
    }
}
