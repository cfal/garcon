//! Sequential agent event fanout preserves the inline work of synchronous observers.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    error::Error,
    ops::Bound::{Excluded, Unbounded},
    rc::Rc,
};

use garcon_base::subscription::Subscription;

use crate::types::{ExecutionOperationResult, LocalExecutionFuture};

pub enum ListenerWork<'a> {
    Synchronous(ExecutionOperationResult<()>),
    Pending(LocalExecutionFuture<'a>),
}

pub async fn dispatch_listeners_sequentially<'a, Listener>(
    listeners: impl IntoIterator<Item = Listener>,
    mut invoke: impl FnMut(Listener) -> ListenerWork<'a>,
    mut on_error: impl FnMut(&dyn Error),
) {
    for listener in listeners {
        let result = match invoke(listener) {
            ListenerWork::Synchronous(result) => result,
            ListenerWork::Pending(pending) => pending.await,
        };
        if let Err(error) = result {
            on_error(error.as_ref());
        }
    }
}

struct LiveListenerState<T: ?Sized> {
    next_id: u64,
    callbacks: BTreeMap<u64, Rc<T>>,
}

/// An insertion-ordered set whose dispatch can observe removal and insertion across awaits.
pub(crate) struct LiveListeners<T: ?Sized>(Rc<RefCell<LiveListenerState<T>>>);

impl<T: ?Sized> Default for LiveListeners<T> {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(LiveListenerState {
            next_id: 0,
            callbacks: BTreeMap::new(),
        })))
    }
}

impl<T: ?Sized + 'static> LiveListeners<T> {
    pub(crate) fn add_unscoped(&self, listener: Rc<T>) {
        self.insert(listener);
    }

    pub(crate) fn add(&self, listener: Rc<T>) -> Subscription {
        let id = self.insert(listener);
        let state = Rc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(state) = state.upgrade() {
                let removed = state.borrow_mut().callbacks.remove(&id);
                drop(removed);
            }
        })
    }

    fn insert(&self, listener: Rc<T>) -> u64 {
        let mut state = self.0.borrow_mut();
        state
            .callbacks
            .iter()
            .find(|(_, other)| Rc::ptr_eq(other, &listener))
            .map(|(&id, _)| id)
            .unwrap_or_else(|| {
                state.next_id += 1;
                let id = state.next_id;
                state.callbacks.insert(id, listener);
                id
            })
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Rc<T>> {
        let mut last = 0;
        std::iter::from_fn(move || {
            let state = self.0.borrow();
            let (&id, callback) = state.callbacks.range((Excluded(last), Unbounded)).next()?;
            last = id;
            Some(callback.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_dispatch_does_not_skip_the_next_listener_after_removing_the_current_one() {
        let listeners = LiveListeners::default();
        let remove_current = listeners.add(Rc::new(1));
        let remove_next = listeners.add(Rc::new(2));
        let _third = listeners.add(Rc::new(3));
        let mut dispatch = listeners.iter();
        assert_eq!(dispatch.next().as_deref(), Some(&1));
        drop((remove_current, remove_next));
        let _fourth = listeners.add(Rc::new(4));
        assert_eq!(
            dispatch.map(|listener| *listener).collect::<Vec<_>>(),
            [3, 4]
        );
    }
}
