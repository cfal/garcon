//! Insertion-ordered local subscriptions, with snapshot and live dispatch.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    ops::Bound::{Excluded, Unbounded},
    rc::Rc,
};

use crate::subscription::Subscription;

struct Entry<T: ?Sized> {
    listener: Rc<T>,
    subscriptions: usize,
}

struct State<T: ?Sized> {
    last_id: u64,
    entries: BTreeMap<u64, Entry<T>>,
}

pub struct ListenerSet<T: ?Sized>(Rc<RefCell<State<T>>>);

impl<T: ?Sized> Default for ListenerSet<T> {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(State {
            last_id: 0,
            entries: BTreeMap::new(),
        })))
    }
}

impl<T: ?Sized + 'static> ListenerSet<T> {
    /// Registers a separate delivery, even when the same callback is already registered.
    pub fn subscribe(&self, listener: Rc<T>) -> Subscription {
        self.insert(listener, false)
    }

    /// Delivers once per callback, while each registration owns its own lifetime.
    pub fn subscribe_unique(&self, listener: Rc<T>) -> Subscription {
        self.insert(listener, true)
    }

    fn insert(&self, listener: Rc<T>, unique: bool) -> Subscription {
        let id = {
            let mut state = self.0.borrow_mut();
            let existing = if unique {
                state
                    .entries
                    .iter_mut()
                    .find(|(_, entry)| Rc::ptr_eq(&entry.listener, &listener))
            } else {
                None
            };
            if let Some((&id, entry)) = existing {
                entry.subscriptions += 1;
                id
            } else {
                state.last_id += 1;
                let id = state.last_id;
                state.entries.insert(
                    id,
                    Entry {
                        listener,
                        subscriptions: 1,
                    },
                );
                id
            }
        };
        let state = Rc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(state) = state.upgrade() {
                let removed = {
                    let mut state = state.borrow_mut();
                    if let Some(entry) = state.entries.get_mut(&id) {
                        entry.subscriptions -= 1;
                        if entry.subscriptions == 0 {
                            state.entries.remove(&id)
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

    pub fn snapshot(&self) -> Vec<Rc<T>> {
        self.0
            .borrow()
            .entries
            .values()
            .map(|entry| entry.listener.clone())
            .collect()
    }

    /// Follows live Set iteration, even when callbacks add or remove registrations.
    pub fn iter_live(&self) -> impl Iterator<Item = Rc<T>> {
        let mut last = 0;
        std::iter::from_fn(move || {
            let state = self.0.borrow();
            let (&id, entry) = state.entries.range((Excluded(last), Unbounded)).next()?;
            last = id;
            Some(entry.listener.clone())
        })
    }

    pub fn clear(&self) {
        let entries = std::mem::take(&mut self.0.borrow_mut().entries);
        drop(entries);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_registrations_release_independently_and_never_dispatch_twice() {
        for drop_first in [true, false] {
            let listeners = ListenerSet::default();
            let callback = Rc::new(1);
            let first = listeners.subscribe_unique(callback.clone());
            let second = listeners.subscribe_unique(callback);
            let (removed, remaining) = if drop_first {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(listeners.iter_live().count(), 1);
            drop(removed);
            assert_eq!(listeners.iter_live().count(), 1);
            drop(remaining);
            assert_eq!(listeners.iter_live().count(), 0);
        }
    }

    #[test]
    fn snapshot_preserves_duplicates_and_live_dispatch_observes_removal_and_addition() {
        let listeners = ListenerSet::default();
        let callback = Rc::new(1);
        let remove_current = listeners.subscribe(callback.clone());
        let remove_next = listeners.subscribe(callback);
        let _third = listeners.subscribe(Rc::new(3));
        let snapshot = listeners.snapshot();
        let mut dispatch = listeners.iter_live();
        assert_eq!(dispatch.next().as_deref(), Some(&1));
        drop((remove_current, remove_next));
        let _fourth = listeners.subscribe(Rc::new(4));
        assert_eq!(
            dispatch.map(|listener| *listener).collect::<Vec<_>>(),
            [3, 4]
        );
        assert_eq!(
            snapshot
                .into_iter()
                .map(|listener| *listener)
                .collect::<Vec<_>>(),
            [1, 1, 3]
        );
    }

    #[test]
    fn clearing_can_drop_callbacks_owning_other_subscriptions() {
        let listeners: ListenerSet<dyn Fn()> = ListenerSet::default();
        let inner = listeners.subscribe(Rc::new(|| {}));
        let _outer = listeners.subscribe(Rc::new(move || {
            let _ = &inner;
        }));
        listeners.clear();
        assert!(listeners.snapshot().is_empty());
    }
}
