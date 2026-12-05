//! Insertion-ordered subscriptions with snapshot and live dispatch.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    ops::Bound::{Excluded, Unbounded},
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use crate::subscription::{SendSubscription, Subscription};

struct Entry<C> {
    listener: C,
    subscriptions: usize,
}

struct State<C> {
    last_id: u64,
    entries: BTreeMap<u64, Entry<C>>,
}

impl<C> Default for State<C> {
    fn default() -> Self {
        Self {
            last_id: 0,
            entries: BTreeMap::new(),
        }
    }
}

impl<C: Clone> State<C> {
    fn insert(&mut self, listener: C, equal: Option<fn(&C, &C) -> bool>) -> u64 {
        if let Some(equal) = equal
            && let Some((&id, entry)) = self
                .entries
                .iter_mut()
                .find(|(_, entry)| equal(&entry.listener, &listener))
        {
            entry.subscriptions += 1;
            return id;
        }
        self.last_id += 1;
        let id = self.last_id;
        self.entries.insert(
            id,
            Entry {
                listener,
                subscriptions: 1,
            },
        );
        id
    }

    fn unsubscribe(&mut self, id: u64) -> Option<Entry<C>> {
        let entry = self.entries.get_mut(&id)?;
        entry.subscriptions -= 1;
        if entry.subscriptions == 0 {
            self.entries.remove(&id)
        } else {
            None
        }
    }

    fn snapshot(&self) -> Vec<C> {
        self.entries
            .values()
            .map(|entry| entry.listener.clone())
            .collect()
    }

    fn next(&self, last: u64) -> Option<(u64, C)> {
        let (&id, entry) = self.entries.range((Excluded(last), Unbounded)).next()?;
        Some((id, entry.listener.clone()))
    }
}

fn live<C>(mut next: impl FnMut(u64) -> Option<(u64, C)>) -> impl Iterator<Item = C> {
    let mut last = 0;
    std::iter::from_fn(move || {
        let (id, listener) = next(last)?;
        last = id;
        Some(listener)
    })
}

pub struct ListenerSet<T: ?Sized>(Rc<RefCell<State<Rc<T>>>>);

impl<T: ?Sized> Default for ListenerSet<T> {
    fn default() -> Self {
        Self(Rc::default())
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
        let id = self
            .0
            .borrow_mut()
            .insert(listener, unique.then_some(Rc::ptr_eq));
        let state = Rc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(state) = state.upgrade() {
                let removed = state.borrow_mut().unsubscribe(id);
                drop(removed);
            }
        })
    }

    pub fn snapshot(&self) -> Vec<Rc<T>> {
        self.0.borrow().snapshot()
    }

    /// Follows live Set iteration, even when callbacks add or remove registrations.
    pub fn iter_live(&self) -> impl Iterator<Item = Rc<T>> {
        live(|last| self.0.borrow().next(last))
    }

    pub fn clear(&self) {
        let entries = std::mem::take(&mut self.0.borrow_mut().entries);
        drop(entries);
    }
}

/// The shared counterpart to [`ListenerSet`]. Callbacks run outside the registry lock.
/// Removing a registration prevents future fetches, but a callback already
/// fetched by another thread can still run or finish after removal returns.
pub struct SendListenerSet<T: ?Sized>(Arc<Mutex<State<Arc<T>>>>);

impl<T: ?Sized> Default for SendListenerSet<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<T: ?Sized + Send + Sync + 'static> SendListenerSet<T> {
    fn state(&self) -> MutexGuard<'_, State<Arc<T>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn subscribe(&self, listener: Arc<T>) -> SendSubscription {
        self.insert(listener, false)
    }

    pub fn subscribe_unique(&self, listener: Arc<T>) -> SendSubscription {
        self.insert(listener, true)
    }

    fn insert(&self, listener: Arc<T>, unique: bool) -> SendSubscription {
        let id = self.state().insert(listener, unique.then_some(Arc::ptr_eq));
        let state = Arc::downgrade(&self.0);
        SendSubscription::new(move || {
            if let Some(state) = state.upgrade() {
                let removed = state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .unsubscribe(id);
                drop(removed);
            }
        })
    }

    pub fn snapshot(&self) -> Vec<Arc<T>> {
        self.state().snapshot()
    }

    pub fn iter_live(&self) -> impl Iterator<Item = Arc<T>> {
        live(|last| self.state().next(last))
    }

    pub fn clear(&self) {
        let entries = std::mem::take(&mut self.state().entries);
        drop(entries);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_listener_can_be_registered_delivered_and_retired_on_different_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        type Callback = dyn Fn() + Send + Sync;
        assert_send_sync::<SendListenerSet<Callback>>();
        let listeners = SendListenerSet::<Callback>::default();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let (first, second) = scope
                .spawn(|| {
                    let callback: Arc<Callback> =
                        Arc::new(move || send.send(std::thread::current().id()).unwrap());
                    (
                        listeners.subscribe_unique(callback.clone()),
                        listeners.subscribe_unique(callback),
                    )
                })
                .join()
                .unwrap();
            assert_eq!(listeners.snapshot().len(), 1);
            drop(first);
            let delivering = scope
                .spawn(|| {
                    for listener in listeners.iter_live() {
                        listener();
                    }
                    std::thread::current().id()
                })
                .join()
                .unwrap();
            assert_eq!(receive.try_iter().collect::<Vec<_>>(), [delivering]);
            drop(second);
            assert!(listeners.snapshot().is_empty());
        });
    }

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

    #[test]
    fn shared_clear_and_unsubscribe_drop_nested_registrations_outside_the_mutex() {
        for clear in [true, false] {
            let listeners = SendListenerSet::<dyn Fn() + Send + Sync>::default();
            let nested = Arc::new(Mutex::new(Some(listeners.subscribe(Arc::new(|| {})))));
            let teardown = Mutex::new(SendSubscription::new({
                let nested = nested.clone();
                let state = Arc::downgrade(&listeners.0);
                move || {
                    let state = state.upgrade().unwrap();
                    // If a mutant holds the lock, leave the nested guard for the
                    // assertion instead of deadlocking on its destructor.
                    let unlocked = state.try_lock().is_ok();
                    if unlocked {
                        let registered = nested.lock().unwrap().take();
                        drop(registered);
                    }
                }
            }));
            let outer = listeners.subscribe(Arc::new(move || {
                let _ = &teardown;
            }));
            if clear {
                listeners.clear();
            }
            drop(outer);
            assert!(
                nested.lock().unwrap().is_none(),
                "callback dropped while the listener registry was locked"
            );
            assert!(listeners.snapshot().is_empty());
        }
    }
}
