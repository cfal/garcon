use std::{cell::RefCell, collections::HashMap, error::Error, future::Future, rc::Rc};

use futures::future::{FutureExt, LocalBoxFuture, Shared, join_all};
use garcon_base::{
    event_loop::spawn_started,
    event_loop_stalls::ActivityTracker,
    log::{Logger, ScopedLogger, create_logger},
    panic_containment::{PanicReport, contain_future, defer},
};
use garcon_interface::resources::ExecutorResult;
use tokio::sync::oneshot;
#[cfg(test)]
use {garcon_base::panic_containment::contain_sync, std::future::ready};

pub(super) type Completion = Shared<LocalBoxFuture<'static, ()>>;
enum FanoutContinuation {
    #[cfg(test)]
    Sync(Box<dyn FnOnce(&ChatTaskQueue)>),
    Async(LocalBoxFuture<'static, ()>),
}

#[derive(Default)]
struct Pending {
    next_id: u64,
    chat_tails: HashMap<String, u64>,
    fanout_tails: HashMap<String, u64>,
    after_fanout: HashMap<u64, Vec<FanoutContinuation>>,
    active: HashMap<u64, Completion>,
    first_error: Option<Box<dyn Error>>,
}

pub(super) struct ChatTaskQueue {
    pending: RefCell<Pending>,
    activities: Rc<ActivityTracker>,
    logger: ScopedLogger,
}

impl ChatTaskQueue {
    pub(super) fn new(activities: Rc<ActivityTracker>) -> Rc<Self> {
        Rc::new(Self {
            pending: RefCell::default(),
            activities,
            logger: create_logger("server-events"),
        })
    }

    // Enqueue synchronously so commit fanout precedes terminal-driven lifecycle
    // events, even when none of their callers await task completion.
    pub(super) fn schedule(
        self: &Rc<Self>,
        chat_id: &str,
        activity: &'static str,
        task: impl Future<Output = Result<(), Box<dyn Error>>> + 'static,
    ) -> Completion {
        self.spawn(Some(chat_id.to_owned()), activity, false, task)
    }

    pub(super) fn schedule_fanout(
        self: &Rc<Self>,
        chat_id: &str,
        task: impl Future<Output = Result<(), Box<dyn Error>>> + 'static,
    ) {
        drop(self.spawn(
            Some(chat_id.to_owned()),
            "transcript commit fanout",
            true,
            task,
        ));
    }

    pub(super) fn capture_fanout(&self, chat_id: &str) -> Option<Completion> {
        let pending = self.pending.borrow();
        pending
            .fanout_tails
            .get(chat_id)
            .and_then(|id| pending.active.get(id))
            .cloned()
    }

    #[cfg(test)]
    pub(super) fn after_fanout(
        &self,
        chat_id: &str,
        work: impl FnOnce() -> ExecutorResult<()> + 'static,
    ) -> LocalBoxFuture<'static, ExecutorResult<()>> {
        let mut pending = self.pending.borrow_mut();
        let Some(id) = pending.fanout_tails.get(chat_id).copied() else {
            drop(pending);
            return ready(self.run_after_fanout(work)).boxed_local();
        };
        let (send, receive) = oneshot::channel();
        pending
            .after_fanout
            .entry(id)
            .or_default()
            .push(FanoutContinuation::Sync(Box::new(move |queue| {
                let _ = send.send(queue.run_after_fanout(work));
            })));
        async move { receive.await? }.boxed_local()
    }

    pub(super) fn after_fanout_async(
        self: &Rc<Self>,
        chat_id: &str,
        work: impl Future<Output = ExecutorResult<()>> + 'static,
    ) -> LocalBoxFuture<'static, ExecutorResult<()>> {
        let (send, receive) = oneshot::channel();
        let queue = Rc::downgrade(self);
        let continuation = async move {
            let result = match contain_future("event_wiring.after_fanout", work).await {
                Ok(result) => result,
                Err(report) => {
                    if let Some(queue) = queue.upgrade() {
                        queue.record_panic("fanout continuation", report);
                    }
                    Err("Transcript fanout continuation failed".into())
                }
            };
            let _ = send.send(result);
        };
        let mut pending = self.pending.borrow_mut();
        if let Some(id) = pending.fanout_tails.get(chat_id).copied() {
            pending
                .after_fanout
                .entry(id)
                .or_default()
                .push(FanoutContinuation::Async(continuation.boxed_local()));
        } else {
            drop(pending);
            // The current terminal task can itself be waiting for compensation.
            let (finished, compensated) = oneshot::channel();
            drop(
                self.schedule(chat_id, "settle transcript compensation", async move {
                    let _ = compensated.await;
                    Ok(())
                }),
            );
            drop(spawn_started(async move {
                continuation.await;
                let _ = finished.send(());
            }));
        }
        async move { receive.await? }.boxed_local()
    }

    #[cfg(test)]
    fn run_after_fanout(&self, work: impl FnOnce() -> ExecutorResult<()>) -> ExecutorResult<()> {
        match contain_sync("event_wiring.after_fanout", work) {
            Ok(result) => result,
            Err(report) => {
                self.record_panic("fanout continuation", report);
                Err("Transcript fanout continuation failed".into())
            }
        }
    }

    pub(super) fn track(
        self: &Rc<Self>,
        activity: &'static str,
        task: impl Future<Output = Result<(), Box<dyn Error>>> + 'static,
    ) -> Completion {
        self.spawn(None, activity, false, task)
    }

    fn spawn(
        self: &Rc<Self>,
        chat_id: Option<String>,
        activity: &'static str,
        fanout: bool,
        task: impl Future<Output = Result<(), Box<dyn Error>>> + 'static,
    ) -> Completion {
        let (send, receive) = oneshot::channel();
        let completion = async move {
            let _ = receive.await;
        }
        .boxed_local()
        .shared();
        let mut pending = self.pending.borrow_mut();
        let id = pending.next_id;
        pending.next_id += 1;
        let previous = chat_id
            .as_ref()
            .and_then(|chat_id| pending.chat_tails.insert(chat_id.clone(), id))
            .and_then(|previous| pending.active.get(&previous).cloned());
        if fanout && let Some(chat_id) = &chat_id {
            pending.fanout_tails.insert(chat_id.clone(), id);
        }
        pending.active.insert(id, completion.clone());
        drop(pending);

        let has_chat = chat_id.is_some();
        let settled = defer({
            let queue = Rc::clone(self);
            move || {
                queue.settle(id, chat_id.as_deref(), fanout);
                let _ = send.send(());
            }
        });
        let queue = Rc::clone(self);
        tokio::task::spawn_local(async move {
            let result = contain_future("event_wiring.chat_task", async {
                if let Some(previous) = previous {
                    previous.await;
                }
                if has_chat {
                    queue
                        .activities
                        .with_activity(&format!("chat task {activity}"), task)
                        .await
                } else {
                    task.await
                }
            })
            .await;
            match result {
                Ok(Err(error)) => {
                    let message = format!("server-events: {activity} failed: {error}");
                    // Recorded first: a logger that panics must not hide the failure from shutdown.
                    queue.pending.borrow_mut().first_error.get_or_insert(error);
                    queue.logger.warn(&message);
                }
                Err(report) => queue.record_panic(activity, report),
                Ok(Ok(())) => {}
            }
            if fanout {
                loop {
                    let work = queue.pending.borrow_mut().after_fanout.remove(&id);
                    let Some(work) = work else { break };
                    for continuation in work {
                        match continuation {
                            #[cfg(test)]
                            FanoutContinuation::Sync(run) => run(&queue),
                            FanoutContinuation::Async(run) => run.await,
                        }
                    }
                }
            }
            settled.run_now();
        });
        completion
    }

    fn record_panic(&self, activity: &str, report: PanicReport) {
        self.pending
            .borrow_mut()
            .first_error
            .get_or_insert_with(|| format!("server-events: {activity} panicked").into());
        report.log(&self.logger, &format!("server-events: {activity} panicked"));
    }

    fn settle(&self, id: u64, chat_id: Option<&str>, fanout: bool) {
        let after_fanout = {
            let mut pending = self.pending.borrow_mut();
            pending.active.remove(&id);
            if let Some(chat_id) = chat_id {
                if pending.chat_tails.get(chat_id) == Some(&id) {
                    pending.chat_tails.remove(chat_id);
                }
                if fanout && pending.fanout_tails.get(chat_id) == Some(&id) {
                    pending.fanout_tails.remove(chat_id);
                }
            }
            pending.after_fanout.remove(&id)
        };
        if let Some(work) = after_fanout {
            for continuation in work {
                match continuation {
                    #[cfg(test)]
                    FanoutContinuation::Sync(run) => run(self),
                    FanoutContinuation::Async(_) => {}
                }
            }
        }
    }

    pub(super) async fn wait_for_idle(&self) -> Result<(), Box<dyn Error>> {
        loop {
            let active: Vec<_> = self.pending.borrow().active.values().cloned().collect();
            if active.is_empty() {
                return self
                    .pending
                    .borrow_mut()
                    .first_error
                    .take()
                    .map_or(Ok(()), Err);
            }
            join_all(active).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_base::panic_containment::test_fault;
    use std::time::Duration;

    #[tokio::test]
    async fn commit_fanout_precedes_terminal_events_without_blocking_other_chats() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let queue = ChatTaskQueue::new(Rc::default());
                let events = Rc::new(RefCell::new(Vec::new()));
                let (release, hold) = oneshot::channel();
                let (began, entered) = oneshot::channel();
                let started = queue.schedule("chat", "transcript commit fanout", {
                    let events = events.clone();
                    async move {
                        began.send(()).unwrap();
                        hold.await?;
                        events.borrow_mut().push("chat-messages");
                        Ok(())
                    }
                });
                let stopped = queue.schedule("chat", "terminal lifecycle", {
                    let events = events.clone();
                    async move {
                        events.borrow_mut().push("chat-session-stopped");
                        events.borrow_mut().push("agent-run-finished");
                        Ok(())
                    }
                });
                drop(started);
                drop(stopped);
                entered.await.unwrap();
                queue
                    .schedule("other-chat", "transcript commit fanout", {
                        let events = events.clone();
                        async move {
                            events.borrow_mut().push("other-chat-messages");
                            Ok(())
                        }
                    })
                    .await;
                assert_eq!(*events.borrow(), ["other-chat-messages"]);
                release.send(()).unwrap();
                queue.wait_for_idle().await.unwrap();
                assert_eq!(
                    *events.borrow(),
                    [
                        "other-chat-messages",
                        "chat-messages",
                        "chat-session-stopped",
                        "agent-run-finished",
                    ]
                );
            })
            .await;
    }

    #[tokio::test]
    async fn async_removal_preparation_remains_between_fanout_and_later_same_chat_work() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for pending_fanout in [true, false] {
                    let queue = ChatTaskQueue::new(Rc::default());
                    let (fanout_ready, held) = oneshot::channel::<()>();
                    let (release, prepare) = oneshot::channel::<()>();
                    let (enter, entered) = oneshot::channel::<()>();
                    let removed = Rc::new(std::cell::Cell::new(false));
                    if pending_fanout {
                        queue.schedule_fanout("chat", async move {
                            held.await?;
                            Ok(())
                        });
                    }
                    let result = queue.after_fanout_async("chat", {
                        let removed = removed.clone();
                        async move {
                            enter.send(()).unwrap();
                            prepare.await?;
                            removed.set(true);
                            Ok(())
                        }
                    });
                    let later = queue.schedule("chat", "terminal lifecycle", {
                        let removed = removed.clone();
                        async move {
                            assert!(removed.get(), "terminal overtook the removal");
                            Ok(())
                        }
                    });
                    queue
                        .schedule("other", "unrelated activity", async { Ok(()) })
                        .await;
                    let mut entered = std::pin::pin!(entered);
                    if pending_fanout {
                        assert!(futures::poll!(&mut entered).is_pending());
                        fanout_ready.send(()).unwrap();
                    }
                    entered.await.unwrap();
                    assert!(!removed.get());
                    assert!(later.clone().now_or_never().is_none());
                    release.send(()).unwrap();
                    result.await.unwrap();
                    later.await;
                    queue.wait_for_idle().await.unwrap();
                }
            })
            .await;
    }

    #[tokio::test]
    async fn compensation_without_fanout_does_not_wait_for_the_terminal_it_unblocks() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let queue = ChatTaskQueue::new(Rc::default());
                let (entered, terminal_started) = oneshot::channel();
                let (release, terminal_held) = oneshot::channel();
                drop(queue.schedule("chat", "terminal settlement", async move {
                    entered.send(()).unwrap();
                    terminal_held.await?;
                    Ok(())
                }));
                terminal_started.await.unwrap();
                let (resume, wait) = oneshot::channel();
                let (admitted, ready) = oneshot::channel();
                let removal = queue.after_fanout_async("chat", async move {
                    admitted.send(()).unwrap();
                    wait.await?;
                    Ok(())
                });
                let later = queue.schedule("chat", "successor", async { Ok(()) });
                tokio::time::timeout(std::time::Duration::from_secs(5), ready)
                    .await
                    .expect("compensation must start before terminal settlement resumes")
                    .unwrap();
                resume.send(()).unwrap();
                removal.await.unwrap();
                assert!(later.clone().now_or_never().is_none());
                release.send(()).unwrap();
                later.await;
                queue.wait_for_idle().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn idle_wait_includes_tasks_added_by_a_running_task_and_reports_first_failure_once() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let queue = ChatTaskQueue::new(Rc::default());
                drop(queue.track("chat activity recovery", {
                    let queue = queue.clone();
                    async move {
                        drop(queue.schedule("chat", "chat activity publication", async {
                            Err("failure from queued task".into())
                        }));
                        Err("failure from running task".into())
                    }
                }));
                assert_eq!(
                    queue.wait_for_idle().await.unwrap_err().to_string(),
                    "failure from running task"
                );
                queue.wait_for_idle().await.unwrap();
                assert!(queue.pending.borrow().chat_tails.is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn after_fanout_without_a_pending_fanout_contains_a_panic_as_queued_work_does() {
        let queue = ChatTaskQueue::new(Rc::default());
        let _fault = test_fault::arm_once("event_wiring.test.immediate");
        let failed = queue.after_fanout("chat", || {
            test_fault::maybe_panic("event_wiring.test.immediate");
            Ok(())
        });
        assert_eq!(
            failed.await.unwrap_err().to_string(),
            "Transcript fanout continuation failed"
        );
        assert!(queue.after_fanout("chat", || Ok(())).await.is_ok());
        assert_eq!(
            queue.wait_for_idle().await.unwrap_err().to_string(),
            "server-events: fanout continuation panicked"
        );
        queue.wait_for_idle().await.unwrap();
    }

    #[test]
    fn dropping_held_chat_tasks_settles_their_ownership() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = tokio::task::LocalSet::new();
        let queue = ChatTaskQueue::new(Rc::default());
        let mut successor = None;
        local.block_on(&runtime, async {
            let (entered, running) = oneshot::channel();
            queue.schedule_fanout("chat", async move {
                entered.send(()).unwrap();
                std::future::pending::<()>().await;
                Ok(())
            });
            successor = Some(queue.schedule("chat", "terminal lifecycle", async { Ok(()) }));
            running.await.unwrap();
        });
        assert_eq!(queue.pending.borrow().active.len(), 2);
        drop(local);
        {
            let pending = queue.pending.borrow();
            assert!(pending.active.is_empty());
            assert!(pending.chat_tails.is_empty());
            assert!(pending.fanout_tails.is_empty());
        }
        assert!(successor.unwrap().now_or_never().is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn chat_task_panic_unblocks_after_fanout_and_wait_for_idle() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let queue = ChatTaskQueue::new(Rc::default());
                let events = Rc::new(RefCell::new(Vec::new()));
                let (entered, running) = oneshot::channel();
                let (release, hold) = oneshot::channel();
                let _fault = test_fault::arm_times("event_wiring.test.fanout", 2);
                queue.schedule_fanout("chat", async move {
                    entered.send(()).unwrap();
                    hold.await?;
                    test_fault::maybe_panic("event_wiring.test.fanout");
                    Ok(())
                });
                running.await.unwrap();
                let failed = queue.after_fanout("chat", || {
                    test_fault::maybe_panic("event_wiring.test.fanout");
                    Ok(())
                });
                let healthy = queue.after_fanout("chat", {
                    let events = events.clone();
                    move || {
                        events.borrow_mut().push("after-fanout");
                        Ok(())
                    }
                });
                let successor = queue.schedule("chat", "terminal lifecycle", {
                    let events = events.clone();
                    async move {
                        events.borrow_mut().push("same-chat successor");
                        Ok(())
                    }
                });
                let other = queue.schedule("other", "independent lifecycle", {
                    let events = events.clone();
                    async move {
                        events.borrow_mut().push("other chat");
                        Ok(())
                    }
                });
                other.await;
                assert_eq!(*events.borrow(), ["other chat"]);
                release.send(()).unwrap();
                tokio::time::timeout(Duration::from_millis(500), async {
                    assert_eq!(
                        failed.await.unwrap_err().to_string(),
                        "Transcript fanout continuation failed"
                    );
                    healthy.await.unwrap();
                    successor.await;
                })
                .await
                .expect("panic must not strand the fanout continuations or successor");
                assert_eq!(
                    *events.borrow(),
                    ["other chat", "after-fanout", "same-chat successor"]
                );
                {
                    // Fail before polling the shutdown future if a regression would spin it.
                    let pending = queue.pending.borrow();
                    assert!(pending.active.is_empty());
                    assert!(pending.chat_tails.is_empty());
                    assert!(pending.fanout_tails.is_empty());
                    assert!(pending.after_fanout.is_empty());
                }
                assert_eq!(
                    queue
                        .wait_for_idle()
                        .now_or_never()
                        .unwrap()
                        .unwrap_err()
                        .to_string(),
                    "server-events: transcript commit fanout panicked",
                );
                queue.wait_for_idle().await.unwrap();
            })
            .await;
    }
}
