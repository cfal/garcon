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
    callbacks: BTreeMap<u64, LiveListener<T>>,
}

struct LiveListener<T: ?Sized> {
    callback: Rc<T>,
    scoped: usize,
    unscoped: bool,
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
        self.insert(listener, false);
    }

    pub(crate) fn add(&self, listener: Rc<T>) -> Subscription {
        let id = self.insert(listener, true);
        let state = Rc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(state) = state.upgrade() {
                let removed = {
                    let mut state = state.borrow_mut();
                    if let Some(entry) = state.callbacks.get_mut(&id) {
                        entry.scoped -= 1;
                        if entry.scoped == 0 && !entry.unscoped {
                            state.callbacks.remove(&id)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                drop(removed);
            }
        })
    }

    fn insert(&self, listener: Rc<T>, scoped: bool) -> u64 {
        let mut state = self.0.borrow_mut();
        if let Some((&id, entry)) = state
            .callbacks
            .iter_mut()
            .find(|(_, entry)| Rc::ptr_eq(&entry.callback, &listener))
        {
            entry.scoped += usize::from(scoped);
            entry.unscoped |= !scoped;
            return id;
        }
        state.next_id += 1;
        let id = state.next_id;
        state.callbacks.insert(
            id,
            LiveListener {
                callback: listener,
                scoped: usize::from(scoped),
                unscoped: !scoped,
            },
        );
        id
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Rc<T>> {
        let mut last = 0;
        std::iter::from_fn(move || {
            let state = self.0.borrow();
            let (&id, callback) = state.callbacks.range((Excluded(last), Unbounded)).next()?;
            last = id;
            Some(callback.callback.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_either_scoped_registration_keeps_the_other_live() {
        for drop_first in [true, false] {
            let listeners = LiveListeners::default();
            let callback = Rc::new(1);
            let first = listeners.add(callback.clone());
            let second = listeners.add(callback);
            let (removed, remaining) = if drop_first {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(listeners.iter().count(), 1);
            drop(removed);
            assert_eq!(listeners.iter().count(), 1);
            drop(remaining);
            assert_eq!(listeners.iter().count(), 0);
        }
    }

    #[test]
    fn a_scoped_guard_cannot_remove_an_unscoped_registration_in_either_order() {
        for scoped_first in [true, false] {
            let listeners = LiveListeners::default();
            let callback = Rc::new(1);
            if !scoped_first {
                listeners.add_unscoped(callback.clone());
            }
            let guard = listeners.add(callback.clone());
            if scoped_first {
                listeners.add_unscoped(callback);
            }
            assert_eq!(listeners.iter().count(), 1);
            drop(guard);
            assert_eq!(listeners.iter().count(), 1);
        }
    }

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
