use std::rc::Rc;

use garcon_base::subscription::Subscription;
use garcon_chats::{
    carryover::prepared_store::PreparedCarryoverStore,
    store::{ChatRegistry, RegistryEvent},
    token_fitting::client::TokenFittingWorker,
};

pub(super) struct CarryoverLifecycle {
    _subscription: Subscription,
    pub(super) prepared: Rc<PreparedCarryoverStore>,
    pub(super) fitting: Rc<TokenFittingWorker>,
}

impl CarryoverLifecycle {
    pub(super) fn start(registry: &Rc<ChatRegistry>) -> Rc<Self> {
        Rc::new_cyclic(|owner: &std::rc::Weak<Self>| {
            let weak = owner.clone();
            let subscription = registry.subscribe(Rc::new(move |event| {
                if let RegistryEvent::ChatRemoved(id, _) = event
                    && let Some(lifecycle) = weak.upgrade()
                {
                    lifecycle.prepared.discard(id.as_str());
                }
                Ok(())
            }));
            Self {
                _subscription: subscription,
                prepared: Rc::default(),
                fitting: Rc::default(),
            }
        })
    }

    pub(super) fn close(&self) {
        self.fitting.close();
    }
}

impl Drop for CarryoverLifecycle {
    fn drop(&mut self) {
        self.close();
    }
}
