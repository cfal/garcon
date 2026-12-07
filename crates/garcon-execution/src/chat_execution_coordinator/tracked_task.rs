//! The completion every dispatched task and Stop reports to its waiters.

use super::*;

pub(super) struct TrackedTask<T: Clone> {
    pub(super) done: watch::Sender<Option<Result<T, AdmissionAbortReason>>>,
    pub(super) waiters: Cell<usize>,
}

impl<T: Clone> TrackedTask<T> {
    pub(super) fn new() -> Self {
        Self {
            done: watch::Sender::new(None),
            waiters: Cell::new(0),
        }
    }

    pub(super) async fn wait(&self) -> ExecutionOperationResult<T> {
        struct Waiting<'a>(&'a Cell<usize>);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        self.waiters.set(self.waiters.get() + 1);
        let waiting = Waiting(&self.waiters);
        let mut receiver = self.done.subscribe();
        // INFALLIBLE: the waiter retains the sender and waits only for a completed result.
        let result = receiver
            .wait_for(Option::is_some)
            .await
            .expect("tracked task sender remains alive")
            .clone()
            .expect("tracked task completed");
        drop(waiting);
        result.map_err(shared_error)
    }
}

pub(super) struct TrackedTaskGuard<T: Clone, F: FnOnce(&Rc<TrackedTask<T>>)> {
    tracked: Rc<TrackedTask<T>>,
    remove: Option<F>,
    settled: bool,
}

impl<T: Clone, F: FnOnce(&Rc<TrackedTask<T>>)> TrackedTaskGuard<T, F> {
    pub(super) fn new(tracked: Rc<TrackedTask<T>>, remove: F) -> Self {
        Self {
            tracked,
            remove: Some(remove),
            settled: false,
        }
    }

    pub(super) fn remove(&mut self) {
        if let Some(remove) = self.remove.take() {
            remove(&self.tracked);
        }
    }

    pub(super) fn finish(mut self, result: ExecutionOperationResult<T>) {
        self.tracked
            .done
            .send_replace(Some(result.map_err(Rc::new)));
        self.settled = true;
    }
}

impl<T: Clone, F: FnOnce(&Rc<TrackedTask<T>>)> Drop for TrackedTaskGuard<T, F> {
    fn drop(&mut self) {
        if !self.settled {
            // Waiters keep a sender alive even after the map entry is gone.
            self.tracked
                .done
                .send_replace(Some(Err(Rc::new(contained_panic_error().into()))));
        }
        self.remove();
    }
}
