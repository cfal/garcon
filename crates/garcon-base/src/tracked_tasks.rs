use std::future::Future;

use tokio::task::JoinHandle;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::event_loop::spawn_started;

#[derive(Clone, Default)]
pub struct TrackedTasks {
    tracker: TaskTracker,
    cancel: CancellationToken,
}

impl TrackedTasks {
    pub fn spawn<F: Future + Send + 'static>(&self, task: F) -> JoinHandle<Option<F::Output>>
    where
        F::Output: Send + 'static,
    {
        self.tracker
            .spawn(until_cancelled(self.cancel.clone(), task))
    }

    pub fn spawn_local<F: Future + 'static>(&self, task: F) -> JoinHandle<Option<F::Output>>
    where
        F::Output: 'static,
    {
        self.tracker
            .spawn_local(until_cancelled(self.cancel.clone(), task))
    }

    pub fn spawn_started<F: Future + 'static>(&self, task: F) -> JoinHandle<Option<F::Output>>
    where
        F::Output: 'static,
    {
        spawn_started(
            self.tracker
                .track_future(until_cancelled(self.cancel.clone(), task)),
        )
    }

    pub fn close(&self) {
        self.tracker.close();
    }

    pub fn is_closed(&self) -> bool {
        self.tracker.is_closed()
    }

    pub fn is_empty(&self) -> bool {
        self.tracker.is_empty()
    }

    pub async fn wait(&self) {
        self.tracker.wait().await;
    }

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
    use std::{cell::Cell, future::poll_fn, pin::pin, rc::Rc, task::Poll, thread, time::Duration};
    use tokio::{
        net::TcpListener,
        sync::oneshot,
        task::{LocalSet, spawn_local},
        time::timeout,
    };

    #[test]
    fn send_task_is_tracked_and_joined_from_another_thread() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TrackedTasks>();
        const WAIT: Duration = Duration::from_secs(10);

        let tasks = TrackedTasks::default();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, hold) = oneshot::channel();
        thread::scope(|scope| {
            let runner = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let task = tasks.spawn(async move {
                        entered.send(thread::current().id()).unwrap();
                        hold.await.unwrap();
                        42
                    });
                    timeout(WAIT, task).await.unwrap().unwrap()
                })
            });
            let polling_thread = started.recv_timeout(WAIT).unwrap();
            assert_eq!(polling_thread, runner.thread().id());
            tasks.close();

            let (waiting, drained) = std::sync::mpsc::channel();
            let waiter = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let mut wait = pin!(tasks.wait());
                    let mut waiting = Some(waiting);
                    timeout(
                        WAIT,
                        poll_fn(|cx| {
                            let poll = wait.as_mut().poll(cx);
                            if let Some(waiting) = waiting.take() {
                                assert!(matches!(poll, Poll::Pending));
                                waiting.send(thread::current().id()).unwrap();
                            }
                            poll
                        }),
                    )
                    .await
                    .unwrap();
                });
            });
            assert_ne!(polling_thread, drained.recv_timeout(WAIT).unwrap());
            release.send(()).unwrap();
            waiter.join().unwrap();
            assert_eq!(runner.join().unwrap(), Some(42));
            assert!(tasks.is_empty());
        });
    }

    #[test]
    fn send_task_is_cancelled_and_drained_from_another_thread() {
        const WAIT: Duration = Duration::from_secs(10);
        let tasks = TrackedTasks::default();
        let (entered, started) = oneshot::channel();
        let (parked, suspended) = std::sync::mpsc::channel();
        let (release, hold) = oneshot::channel();
        thread::scope(|scope| {
            let runner = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let task = tasks.spawn(async move {
                        entered.send(thread::current().id()).unwrap();
                        let _ = hold.await;
                        42
                    });
                    parked
                        .send(timeout(WAIT, started).await.unwrap().unwrap())
                        .unwrap();
                    timeout(WAIT, task).await.unwrap().unwrap()
                })
            });
            assert_eq!(suspended.recv_timeout(WAIT).unwrap(), runner.thread().id());
            tasks.close();
            tasks.cancel();
            let _ = release.send(());
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(async { timeout(WAIT, tasks.wait()).await.unwrap() });
            assert_eq!(runner.join().unwrap(), None);
            assert!(tasks.is_empty());
        });
    }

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
}
