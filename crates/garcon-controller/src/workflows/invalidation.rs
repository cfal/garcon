use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use garcon_base::tracked_tasks::TrackedTasks;
use garcon_contract::ws_revision_invalidations::WorkflowsInvalidatedMessage;
use garcon_http::ws::{BrowserSockets, CHAT_TOPIC};
use garcon_stores::workflows::{WorkflowJournal, service::RevisionSubscription};

const INVALIDATION_WINDOW: Duration = Duration::from_millis(100);

type Publish = dyn Fn(Vec<u8>);

pub(super) struct WorkflowInvalidation {
    state: Rc<InvalidationState>,
    subscription: RefCell<Option<RevisionSubscription>>,
}

impl WorkflowInvalidation {
    pub(super) fn attach(journal: &WorkflowJournal, sockets: &Rc<BrowserSockets>) -> Self {
        let sockets = Rc::downgrade(sockets);
        Self::attach_to(
            journal,
            Rc::new(move |payload| {
                if let Some(sockets) = sockets.upgrade() {
                    sockets.publish(CHAT_TOPIC, &payload.into());
                }
            }),
        )
    }

    pub(super) fn attach_to(journal: &WorkflowJournal, publish: Rc<Publish>) -> Self {
        let state = InvalidationState::new(publish);
        let subscription = journal.subscribe_revision(Rc::new({
            let state = Rc::downgrade(&state);
            move |revision| {
                if let Some(state) = state.upgrade() {
                    state.record(revision);
                }
            }
        }));
        Self {
            state,
            subscription: RefCell::new(Some(subscription)),
        }
    }

    pub(super) fn request_refresh(&self, revision: u64) {
        self.state.record(revision);
    }

    pub(super) fn seal(&self) {
        self.state.seal();
        self.subscription.borrow_mut().take();
    }

    pub(super) async fn close(&self) {
        self.seal();
        self.state.tasks.wait().await;
    }
}

impl Drop for WorkflowInvalidation {
    fn drop(&mut self) {
        self.state.seal();
    }
}

struct InvalidationState {
    publish: Rc<Publish>,
    pending: Cell<Option<u64>>,
    armed: Cell<bool>,
    sealed: Cell<bool>,
    tasks: TrackedTasks,
}

impl InvalidationState {
    fn new(publish: Rc<Publish>) -> Rc<Self> {
        Rc::new(Self {
            publish,
            pending: Cell::new(None),
            armed: Cell::new(false),
            sealed: Cell::new(false),
            tasks: TrackedTasks::default(),
        })
    }

    fn record(self: &Rc<Self>, revision: u64) {
        if self.sealed.get() {
            return;
        }
        let pending = self
            .pending
            .get()
            .map_or(revision, |current| current.max(revision));
        self.pending.set(Some(pending));
        self.arm();
    }

    fn arm(self: &Rc<Self>) {
        if self.sealed.get() || self.armed.replace(true) {
            return;
        }
        let deadline = tokio::time::Instant::now() + INVALIDATION_WINDOW;
        let state = Rc::downgrade(self);
        self.tasks.spawn_local(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(state) = state.upgrade() {
                state.flush();
            }
        });
    }

    fn flush(self: &Rc<Self>) {
        self.armed.set(false);
        if self.sealed.get() {
            self.pending.set(None);
            return;
        }
        let Some(revision) = self.pending.take() else {
            return;
        };
        if let Ok(payload) = serde_json::to_vec(&WorkflowsInvalidatedMessage::new(revision)) {
            (self.publish)(payload);
        }
        if self.pending.get().is_some() {
            self.arm();
        }
    }

    fn seal(&self) {
        self.sealed.set(true);
        self.pending.set(None);
        self.armed.set(false);
        self.tasks.cancel();
        self.tasks.close();
    }
}

#[cfg(test)]
mod tests;
