use std::{error::Error, rc::Rc};

use garcon_base::{log::Logger, subscription::Subscription};
use garcon_http::{routes::auth::AuthRoutes, ws::ExecutorSockets};
use garcon_stores::{
    chat_canvas::store::CanvasStore, executors::config_store::ExecutorConfigStore,
    tickets::setup::TicketRuntime,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::{CatalogConfiguration, ProviderConfiguration, SHUTDOWN_TIMEOUT, executor_routes};
use crate::{
    chat_surface::StartedChatSurface, scheduled_prompts::ScheduledPrompts,
    workspace_features::WorkspaceFeatures,
};

pub(super) struct RunningListener {
    pub task: JoinHandle<()>,
    pub stop: CancellationToken,
}

/// Owns each resource as soon as it opens, before the next startup step can fail.
#[derive(Default)]
pub(super) struct ControllerResources {
    pub auth_routes: Option<Rc<AuthRoutes>>,
    pub providers: Option<ProviderConfiguration>,
    pub executors: Option<Rc<ExecutorConfigStore>>,
    pub catalogs: Option<CatalogConfiguration>,
    pub canvases: Option<Rc<CanvasStore>>,
    pub chats: Option<StartedChatSurface>,
    pub scheduled: Option<Rc<ScheduledPrompts>>,
    pub features: Option<WorkspaceFeatures>,
    pub executor_sockets: Option<Rc<ExecutorSockets>>,
    pub model_catalog_subscriptions: Option<[Subscription; 2]>,
    pub executor_changes: Option<executor_routes::ExecutorChanges>,
    pub tickets: Option<Rc<TicketRuntime>>,
    #[cfg(test)]
    pub closed: Rc<std::cell::RefCell<Vec<&'static str>>>,
}

impl ControllerResources {
    pub(super) async fn close(
        mut self,
        listener: Option<RunningListener>,
        logger: &dyn Logger,
    ) -> Result<(), Box<dyn Error>> {
        macro_rules! closed {
            ($name:expr) => {
                #[cfg(test)]
                self.closed.borrow_mut().push($name);
            };
        }
        macro_rules! close {
            ($field:ident, |$resource:ident| $operation:expr) => {
                if let Some($resource) = self.$field.take() {
                    $operation;
                    closed!(stringify!($field));
                }
            };
        }

        // Stops the timers before the first await. What they left running is drained
        // once the listener has stopped adding work.
        let scheduled = self.scheduled.take();
        if let Some(scheduled) = &scheduled {
            scheduled.stop();
            closed!("scheduled");
        }
        if let Some(features) = &mut self.features {
            features.stop();
        }
        let reserved = self
            .chats
            .as_ref()
            .map(StartedChatSurface::quiesce_execution)
            .unwrap_or_default();
        if let Some(providers) = &self.providers {
            providers.stop_observing();
            closed!("provider observers");
        }
        close!(model_catalog_subscriptions, |subscriptions| drop(
            subscriptions
        ));
        if let Some(listener) = &listener {
            logger.info("server: shutting down...");
            listener.stop.cancel();
        }
        if let Some(chats) = &self.chats {
            chats.sockets.shutdown().await;
            closed!("browser sockets");
        }
        let listener_result = match listener {
            Some(listener) => listener.task.await,
            None => Ok(()),
        };
        // No request can add schedule work once the listener has stopped.
        let schedule_cleanup = tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
            if let Some(scheduled) = &scheduled {
                scheduled.drain().await;
            }
        })
        .await;
        if schedule_cleanup.is_err() {
            logger.warn("server: scheduled prompt drain timed out");
        }
        let feature_cleanup = tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
            if let Some(features) = &self.features {
                features.drain().await;
            }
        })
        .await;
        if feature_cleanup.is_err() {
            logger.warn("server: workspace feature drain timed out");
            if let Some(features) = &self.features {
                features.cancel_pending();
                // Only task destruction remains; none of the cancelled futures can run again.
                features.drain().await;
            }
        }
        close!(auth_routes, |auth| auth.drain().await);
        close!(executors, |executors| executors.drain().await);
        // The original quiesces executors, drains background work, then disposes
        // executors and flushes stores (server/controller/server.ts:903,930-957).
        let executor_cleanup = tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
            if let Some(chats) = &self.chats {
                chats.execution.runtime.manager.drain_mutations().await;
            }
            close!(executor_changes, |changes| changes.stop().await);
        })
        .await;
        if executor_cleanup.is_err() {
            drop(self.executor_changes.take());
            logger.warn("server: executor change cleanup timed out");
        }
        if let Some(chats) = &self.chats {
            chats.settings.drain_catalog_mutations().await;
            closed!("chat settings");
        }
        close!(providers, |providers| providers.drain().await);
        close!(catalogs, |catalogs| catalogs.drain().await);
        let (chats_result, boards) = match self.chats.take() {
            Some(chats) => {
                let boards = chats.boards.clone();
                let result = chats.dispose(reserved).await;
                closed!("chats");
                (result, Some(boards))
            }
            None => (Ok(()), None),
        };
        close!(features, |features| features.close());
        close!(executor_sockets, |sockets| sockets.close());
        if let Some(boards) = boards {
            boards.drain().await;
            closed!("boards");
        }
        close!(canvases, |canvases| canvases.drain().await);
        close!(tickets, |tickets| tickets.close());
        listener_result?;
        executor_cleanup.map_err(|_| "server: executor change cleanup timed out")?;
        schedule_cleanup.map_err(|_| "server: scheduled prompt drain timed out")?;
        feature_cleanup.map_err(|_| "server: workspace feature drain timed out")?;
        chats_result
    }
}
