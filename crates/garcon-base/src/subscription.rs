//! Owns a listener registration until explicit teardown or drop.

use std::cell::Cell;

#[must_use = "dropping the guard unsubscribes immediately"]
pub struct Subscription(Option<Box<dyn FnOnce()>>);

impl Subscription {
    pub fn new(unsubscribe: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(unsubscribe)))
    }

    /// Adapts interfaces that still expose an unsubscribe closure.
    pub fn into_unsubscribe(self) -> Box<dyn Fn()> {
        let subscription = Cell::new(Some(self));
        Box::new(move || drop(subscription.take()))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.take() {
            unsubscribe();
        }
    }
}
