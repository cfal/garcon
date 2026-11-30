use std::{error::Error, future::Future, rc::Rc};

use garcon_base::{event_loop_stalls::ActivityTracker, log::Logger, subscription::Subscription};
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
    pub activities: Rc<ActivityTracker>,
    pub event_loop_reporting: Option<Subscription>,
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
    #[cfg(test)]
    pub clock: Option<Rc<dyn garcon_js::Clock>>,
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
        let mut drain_error = None;
        macro_rules! drain {
            ($name:literal, $work:expr) => {
                if let Err(error) = drain_phase(logger, $name, $work).await {
                    drain_error.get_or_insert(error);
                }
            };
        }

        // Stops the timers before the first await. What they left running is drained
        // once the listener has stopped adding work.
        drop(self.event_loop_reporting.take());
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
            drain!("browser socket drain", chats.sockets.shutdown());
            closed!("browser sockets");
        }
        let listener_result = match listener {
            Some(listener) => listener.task.await,
            None => Ok(()),
        };
        // No request can add schedule work once the listener has stopped.
        if let Some(scheduled) = &scheduled {
            drain!("scheduled prompt drain", scheduled.drain());
        }
        close!(auth_routes, |auth| drain!("auth drain", auth.drain()));
        close!(executors, |executors| drain!(
            "executor config drain",
            executors.drain()
        ));
        // The original quiesces executors, drains background work, then disposes
        // executors and flushes stores (server/controller/server.ts:903,930-957).
        drain!("executor change cleanup", async {
            if let Some(chats) = &self.chats {
                chats.execution.runtime.manager.drain_mutations().await;
            }
            close!(executor_changes, |changes| changes.stop().await);
        });
        drop(self.executor_changes.take());
        if let Some(features) = &self.features {
            let mut feature_drain = std::pin::pin!(features.drain());
            if let Err(error) =
                drain_phase(logger, "workspace feature drain", &mut feature_drain).await
            {
                features.cancel_pending();
                // Only task destruction remains after cancellation.
                feature_drain.await;
                drain_error.get_or_insert(error);
            }
            drain!("Telegram settings drain", features.drain_telegram_routes());
        }
        if let Some(chats) = &self.chats {
            drain!(
                "chat settings drain",
                chats.settings.drain_catalog_mutations()
            );
            closed!("chat settings");
        }
        close!(providers, |providers| drain!(
            "provider config drain",
            providers.drain()
        ));
        close!(catalogs, |catalogs| drain!(
            "catalog drain",
            catalogs.drain()
        ));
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
            drain!("board drain", boards.drain());
            closed!("boards");
        }
        close!(canvases, |canvases| drain!(
            "canvas drain",
            canvases.drain()
        ));
        close!(tickets, |tickets| tickets.close());
        listener_result?;
        if let Some(error) = drain_error {
            return Err(error);
        }
        chats_result
    }
}

async fn drain_phase(
    logger: &dyn Logger,
    name: &str,
    work: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    tokio::time::timeout(SHUTDOWN_TIMEOUT, work)
        .await
        .map_err(|_| {
            let message = format!("server: {name} timed out");
            logger.warn(&message);
            message.into()
        })
}
