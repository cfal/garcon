use std::{cell::Cell, rc::Rc};

use garcon_base::subscription::Subscription;
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    carryover::{
        garbage_collector::{CarryOverGarbageCollector, CarryOverGarbageCollectorDeps},
        prepared_store::PreparedCarryoverStore,
        transcript_store::{CarryOverStoreError, CarryOverTranscriptStore},
    },
    store::{ChatRegistry, RegistryEvent},
    token_fitting::client::TokenFittingWorker,
};

pub(super) struct CarryoverLifecycle {
    _subscription: Subscription,
    collector: CarryOverGarbageCollector,
    pub(super) prepared: Rc<PreparedCarryoverStore>,
    pub(super) fitting: Rc<TokenFittingWorker>,
    quiescing: Cell<bool>,
}

impl CarryoverLifecycle {
    pub(super) async fn start(
        registry: &Rc<ChatRegistry>,
        journal: &Rc<AgentOwnershipJournal>,
        archive: &CarryOverTranscriptStore,
    ) -> Result<Rc<Self>, CarryOverStoreError> {
        let collector = CarryOverGarbageCollector::new(CarryOverGarbageCollectorDeps {
            registry_segments: Rc::new({
                let registry = registry.clone();
                move || {
                    registry
                        .list_all_chats()
                        .into_values()
                        .flat_map(|entry| entry.carry_over_segments)
                        .collect()
                }
            }),
            journal_roots: Rc::new({
                let journal = journal.clone();
                move || journal.roots().into_iter().collect()
            }),
            store: archive.clone(),
        });
        collector.initialize().await?;
        let lifecycle = Rc::new_cyclic(|owner: &std::rc::Weak<Self>| {
            let weak = owner.clone();
            let subscription = registry.subscribe(Rc::new(move |event| {
                if let RegistryEvent::ChatRemoved(id, _) = event
                    && let Some(lifecycle) = weak.upgrade()
                {
                    lifecycle.prepared.discard(id.as_str());
                    if !lifecycle.quiescing.get() {
                        lifecycle.collector.schedule();
                    }
                }
                Ok(())
            }));
            Self {
                _subscription: subscription,
                collector,
                prepared: Rc::default(),
                fitting: Rc::default(),
                quiescing: Cell::new(false),
            }
        });
        Ok(lifecycle)
    }

    pub(super) fn quiesce(&self) {
        self.quiescing.set(true);
        self.collector.shutdown();
    }

    pub(super) fn close(&self) {
        self.quiesce();
        self.fitting.close();
    }

    pub(super) async fn drain(&self) {
        self.collector.drain().await;
    }
}

impl Drop for CarryoverLifecycle {
    fn drop(&mut self) {
        self.close();
    }
}
