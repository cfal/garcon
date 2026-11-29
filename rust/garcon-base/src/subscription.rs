//! Releases subscriptions whose APIs return a plain unsubscribe closure.

use std::{cell::RefCell, rc::Rc};

/// A listener registration retained by its publisher unless scoped to a guard.
pub struct ListenerRegistration(Box<dyn FnOnce()>);

impl ListenerRegistration {
    pub fn into_subscription(self) -> Subscription {
        Subscription(Some(self.0))
    }
}

pub fn unsubscribe_from<T: ?Sized + 'static>(
    listeners: &Rc<RefCell<Vec<Rc<T>>>>,
    listener: &Rc<T>,
) -> ListenerRegistration {
    let listeners = Rc::downgrade(listeners);
    let listener = Rc::downgrade(listener);
    ListenerRegistration(Box::new(move || {
        if let (Some(listeners), Some(listener)) = (listeners.upgrade(), listener.upgrade()) {
            listeners
                .borrow_mut()
                .retain(|current| !Rc::ptr_eq(current, &listener));
        }
    }))
}

#[must_use = "dropping the guard unsubscribes immediately"]
pub struct Subscription(Option<Box<dyn FnOnce()>>);

impl Subscription {
    pub fn new(unsubscribe: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(unsubscribe)))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.take() {
            unsubscribe();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_subscription_releases_only_its_listener() {
        let first: Rc<dyn Fn()> = Rc::new(|| {});
        let second: Rc<dyn Fn()> = Rc::new(|| {});
        let listeners = Rc::new(RefCell::new(vec![first.clone(), second.clone()]));
        let guard = unsubscribe_from(&listeners, &first).into_subscription();
        let weak_first = Rc::downgrade(&first);
        drop(first);
        drop(guard);
        assert!(weak_first.upgrade().is_none());
        let retained = listeners.borrow();
        assert_eq!(retained.len(), 1);
        assert!(Rc::ptr_eq(&retained[0], &second));
    }
}
