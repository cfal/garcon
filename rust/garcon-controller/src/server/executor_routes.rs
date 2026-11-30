use std::{cell::RefCell, rc::Rc};

use garcon_base::{
    event_loop::{microtask_hop, spawn_started},
    log::{Logger, create_logger},
    subscription::Subscription,
};
use garcon_chats::agent_ownership_journal::AgentOwnershipJournal;
use garcon_contract::ws_events::ExecutorsChangedMessage;
use garcon_execution::executor_manager::ExecutorManager;
use garcon_http::ws::{BrowserSockets, CHAT_TOPIC};
use garcon_stores::{
    api_providers::assignments::ApiProviderAssignmentStore, settings::SettingsStore,
};
use tokio_util::task::TaskTracker;

pub(super) struct ExecutorChanges {
    subscription: Subscription,
    tasks: TaskTracker,
}

impl ExecutorChanges {
    pub(super) fn observe(
        manager: &Rc<ExecutorManager>,
        sockets: &Rc<BrowserSockets>,
        settings: Rc<SettingsStore>,
        assignments: Rc<ApiProviderAssignmentStore>,
        ownership: Rc<AgentOwnershipJournal>,
    ) -> Self {
        let initial = manager
            .config
            .list()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        let configured: RefCell<Vec<String>> = RefCell::new(initial);
        let current = Rc::downgrade(manager);
        let sockets = Rc::downgrade(sockets);
        let logger = create_logger("executors");
        let tasks = TaskTracker::new();
        let unsubscribe = manager.on_changed(Rc::new({
            let tasks = tasks.clone();
            move || {
                let Some(manager) = current.upgrade() else {
                    return;
                };
                let ids: Vec<_> = manager
                    .config
                    .list()
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect();
                let previous = configured.replace(ids.clone());
                for removed in previous.into_iter().filter(|id| !ids.contains(id)) {
                    let (settings, assignments, ownership, ids, logger) = (
                        settings.clone(),
                        assignments.clone(),
                        ownership.clone(),
                        ids.clone(),
                        logger.clone(),
                    );
                    spawn_started(tasks.track_future(async move {
                        tokio::join!(
                            async {
                                if let Err(error) = settings.forget_executor(&removed).await {
                                    microtask_hop().await;
                                    logger.warn(&format!(
                                        "Could not prune executor preferences: {error}"
                                    ));
                                }
                            },
                            async {
                                if let Err(error) = assignments.prune(ids).await {
                                    microtask_hop().await;
                                    logger.warn(&format!(
                                        "Could not prune provider assignments: {error}"
                                    ));
                                }
                            },
                            async {
                                if let Err(error) =
                                    ownership.retire_removed_executor(&removed).await
                                {
                                    microtask_hop().await;
                                    logger.warn(&format!(
                                        "Could not retire removed-executor cleanup: {error}"
                                    ));
                                }
                            },
                        );
                    }));
                }
                if let Some(sockets) = sockets.upgrade() {
                    match serde_json::to_vec(&ExecutorsChangedMessage::new(manager.list_wire())) {
                        Ok(payload) => {
                            sockets.publish(CHAT_TOPIC, &payload.into());
                        }
                        Err(error) => {
                            logger.error(&format!("Could not serialize executor changes: {error}"))
                        }
                    }
                }
            }
        }));
        Self {
            subscription: unsubscribe,
            tasks,
        }
    }

    pub(super) async fn stop(self) {
        drop(self.subscription);
        self.tasks.close();
        self.tasks.wait().await;
    }

    #[cfg(test)]
    pub(super) fn tasks(&self) -> &TaskTracker {
        &self.tasks
    }
}
