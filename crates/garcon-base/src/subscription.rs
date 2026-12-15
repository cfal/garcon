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
}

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
        cell::Cell,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    #[test]
    fn subscription_unsubscribes_once_when_dropped() {
        let count = Rc::new(Cell::new(0));
        let subscription = Subscription::new({
            let count = count.clone();
            move || count.set(count.get() + 1)
        });
        assert_eq!(count.get(), 0);
        drop(subscription);
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn send_subscription_is_send_and_unsubscribes_once_when_dropped_on_another_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<SendSubscription>();
        let count = Arc::new(AtomicUsize::new(0));
        let subscription = SendSubscription::new({
            let count = count.clone();
            move || {
                count.fetch_add(1, Ordering::Relaxed);
            }
        });
        thread::scope(|scope| {
            scope.spawn(move || drop(subscription));
        });
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }
}
