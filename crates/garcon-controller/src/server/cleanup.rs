//! Quiesce stops new workspace mutation admission without stopping the listener.
//! A drain deadline cancels queued lock acquisition, not persistence that owns
//! the lock. The lease is released only after the listener stops and every
//! admitted controller write has settled, including background writers. Local
//! runtime disposal owns settlement of provider writes under the same lease,
//! and the transcript ledger must prove its handles retired before release.

use std::{cell::Cell, error::Error, future::Future, rc::Rc, time::Duration};

use garcon_base::{
    event_loop_stalls::ActivityTracker, log::Logger, subscription::Subscription,
    timer_resolution::HighResolutionTimerGuard,
};
use garcon_http::{cli_listener::CloseError, routes::auth::AuthRoutes, ws::ExecutorSockets};
use garcon_ledger::service::TranscriptLedgerService;
use garcon_stores::{
    chat_canvas::store::CanvasStore, executors::config_store::ExecutorConfigStore,
    tickets::setup::TicketRuntimeOwner,
};
use tokio::{sync::oneshot, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::{CatalogConfiguration, ProviderConfiguration, SHUTDOWN_TIMEOUT, executor_routes};
use crate::{
    chat_surface::StartedChatSurface, scheduled_prompts::ScheduledPrompts,
    workspace_features::WorkspaceFeatures, workspace_lease::ControllerLease,
};

#[cfg(test)]
pub(super) type ObserveStores = Box<
    dyn FnOnce(
        Rc<garcon_stores::tickets::setup::TicketRuntime>,
        Rc<crate::pull_request_reviews::setup_worker::PullRequestReviewsRuntime>,
    ),
>;

pub(super) struct RunningListener<T = ()> {
    pub task: JoinHandle<T>,
    pub stop: CancellationToken,
}

impl<T> Drop for RunningListener<T> {
    fn drop(&mut self) {
        self.stop.cancel();
        self.task.abort();
    }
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
    pub tickets: Option<TicketRuntimeOwner>,
    pub shutting_down: Rc<Cell<bool>>,
    pub(super) ledger_retirement: Option<LedgerRetirement>,
    #[cfg(test)]
    pub closed: Rc<std::cell::RefCell<Vec<&'static str>>>,
    #[cfg(test)]
    pub workspace_route_inventory: Vec<(String, bool)>,
    #[cfg(test)]
    pub clock: Option<Rc<dyn garcon_js::Clock>>,
    #[cfg(test)]
    pub startup_observer: crate::chat_surface::StartupObserver,
    #[cfg(test)]
    pub shutdown_timeout: Option<Duration>,
    #[cfg(test)]
    pub _last_drop_probe: Option<Subscription>,
    #[cfg(test)]
    pub before_listener_bind: Option<ObserveStores>,
    pub(super) timer_resolution: Option<Rc<HighResolutionTimerGuard>>,
}

#[derive(Debug, thiserror::Error)]
#[error("{lifecycle} ledger is not physically drained: {source}")]
struct LedgerNotDrained {
    lifecycle: &'static str,
    #[source]
    source: Box<dyn Error>,
}

pub(super) struct LedgerRetirement {
    lifecycle: &'static str,
    request: oneshot::Sender<()>,
    task: JoinHandle<Result<(), Box<dyn Error>>>,
}

struct LedgerCustody {
    ledger: Rc<TranscriptLedgerService>,
    lease: Rc<ControllerLease>,
    lifecycle: &'static str,
    drained: bool,
    // A cancelled startup or a dropped controller can leave retirement running.
    _timer_resolution: Option<Rc<HighResolutionTimerGuard>>,
}

impl Drop for LedgerCustody {
    fn drop(&mut self) {
        if !self.drained {
            // No release proof: retain both the writer custody and the lease until process exit.
            std::mem::forget((self.ledger.clone(), self.lease.clone()));
        }
    }
}

impl LedgerRetirement {
    pub(super) fn new(
        ledger: Rc<TranscriptLedgerService>,
        lease: Rc<ControllerLease>,
        timer_resolution: Option<Rc<HighResolutionTimerGuard>>,
    ) -> Self {
        let lifecycle = if ledger.has_managed_lifecycle() {
            "Managed"
        } else {
            "Unmanaged"
        };
        let mut custody = LedgerCustody {
            ledger,
            lease,
            lifecycle,
            drained: false,
            _timer_resolution: timer_resolution,
        };
        let (request, start) = oneshot::channel();
        let task = tokio::task::spawn_local(async move {
            // A failed or cancelled startup drops the sender. The drain already owns
            // the store and lease; starting it does not depend on spawning from Drop.
            let managed = custody.ledger.has_managed_lifecycle();
            tokio::select! {
                biased;
                _ = start => {}
                // An unmanaged store never trims writers; polling it would spin.
                () = async {
                    if managed {
                        custody.ledger.trim_idle_writers().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
            custody.drain().await
        });
        Self {
            lifecycle,
            request,
            task,
        }
    }

    async fn finish(self) -> Result<(), Box<dyn Error>> {
        let _ = self.request.send(());
        self.task.await.map_err(|error| LedgerNotDrained {
            lifecycle: self.lifecycle,
            source: error.into(),
        })?
    }
}

impl LedgerCustody {
    async fn drain(&mut self) -> Result<(), Box<dyn Error>> {
        let ledger = &self.ledger;
        let drained = if ledger.has_managed_lifecycle() {
            ledger.drain_managed_for_shutdown().await
        } else {
            ledger.drain_unmanaged_for_shutdown().await
        };
        drained.map_err(|source| LedgerNotDrained {
            lifecycle: self.lifecycle,
            source,
        })?;
        self.drained = true;
        Ok(())
    }
}

impl Drop for ControllerResources {
    fn drop(&mut self) {
        // Exceptional teardown fences retained handles; it cannot drain tasks asynchronously.
        self.shutting_down.set(true);
        if let Some(chats) = &self.chats {
            chats.http_workspace_writes.close();
            chats.execution.runtime.manager.quiesce();
            chats.execution.handoffs.shutdown();
        }
        if let Some(scheduled) = &self.scheduled {
            scheduled.stop();
        }
        drop(self.features.take());
        drop(self.tickets.take());
    }
}

impl ControllerResources {
    pub(super) async fn close_owned(
        mut self,
        listener: Option<RunningListener>,
        cli_listener: Option<RunningListener<Result<(), CloseError>>>,
        lease: Rc<ControllerLease>,
        logger: Rc<dyn Logger>,
    ) -> Result<(), Box<dyn Error>> {
        self.shutting_down.set(true);
        tokio::task::spawn_local(async move {
            let _timer_resolution = self.timer_resolution.take();
            let result = self.close(listener, cli_listener, logger.as_ref()).await;
            if result
                .as_ref()
                .is_err_and(|error| error.is::<LedgerNotDrained>())
            {
                return result;
            }
            let released = lease.release().await;
            result?;
            released?;
            Ok(())
        })
        .await?
    }

    async fn close(
        mut self,
        listener: Option<RunningListener>,
        cli_listener: Option<RunningListener<Result<(), CloseError>>>,
        logger: &dyn Logger,
    ) -> Result<(), Box<dyn Error>> {
        let timeout = SHUTDOWN_TIMEOUT;
        #[cfg(test)]
        let timeout = if listener.is_some() {
            // Ordinary fixture teardown does not measure filesystem latency.
            self.shutdown_timeout
                .unwrap_or(super::TEST_SHUTDOWN_TIMEOUT)
        } else {
            timeout
        };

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
        let mut persistence = Vec::new();
        let mut flushes = Vec::new();
        macro_rules! drain {
            ($name:literal, $work:expr) => {
                if let Err(error) = drain_phase(logger, $name, timeout, $work).await {
                    drain_error.get_or_insert(error);
                }
            };
        }
        macro_rules! drain_writes {
            ($name:literal, $work:expr, $owners:expr) => {{
                drain!($name, $work);
                for owner in $owners {
                    owner.seal();
                    persistence.push(owner);
                }
            }};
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
                && let Err(error) = chats.abort_for_shutdown(quiesced, timeout).await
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
        close!(executors, |executors| drain_writes!(
            "executor config drain",
            executors.drain(),
            [executors.persistence()]
        ));
        // The original quiesces executors, drains background work, then disposes
        // executors and flushes stores (legacy/server/controller/server.ts:903,930-957).
        drain!("executor change cleanup", async {
            if let Some(chats) = &self.chats {
                chats.execution.runtime.manager.drain_mutations().await;
            }
            close!(executor_changes, |changes| changes.stop().await);
        });
        if let Some(chats) = &self.chats {
            chats.execution.runtime.manager.cancel_mutation_waits();
        }
        drop(self.executor_changes.take());
        let http_workspace_writes = self
            .chats
            .as_ref()
            .map(|chats| chats.http_workspace_writes.clone());
        let listener_result = match listener {
            Some(mut listener) => {
                listener.stop.cancel();
                (&mut listener.task).await
            }
            None => Ok(()),
        };
        let (chats_result, chat_resources) = match self.chats.take().zip(quiesced) {
            Some((chats, quiesced)) => {
                let retained = (chats.boards.clone(), chats.settings.clone());
                persistence.extend(chats.persistence());
                let result = chats
                    .dispose_with_flushes(quiesced, &mut flushes, timeout)
                    .await;
                closed!("chats");
                (result, Some(retained))
            }
            None => (Ok(()), None),
        };
        close!(executor_sockets, |sockets| sockets.close());
        let cli_result = match cli_listener {
            Some(mut listener) => {
                closed!("cli listener drain");
                let result = (&mut listener.task).await;
                closed!("cli listener");
                result
            }
            None => Ok(Ok(())),
        };
        if let Some(scheduled) = self.scheduled.take() {
            drain_writes!(
                "scheduled prompt drain",
                scheduled.drain(),
                [scheduled.persistence()]
            );
        }
        close!(auth_routes, |auth| drain_writes!(
            "auth drain",
            auth.drain(),
            [auth.persistence()]
        ));
        if let Some(features) = &self.features {
            drain_writes!(
                "Telegram settings drain",
                features.drain_telegram_routes(),
                [features.telegram_persistence()]
            );
        }
        if let Some((_, settings)) = &chat_resources {
            drain_writes!(
                "chat settings drain",
                settings.drain_catalog_mutations(),
                [settings.persistence()]
            );
            closed!("chat settings");
        }
        close!(providers, |providers| drain_writes!(
            "provider config drain",
            providers.drain(),
            providers.persistence()
        ));
        close!(catalogs, |catalogs| drain_writes!(
            "catalog drain",
            catalogs.drain(),
            catalogs.persistence()
        ));
        if let Some((boards, _)) = &chat_resources {
            drain_writes!("board drain", boards.drain(), [boards.persistence()]);
            closed!("boards");
        }
        close!(canvases, |canvases| drain_writes!(
            "canvas drain",
            canvases.drain(),
            [canvases.persistence()]
        ));
        if let Some(writes) = http_workspace_writes {
            closed!("workspace writes drain");
            writes.wait().await;
        }
        close!(features, |features| features.close().await);
        close!(tickets, |tickets| tickets.close().await);
        for owner in persistence {
            owner.wait().await;
        }
        for flush in flushes {
            if let Err(error) = flush.await.map_err(Into::into).and_then(|result| result) {
                logger.warn(&format!("server: shutdown cleanup error: {error}"));
                drain_error.get_or_insert(error);
            }
        }
        // Every opened ledger installed its retirement at startup.
        if let Some(retirement) = self.ledger_retirement.take() {
            retirement.finish().await?;
        }
        listener_result?;
        if let Some(error) = drain_error {
            return Err(error);
        }
        chats_result?;
        cli_result??;
        Ok(())
    }
}

async fn drain_phase(
    logger: &dyn Logger,
    name: &str,
    timeout: Duration,
    work: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    tokio::time::timeout(timeout, work).await.map_err(|_| {
        let message = format!("server: {name} timed out");
        logger.warn(&message);
        message.into()
    })
}
