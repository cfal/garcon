use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct ScriptProbe {
    active: RefCell<Option<Rc<Run>>>,
    closed: Cell<bool>,
    ready: Cell<Option<bool>>,
}

struct Run {
    cancelled: Arc<AtomicBool>,
    result: Shared<LocalBoxFuture<'static, bool>>,
    listeners: Cell<usize>,
}

struct Listener(Rc<Run>);

impl Drop for Listener {
    fn drop(&mut self) {
        let remaining = self.0.listeners.get() - 1;
        self.0.listeners.set(remaining);
        if remaining == 0 && self.0.result.peek().is_none() {
            self.0.cancelled.store(true, Ordering::Release);
        }
    }
}

impl ScriptProbe {
    pub(super) fn ready(&self) -> bool {
        self.ready.get().unwrap_or(false)
    }

    pub(super) fn invalidate(&self) {
        self.ready.set(None);
        if let Some(run) = self.active.borrow().as_ref() {
            run.cancelled.store(true, Ordering::Release);
        }
    }

    pub(super) fn close(&self) {
        self.closed.set(true);
        self.invalidate();
    }

    pub(super) async fn join(&self) {
        let active = self.active.borrow().clone();
        if let Some(run) = active {
            run.result.clone().await;
        }
    }

    pub(super) async fn refresh(
        &self,
        signal: Option<&CancellationToken>,
        check: impl FnOnce(Arc<AtomicBool>) -> bool + Send + 'static,
    ) -> Option<bool> {
        let wait = self.wait(check);
        if let Some(signal) = signal {
            tokio::select! {
                biased;
                () = signal.cancelled() => None,
                ready = wait => ready,
            }
        } else {
            wait.await
        }
    }

    async fn wait(
        &self,
        check: impl FnOnce(Arc<AtomicBool>) -> bool + Send + 'static,
    ) -> Option<bool> {
        let mut run = loop {
            if self.closed.get() {
                return None;
            }
            let active = self.active.borrow().clone();
            if let Some(run) = active
                && run.result.peek().is_none()
            {
                if run.cancelled.load(Ordering::Acquire) {
                    run.result.clone().await;
                    continue;
                }
                break run;
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            let flag = cancelled.clone();
            let task = tokio::task::spawn_blocking(move || check(flag));
            let run = Rc::new(Run {
                cancelled,
                result: task
                    .map(|result| result.unwrap_or(false))
                    .boxed_local()
                    .shared(),
                listeners: Cell::new(0),
            });
            self.active.replace(Some(run.clone()));
            break run;
        };
        loop {
            run.listeners.set(run.listeners.get() + 1);
            let _listener = Listener(run.clone());
            let ready = run.result.clone().await;
            if run.cancelled.load(Ordering::Acquire) || self.closed.get() {
                return None;
            }
            let current = self.active.borrow().clone()?;
            if Rc::ptr_eq(&current, &run) {
                self.ready.set(Some(ready));
                return Some(ready);
            }
            if current.cancelled.load(Ordering::Acquire) {
                return self.ready.get();
            }
            run = current;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn cancelling_one_listener_preserves_the_other_and_shutdown_joins_the_probe() {
        let probe = ScriptProbe::default();
        let signal = CancellationToken::new();
        let (release, blocked) = oneshot::channel();
        let mut first = Box::pin(probe.refresh(Some(&signal), move |cancelled| {
            blocked.blocking_recv().unwrap();
            !cancelled.load(Ordering::Acquire)
        }));
        assert!(futures::poll!(&mut first).is_pending());
        let mut second = Box::pin(probe.refresh(None, |_| false));
        assert!(futures::poll!(&mut second).is_pending());
        signal.cancel();
        assert_eq!(first.await, None);
        release.send(()).unwrap();
        assert_eq!(second.await, Some(true));
        assert!(probe.ready());

        let (release, blocked) = oneshot::channel();
        let (exited, exit) = oneshot::channel();
        let mut third = Box::pin(probe.refresh(None, move |cancelled| {
            blocked.blocking_recv().unwrap();
            exited.send(cancelled.load(Ordering::Acquire)).unwrap();
            true
        }));
        assert!(futures::poll!(&mut third).is_pending());
        probe.close();
        let mut join = Box::pin(probe.join());
        assert!(futures::poll!(&mut join).is_pending());
        release.send(()).unwrap();
        join.await;
        assert!(exit.await.unwrap());
        assert_eq!(third.await, None);
        assert!(!probe.ready());
        assert_eq!(probe.refresh(None, |_| true).await, None);
    }

    #[tokio::test]
    async fn delayed_listener_joins_the_new_probe_without_republishing_the_old_result() {
        let probe = ScriptProbe::default();
        for replacement in [true, false] {
            let (release, blocked) = oneshot::channel();
            let mut first = Box::pin(probe.refresh(None, move |_| {
                blocked.blocking_recv().unwrap();
                true
            }));
            assert!(futures::poll!(&mut first).is_pending());
            let mut delayed = Box::pin(probe.refresh(None, |_| false));
            assert!(futures::poll!(&mut delayed).is_pending());
            release.send(()).unwrap();
            assert_eq!(first.await, Some(true));

            let (release, blocked) = oneshot::channel();
            let mut third = Box::pin(probe.refresh(None, move |_| {
                blocked.blocking_recv().unwrap();
                replacement
            }));
            assert!(futures::poll!(&mut third).is_pending());
            assert!(futures::poll!(&mut delayed).is_pending());
            release.send(()).unwrap();
            assert_eq!(third.await, Some(replacement));
            assert_eq!(delayed.await, Some(replacement));
            assert_eq!(probe.ready(), replacement);
        }
    }

    #[tokio::test]
    async fn abandoning_the_last_listener_cancels_before_replacement() {
        let probe = ScriptProbe::default();
        let (release, blocked) = oneshot::channel();
        let (finished, mut outcome) = oneshot::channel();
        let mut first = Box::pin(probe.refresh(None, move |cancelled| {
            blocked.blocking_recv().unwrap();
            finished.send(cancelled.load(Ordering::Acquire)).unwrap();
            true
        }));
        assert!(futures::poll!(&mut first).is_pending());
        drop(first);
        let mut next = Box::pin(probe.refresh(None, move |_| outcome.try_recv().unwrap()));
        assert!(futures::poll!(&mut next).is_pending());
        release.send(()).unwrap();
        assert_eq!(next.await, Some(true));
    }
}
