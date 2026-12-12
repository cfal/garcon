use std::{cell::RefCell, collections::HashMap, future::pending, rc::Rc, time::Duration};

use garcon_ledger::contracts::LedgerPermissionLifecycle;
use tokio::{sync::Notify, time::Instant};

const MAX_TRACKED_PERMISSIONS: usize = 32;

#[derive(Clone)]
pub struct ManagedPermissionWatch(Rc<PermissionWatch>);

struct PermissionWatch {
    timeout: Duration,
    state: RefCell<PermissionState>,
    changed: Notify,
}

#[derive(Default)]
struct PermissionState {
    view: Option<String>,
    unresolved: HashMap<String, Instant>,
    expired: bool,
    observation_lost: bool,
    settled: bool,
    provider_terminal_committed: bool,
}

impl ManagedPermissionWatch {
    pub fn new(timeout: Duration) -> Self {
        Self(Rc::new(PermissionWatch {
            timeout,
            state: RefCell::default(),
            changed: Notify::new(),
        }))
    }

    pub fn observe(&self, view: &str, row: &LedgerPermissionLifecycle) {
        let mut state = self.0.state.borrow_mut();
        let now = Instant::now();
        state.expire_at(now);
        if state.expired
            || state.settled
            || state.view.as_deref().is_some_and(|current| current != view)
        {
            return;
        }
        match row {
            LedgerPermissionLifecycle::Requested {
                permission_occurrence_id: id,
                ..
            } => {
                state.view.get_or_insert_with(|| view.to_owned());
                if !state.unresolved.contains_key(id) {
                    if state.unresolved.len() == MAX_TRACKED_PERMISSIONS {
                        state.observation_lost = true;
                    } else {
                        state.unresolved.insert(id.clone(), now + self.0.timeout);
                    }
                }
            }
            LedgerPermissionLifecycle::Resolved {
                permission_occurrence_id: id,
                ..
            }
            | LedgerPermissionLifecycle::Cancelled {
                permission_occurrence_id: id,
                ..
            }
            | LedgerPermissionLifecycle::Expired {
                permission_occurrence_id: id,
            } => {
                state.unresolved.remove(id);
            }
        }
        self.0.changed.notify_one();
    }

    pub(super) fn settle(&self, uncertain: bool) {
        let mut state = self.0.state.borrow_mut();
        state.expire_at(Instant::now());
        state.observation_lost |=
            uncertain && !state.provider_terminal_committed && !state.unresolved.is_empty();
        state.settled = true;
        state.unresolved.clear();
        self.0.changed.notify_one();
    }

    pub(super) fn record_provider_terminal_commit(&self) {
        self.0.state.borrow_mut().provider_terminal_committed = true;
    }

    pub fn provider_terminal_committed(&self) -> bool {
        self.0.state.borrow().provider_terminal_committed
    }

    pub fn observation_lost(&self) -> bool {
        self.0.state.borrow().observation_lost
    }

    pub fn expired(&self) -> bool {
        let mut state = self.0.state.borrow_mut();
        state.expire_at(Instant::now());
        state.expired || state.observation_lost
    }

    pub async fn wait_expired(&self) {
        loop {
            if self.expired() {
                return;
            }
            let (settled, deadline) = {
                let state = self.0.state.borrow();
                (state.settled, state.unresolved.values().min().copied())
            };
            if settled {
                return pending().await;
            }
            if let Some(deadline) = deadline {
                tokio::select! {
                    () = self.0.changed.notified() => {}
                    () = tokio::time::sleep_until(deadline) => {}
                }
            } else {
                self.0.changed.notified().await;
            }
        }
    }
}

impl PermissionState {
    fn expire_at(&mut self, now: Instant) {
        self.expired |= self.unresolved.values().any(|deadline| *deadline <= now);
    }
}
