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

        if listener.is_some() {
            logger.info("server: shutting down...");
        }
        drop(self.event_loop_reporting.take());
        let quiesced = {
            let browser_drain = self.chats.as_ref().map(|chats| chats.sockets.shutdown());
            let mut quiesced = self
                .chats
                .as_ref()
                .map(StartedChatSurface::quiesce_execution);
            if let Some(providers) = &self.providers {
                providers.stop_observing();
                closed!("provider observers");
            }
            close!(model_catalog_subscriptions, |subscriptions| drop(
                subscriptions
            ));
            if let Some(scheduled) = &self.scheduled {
                scheduled.stop();
                closed!("scheduled");
            }
            if let Some(features) = &mut self.features {
                features.stop();
            }
            if let (Some(chats), Some(quiesced)) = (&self.chats, &mut quiesced)
                && let Err(error) = chats.abort_for_shutdown(quiesced).await
            {
                logger.warn(&format!("server: shutdown cleanup error: {error}"));
                drain_error.get_or_insert(error);
            }
            if let Some(browser_drain) = browser_drain {
                drain!("browser socket drain", browser_drain);
                closed!("browser sockets");
            }
            quiesced
        };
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
        let http_workspace_writes = self
            .chats
            .as_ref()
            .map(|chats| chats.http_workspace_writes.clone());
        let (chats_result, chat_resources) = match self.chats.take().zip(quiesced) {
            Some((chats, quiesced)) => {
                let retained = (chats.boards.clone(), chats.settings.clone());
                let result = chats.dispose(quiesced).await;
                closed!("chats");
                (result, Some(retained))
            }
            None => (Ok(()), None),
        };
        close!(executor_sockets, |sockets| sockets.close());
        let listener_result = match listener {
            Some(listener) => {
                listener.stop.cancel();
                listener.task.await
            }
            None => Ok(()),
        };
        // A timed-out drain can report failure, but must not release the lease
        // while an admitted HTTP operation can still change the workspace.
        if let Some(writes) = http_workspace_writes {
            writes.wait().await;
        }
        // Previously admitted HTTP handlers can still read bodies while the
        // listener is live. Drain their admitted writes after it stops.
        if let Some(scheduled) = self.scheduled.take() {
            drain!("scheduled prompt drain", scheduled.drain());
        }
        close!(auth_routes, |auth| drain!("auth drain", auth.drain()));
        if let Some(features) = &self.features {
            drain!("Telegram settings drain", features.drain_telegram_routes());
        }
        if let Some((_, settings)) = &chat_resources {
            drain!("chat settings drain", settings.drain_catalog_mutations());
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
        close!(features, |features| features.close());
        if let Some((boards, _)) = chat_resources {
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
