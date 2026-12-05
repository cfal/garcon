//! Owns a listener registration until explicit teardown or drop.

use std::cell::Cell;
use std::sync::{Mutex, PoisonError};

#[must_use = "dropping the guard unsubscribes immediately"]
pub struct Subscription {
    _unsubscribe: Unsubscribe<Box<dyn FnOnce()>>,
}

impl Subscription {
    pub fn new(unsubscribe: impl FnOnce() + 'static) -> Self {
        Self {
            _unsubscribe: Unsubscribe(Some(Box::new(unsubscribe))),
        }
    }

    /// Adapts interfaces that still expose an unsubscribe closure.
    pub fn into_unsubscribe(self) -> Box<dyn Fn()> {
        let subscription = Cell::new(Some(self));
        Box::new(move || drop(subscription.take()))
    }
}

/// Owns a registration whose teardown can move to another thread.
/// Teardown removes future dispatches; it does not wait for an invocation that
/// another thread already fetched. A losing concurrent call to the function
/// returned by [`Self::into_unsubscribe`] does not wait for the winning teardown.
#[must_use = "dropping the guard unsubscribes immediately"]
pub struct SendSubscription {
    _unsubscribe: Unsubscribe<Box<dyn FnOnce() + Send>>,
}

impl SendSubscription {
    pub fn new(unsubscribe: impl FnOnce() + Send + 'static) -> Self {
        Self {
            _unsubscribe: Unsubscribe(Some(Box::new(unsubscribe))),
        }
    }

    pub fn into_unsubscribe(self) -> Box<dyn Fn() + Send + Sync> {
        let subscription = Mutex::new(Some(self));
        Box::new(move || {
            let removed = subscription
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            drop(removed);
        })
    }
}

struct Unsubscribe<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for Unsubscribe<F> {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.take() {
            unsubscribe();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            Arc, Barrier,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    #[test]
    fn send_unsubscribe_runs_once_when_two_threads_call_it() {
        fn assert_send<T: Send>() {}
        assert_send::<SendSubscription>();
        let count = Arc::new(AtomicUsize::new(0));
        let once = SendSubscription::new({
            let count = count.clone();
            move || {
                count.fetch_add(1, Ordering::Relaxed);
            }
        })
        .into_unsubscribe();
        let start = Barrier::new(2);
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    start.wait();
                    once();
                });
            }
        });
        drop(once);
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }
}
