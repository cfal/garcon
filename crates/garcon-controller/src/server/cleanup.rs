use std::{cell::Cell, error::Error, future::Future, rc::Rc, time::Duration};

use garcon_base::{
    event_loop_stalls::ActivityTracker, log::Logger, subscription::Subscription,
    timer_resolution::HighResolutionTimerGuard,
};
use garcon_http::{cli_listener::CloseError, routes::auth::AuthRoutes, ws::ExecutorSockets};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{migration::LedgerMigration, service::TranscriptLedgerService};
use garcon_stores::{
    browser_policy_store::BrowserPolicyStore, chat_canvas::store::CanvasStore,
    executors::config_store::ExecutorConfigStore, persistence::Persistence,
    tickets::setup::TicketRuntimeOwner,
};
use tokio::{
    sync::oneshot,
    task::{JoinError, JoinHandle},
};
use tokio_util::sync::CancellationToken;

use super::{
    CatalogConfiguration, ProviderConfiguration, SHUTDOWN_TIMEOUT, executor_routes,
    local_executor::{LocalExecutorNotReaped, LocalExecutorSupervisor},
};
use crate::{
    chat_surface::{QuiescedChatSurface, StartedChatSurface},
    scheduled_prompts::ScheduledPrompts,
    search::controller::TranscriptSearchController,
    workflows::WorkflowFeatures,
    workspace_features::WorkspaceFeatures,
    workspace_lease::ControllerLease,
};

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

#[derive(Default)]
pub(super) struct ControllerResources {
    pub activities: Rc<ActivityTracker>,
    pub event_loop_reporting: Option<Subscription>,
    pub auth_routes: Option<Rc<AuthRoutes>>,
    pub providers: Option<ProviderConfiguration>,
    pub executors: Option<Rc<ExecutorConfigStore>>,
    pub catalogs: Option<CatalogConfiguration>,
    pub canvases: Option<Rc<CanvasStore>>,
    pub browser_policy: Option<Rc<BrowserPolicyStore>>,
    pub chats: Option<StartedChatSurface>,
    pub scheduled: Option<Rc<ScheduledPrompts>>,
    pub features: Option<WorkspaceFeatures>,
    pub workflows: Option<WorkflowFeatures>,
    pub executor_sockets: Option<Rc<ExecutorSockets>>,
    pub model_catalog_subscriptions: Option<[Subscription; 2]>,
    pub executor_changes: Option<executor_routes::ExecutorChanges>,
    pub tickets: Option<TicketRuntimeOwner>,
    pub(super) local_executor: Option<LocalExecutorSupervisor>,
    pub shutting_down: Rc<Cell<bool>>,
    pub shutdown_timeout: Option<Duration>,
    pub shutdown_phases: Option<super::ShutdownPhases>,
    pub(super) ledger_retirement: Option<LedgerRetirement>,
    pub(super) search_retirement: Option<SearchRetirement>,
    #[cfg(test)]
    pub(super) test: super::tests::ResourceObservations,
    pub(super) timer_resolution: Option<Rc<HighResolutionTimerGuard>>,
}

#[derive(Debug, thiserror::Error)]
#[error("Managed ledger is not physically drained: {source}")]
struct LedgerNotDrained {
    #[source]
    source: Box<dyn Error>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum SearchIndexNotReleased {
    #[error("Transcript search jobs did not finish; the workspace lease is kept")]
    JobsRunning,
    #[error("The transcript search index was not closed; the workspace lease is kept")]
    IndexOpen,
}

pub(super) struct LedgerRetirement {
    request: oneshot::Sender<()>,
    task: JoinHandle<Result<(), Box<dyn Error>>>,
    migration: Rc<Cell<Option<Rc<LedgerMigration>>>>,
}

struct LedgerCustody {
    ledger: Rc<TranscriptLedgerService>,
    migration: Rc<Cell<Option<Rc<LedgerMigration>>>>,
    lease: Rc<ControllerLease>,
    drained: bool,
    _timer_resolution: Option<Rc<HighResolutionTimerGuard>>,
}

impl Drop for LedgerCustody {
    fn drop(&mut self) {
        if !self.drained {
            std::mem::forget((self.ledger.clone(), self.lease.clone()));
        }
    }
}

impl LedgerRetirement {
    pub(super) fn new(
        ledger: Rc<TranscriptLedgerService>,
        lease: Rc<ControllerLease>,
        timer_resolution: Option<Rc<HighResolutionTimerGuard>>,
        retired: oneshot::Sender<()>,
    ) -> Self {
        let migration = Rc::new(Cell::new(None));
        let mut custody = LedgerCustody {
            ledger,
            migration: migration.clone(),
            lease,
            drained: false,
            _timer_resolution: timer_resolution,
        };
        let (request, start) = oneshot::channel();
        let task = tokio::task::spawn_local(async move {
            tokio::select! {
                biased;
                _ = start => {}
                () = custody.ledger.trim_idle_writers() => {}
            }
            let drained = custody.drain().await;
            drop(retired);
            drained
        });
        Self {
            request,
            task,
            migration,
        }
    }

    pub(super) fn attach_migration(&self, migration: Rc<LedgerMigration>) {
        self.migration.set(Some(migration));
    }

    async fn finish(self) -> Result<(), Box<dyn Error>> {
        let _ = self.request.send(());
        self.task.await.map_err(|error| LedgerNotDrained {
            source: error.into(),
        })?
    }
}

impl LedgerCustody {
    async fn drain(&mut self) -> Result<(), Box<dyn Error>> {
        if let Some(migration) = self.migration.take() {
            migration.close().await;
        }
        self.ledger
            .drain_managed_for_shutdown()
            .await
            .map_err(|source| LedgerNotDrained { source })?;
        self.drained = true;
        Ok(())
    }
}

pub(super) struct SearchRetirement {
    request: oneshot::Sender<()>,
    task: JoinHandle<Result<(), SearchIndexNotReleased>>,
}

struct SearchCustody {
    index: Rc<TranscriptSearchController>,
    lease: Rc<ControllerLease>,
    drain_deadline: Duration,
    released: bool,
}

impl Drop for SearchCustody {
    fn drop(&mut self) {
        if !self.released {
            std::mem::forget((self.index.clone(), self.lease.clone()));
        }
    }
}

impl SearchRetirement {
    pub(super) fn new(
        index: Rc<TranscriptSearchController>,
        lease: Rc<ControllerLease>,
        ledger_retired: oneshot::Receiver<()>,
    ) -> Self {
        Self::with_drain_deadline(index, lease, ledger_retired, SHUTDOWN_TIMEOUT)
    }

    pub(super) fn with_drain_deadline(
        index: Rc<TranscriptSearchController>,
        lease: Rc<ControllerLease>,
        ledger_retired: oneshot::Receiver<()>,
        drain_deadline: Duration,
    ) -> Self {
        let mut custody = SearchCustody {
            index,
            lease,
            drain_deadline,
            released: false,
        };
        let (request, start) = oneshot::channel::<()>();
        let task = tokio::task::spawn_local(async move {
            let _ = start.await;
            custody.release(ledger_retired).await
        });
        Self { request, task }
    }

    pub(super) async fn finish(self) -> Result<(), SearchIndexNotReleased> {
        let _ = self.request.send(());
        self.task
            .await
            .unwrap_or(Err(SearchIndexNotReleased::IndexOpen))
    }
}

impl SearchCustody {
    async fn release(
        &mut self,
        ledger_retired: oneshot::Receiver<()>,
    ) -> Result<(), SearchIndexNotReleased> {
        let drained = self.index.drain(self.drain_deadline).await;
        let _ = ledger_retired.await;
        let released = match self.index.release_index().await {
            Ok(()) => Ok(()),
            Err(_) => self.index.release_index().await,
        };
        drained.map_err(|_| SearchIndexNotReleased::JobsRunning)?;
        released.map_err(|_| SearchIndexNotReleased::IndexOpen)?;
        self.released = true;
        Ok(())
    }
}

impl Drop for ControllerResources {
    fn drop(&mut self) {
        self.shutting_down.set(true);
        if let Some(chats) = &self.chats {
            chats.quiesce_on_drop();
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
            release(result, lease).await
        })
        .await?
    }

    async fn close(
        mut self,
        listener: Option<RunningListener>,
        cli_listener: Option<RunningListener<Result<(), CloseError>>>,
        logger: &dyn Logger,
    ) -> Result<(), Box<dyn Error>> {
        let timeout = match (&listener, self.shutdown_timeout) {
            (Some(_), Some(timeout)) => timeout,
            _ => SHUTDOWN_TIMEOUT,
        };
        let mut sequence = ShutdownSequence {
            closed: ClosedPhases(self.shutdown_phases.clone()),
            timeout,
            logger,
            error: None,
            persistence: Vec::new(),
            flushes: Vec::new(),
        };
        if listener.is_some() {
            logger.info("server: shutting down...");
        }
        let quiesced = self.quiesce(&mut sequence).await;
        let drained = self
            .drain(&mut sequence, quiesced, listener, cli_listener)
            .await;
        self.retire().await?;
        drained.local_executor?;
        drained.listener?;
        if let Some(error) = sequence.error {
            return Err(error);
        }
        drained.chats?;
        drained.cli??;
        Ok(())
    }

    async fn quiesce(
        &mut self,
        sequence: &mut ShutdownSequence<'_>,
    ) -> Option<QuiescedChatSurface> {
        drop(self.event_loop_reporting.take());
        let browser_drain = self.chats.as_ref().map(|chats| chats.sockets.shutdown());
        let mut quiesced = self
            .chats
            .as_ref()
            .map(StartedChatSurface::quiesce_execution);
        if let Some(providers) = &self.providers {
            providers.stop_observing();
            sequence.closed("provider observers");
        }
        if let Some(subscriptions) = self.model_catalog_subscriptions.take() {
            drop(subscriptions);
            sequence.closed("model_catalog_subscriptions");
        }
        if let Some(scheduled) = &self.scheduled {
            scheduled.stop();
            sequence.closed("scheduled");
        }
        if let Some(features) = &mut self.features {
            features.stop();
        }
        if let Some(workflows) = &self.workflows {
            workflows.seal();
        }
        if let (Some(chats), Some(quiesced)) = (&self.chats, &mut quiesced)
            && let Err(error) = chats.abort_for_shutdown(quiesced, sequence.timeout).await
        {
            sequence.fail(error);
        }
        if let Some(browser_drain) = browser_drain {
            sequence.drain("browser socket drain", browser_drain).await;
            sequence.closed("browser sockets");
        }
        quiesced
    }

    async fn drain(
        &mut self,
        sequence: &mut ShutdownSequence<'_>,
        quiesced: Option<QuiescedChatSurface>,
        listener: Option<RunningListener>,
        cli_listener: Option<RunningListener<Result<(), CloseError>>>,
    ) -> DrainedResources {
        if let Some(executors) = self.executors.take() {
            sequence
                .drain_writes(
                    "executor config drain",
                    executors.drain(),
                    [executors.persistence()],
                )
                .await;
            sequence.closed("executors");
        }
        let closed = sequence.closed.clone();
        sequence
            .drain("executor change cleanup", async {
                if let Some(chats) = &self.chats {
                    chats.executors().drain_mutations().await;
                }
                if let Some(changes) = self.executor_changes.take() {
                    changes.stop().await;
                    closed.record("executor_changes");
                }
            })
            .await;
        if let Some(chats) = &self.chats {
            chats.executors().cancel_mutation_waits();
        }
        drop(self.executor_changes.take());
        let http_workspace_writes = self
            .chats
            .as_ref()
            .map(|chats| chats.http_workspace_writes.clone());
        let (chats_result, chat_resources) = match self.chats.take().zip(quiesced) {
            Some((chats, quiesced)) => {
                let retained = (
                    chats.boards.clone(),
                    chats.settings.clone(),
                    chats.artifacts.clone(),
                );
                sequence.persistence.extend(chats.persistence());
                let result = chats
                    .dispose_with_flushes(quiesced, &mut sequence.flushes, sequence.timeout)
                    .await;
                sequence.closed("chats");
                (result, Some(retained))
            }
            None => (Ok(()), None),
        };
        let local_executor_result = match self.local_executor.take() {
            Some(local) => {
                let result = local.stop().await;
                sequence.closed("local executor");
                result
            }
            None => Ok(()),
        };
        if let Some(sockets) = self.executor_sockets.take() {
            sockets.close();
            sequence.closed("executor_sockets");
        }
        let listener_result = match listener {
            Some(mut listener) => {
                listener.stop.cancel();
                let result = (&mut listener.task).await;
                sequence.closed("listener");
                result
            }
            None => Ok(()),
        };
        let cli_result = match cli_listener {
            Some(mut listener) => {
                sequence.closed("cli listener drain");
                let result = (&mut listener.task).await;
                sequence.closed("cli listener");
                result
            }
            None => Ok(Ok(())),
        };
        if let Some((_, _, artifacts)) = &chat_resources {
            artifacts.close_rendering().await;
            sequence.closed("transcript rendering");
        }
        if let Some(scheduled) = self.scheduled.take() {
            sequence
                .drain_writes(
                    "scheduled prompt drain",
                    scheduled.drain(),
                    [scheduled.persistence()],
                )
                .await;
        }
        if let Some(auth) = self.auth_routes.take() {
            sequence
                .drain_writes("auth drain", auth.drain(), [auth.persistence()])
                .await;
            sequence.closed("auth_routes");
        }
        if let Some(features) = &self.features {
            sequence
                .drain_writes(
                    "Telegram settings drain",
                    features.drain_telegram_routes(),
                    [features.telegram_persistence()],
                )
                .await;
        }
        if let Some((_, settings, _)) = &chat_resources {
            sequence
                .drain_writes(
                    "chat settings drain",
                    settings.drain_catalog_mutations(),
                    [settings.persistence()],
                )
                .await;
            sequence.closed("chat settings");
        }
        if let Some(providers) = self.providers.take() {
            sequence
                .drain_writes(
                    "provider config drain",
                    providers.drain(),
                    providers.persistence(),
                )
                .await;
            sequence.closed("providers");
        }
        if let Some(catalogs) = self.catalogs.take() {
            sequence
                .drain_writes("catalog drain", catalogs.drain(), catalogs.persistence())
                .await;
            sequence.closed("catalogs");
        }
        if let Some((boards, _, _)) = &chat_resources {
            sequence
                .drain_writes("board drain", boards.drain(), [boards.persistence()])
                .await;
            sequence.closed("boards");
        }
        if let Some(canvases) = self.canvases.take() {
            sequence
                .drain_writes("canvas drain", canvases.drain(), [canvases.persistence()])
                .await;
            sequence.closed("canvases");
        }
        if let Some(policy) = self.browser_policy.take() {
            sequence
                .drain_writes(
                    "browser policy drain",
                    std::future::ready(()),
                    [policy.persistence()],
                )
                .await;
            sequence.closed("browser_policy");
        }
        if let Some(writes) = http_workspace_writes {
            sequence.closed("workspace writes drain");
            writes.wait().await;
        }
        if let Some(features) = self.features.take() {
            features.close().await;
            sequence.closed("features");
        }
        if let Some(workflows) = self.workflows.take() {
            workflows.close().await;
            sequence.closed("workflows");
        }
        if let Some(tickets) = self.tickets.take() {
            tickets.close().await;
            sequence.closed("tickets");
        }
        sequence.settle().await;
        DrainedResources {
            chats: chats_result,
            local_executor: local_executor_result,
            listener: listener_result,
            cli: cli_result,
        }
    }

    async fn retire(&mut self) -> Result<(), Box<dyn Error>> {
        let (ledger, search) = tokio::join!(
            async {
                match self.ledger_retirement.take() {
                    Some(retirement) => retirement.finish().await,
                    None => Ok(()),
                }
            },
            async {
                match self.search_retirement.take() {
                    Some(retirement) => retirement.finish().await,
                    None => Ok(()),
                }
            },
        );
        ledger?;
        search?;
        Ok(())
    }
}

async fn release(
    result: Result<(), Box<dyn Error>>,
    lease: Rc<ControllerLease>,
) -> Result<(), Box<dyn Error>> {
    if result.as_ref().is_err_and(|error| {
        error.is::<LedgerNotDrained>()
            || error.is::<LocalExecutorNotReaped>()
            || error.is::<SearchIndexNotReleased>()
    }) {
        return result;
    }
    let released = lease.release().await;
    result?;
    released?;
    Ok(())
}

struct DrainedResources {
    chats: ExecutorResult<()>,
    local_executor: Result<(), Box<dyn Error>>,
    listener: Result<(), JoinError>,
    cli: Result<Result<(), CloseError>, JoinError>,
}

#[derive(Clone)]
struct ClosedPhases(Option<super::ShutdownPhases>);

impl ClosedPhases {
    fn record(&self, name: &'static str) {
        if let Some(phases) = &self.0 {
            phases.borrow_mut().push(name);
        }
    }
}

struct ShutdownSequence<'a> {
    closed: ClosedPhases,
    timeout: Duration,
    logger: &'a dyn Logger,
    error: Option<Box<dyn Error>>,
    persistence: Vec<Persistence>,
    flushes: Vec<JoinHandle<ExecutorResult<()>>>,
}

impl ShutdownSequence<'_> {
    fn closed(&self, name: &'static str) {
        self.closed.record(name);
    }

    fn fail(&mut self, error: Box<dyn Error>) {
        self.logger
            .warn(&format!("server: shutdown cleanup error: {error}"));
        self.error.get_or_insert(error);
    }

    async fn drain(&mut self, name: &str, work: impl Future<Output = ()>) {
        if let Err(error) = drain_phase(self.logger, name, self.timeout, work).await {
            self.error.get_or_insert(error);
        }
    }

    async fn drain_writes(
        &mut self,
        name: &str,
        work: impl Future<Output = ()>,
        owners: impl IntoIterator<Item = Persistence>,
    ) {
        self.drain(name, work).await;
        for owner in owners {
            owner.seal();
            self.persistence.push(owner);
        }
    }

    async fn settle(&mut self) {
        for owner in std::mem::take(&mut self.persistence) {
            owner.wait().await;
        }
        for flush in std::mem::take(&mut self.flushes) {
            if let Err(error) = flush.await.map_err(Into::into).and_then(|result| result) {
                self.fail(error);
            }
        }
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

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };

    use garcon_base::workspace_lease::{
        AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease,
    };
    use garcon_ledger::{
        connection_setup::create_legacy_schema,
        migration::{
            BuildControl, BuildRequest, BuiltLedger, LedgerMigration, LedgerMigrationOptions,
            MigrationBuilder, MigrationFailure,
        },
        store::TranscriptLedgerStore,
    };
    use rusqlite::{Connection, params};
    use tokio::{sync::Notify, task::LocalSet, time::timeout};

    use super::*;
    use crate::workspace_lease::acquire_controller_lease;

    fn write_legacy(root: &std::path::Path) -> std::path::PathBuf {
        let directory = root.join("legacy-chat");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("ledger.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
        create_legacy_schema(&db).unwrap();
        db.execute(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES ('legacy-view', 'current', '2026-12-01T00:00:00.000Z', 1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO transcript_rows(view_id, ordinal, kind, at, client_message_id, payload_json)
             VALUES ('legacy-view', 1, 'notice', '2026-12-01T00:00:00.000Z', NULL, ?)",
            params![r#"{"providerMeta":null,"value":{"detail":{},"message":"synthetic"}}"#],
        )
        .unwrap();
        db.close().unwrap();
        path
    }

    #[tokio::test]
    async fn migration_ports_do_not_retain_controller_owners() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let controller = crate::server::Controller::start_for_test(
                    crate::server::tests::config(root.path()),
                )
                .await
                .unwrap();
                let chats = controller.chats();
                let owner_counts = || {
                    (
                        Rc::strong_count(&chats.registry()),
                        Rc::strong_count(&chats.execution.runtime.coordinator),
                        Rc::strong_count(chats.agent_registry()),
                    )
                };
                let before = owner_counts();
                let ports = super::super::startup_stages::ledger_migration_ports(chats);
                let with_ports = owner_counts();
                drop(ports);
                controller.shutdown().await.unwrap();
                assert_eq!(
                    with_ports, before,
                    "migration ports retained controller owners"
                );
            })
            .await;
    }

    #[tokio::test]
    async fn ledger_retirement_closes_an_attached_migration_on_finish_and_on_drop() {
        LocalSet::new()
            .run_until(async {
                for dropped in [false, true] {
                    let root = tempfile::tempdir().unwrap();
                    let lease = Rc::new(
                        acquire_controller_lease(
                            root.path(),
                            &root.path().join("workspace"),
                            Rc::new(|_| {}),
                        )
                        .await
                        .unwrap(),
                    );
                    let ledgers = root.path().join("ledgers");
                    std::fs::create_dir_all(&ledgers).unwrap();
                    let legacy = write_legacy(&ledgers);
                    let bytes = std::fs::read(&legacy).unwrap();
                    let store = Rc::new(
                        TranscriptLedgerStore::new_managed(
                            ledgers.to_str().unwrap(),
                            Default::default(),
                        )
                        .unwrap(),
                    );
                    store.register_chat_key("legacy-chat").unwrap();
                    let service = Rc::new(TranscriptLedgerService::new(
                        store.clone(),
                        Default::default(),
                    ));
                    let retirement =
                        LedgerRetirement::new(service, lease.clone(), None, oneshot::channel().0);
                    let migration = LedgerMigration::start(
                        &store,
                        Default::default(),
                        LedgerMigrationOptions {
                            startup_delay: Duration::from_millis(300),
                            ..Default::default()
                        },
                    );
                    retirement.attach_migration(migration.clone());
                    if dropped {
                        drop(retirement);
                    } else {
                        retirement.finish().await.unwrap();
                    }
                    tokio::time::timeout(Duration::from_secs(10), async {
                        while !migration.is_closed() || migration.is_worker_running() {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    })
                    .await
                    .unwrap();
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    assert_eq!(std::fs::read(&legacy).unwrap(), bytes, "dropped: {dropped}");
                    assert!(!legacy.with_file_name("ledger-v4.sqlite").exists());
                    assert_eq!(migration.worker_starts(), 0);
                    drop(store);
                    if let Ok(lease) = Rc::try_unwrap(lease) {
                        lease.release().await.unwrap();
                    }
                }
            })
            .await;
    }

    #[tokio::test]
    async fn a_cancelled_migration_holds_the_index_and_workspace_until_the_worker_exits() {
        struct HeldBuilder {
            started: Notify,
            cancelled: Notify,
            release: Mutex<mpsc::Receiver<()>>,
        }

        impl MigrationBuilder for HeldBuilder {
            fn build(
                &self,
                _: &BuildRequest,
                control: &BuildControl,
            ) -> Result<BuiltLedger, MigrationFailure> {
                self.started.notify_one();
                let release = self.release.lock().unwrap();
                while !control.is_cancelled() {
                    if !matches!(
                        release.recv_timeout(Duration::from_millis(5)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return Err(MigrationFailure::cancelled());
                    }
                }
                self.cancelled.notify_one();
                release.recv_timeout(Duration::from_secs(10)).unwrap();
                Err(MigrationFailure::cancelled())
            }
        }

        LocalSet::new()
            .run_until(async {
                for dropped in [false, true] {
                    let root = tempfile::tempdir().unwrap();
                    let fixture =
                        crate::search::controller::tests::Fixture::within(root.path(), &[]);
                    let workspace = fixture.workspace();
                    let lease = Rc::new(
                        acquire_controller_lease(root.path(), workspace, Rc::new(|_| {}))
                            .await
                            .unwrap(),
                    );
                    let index = &fixture.controller;
                    index.initialize(true).await.unwrap();
                    let legacy = write_legacy(&workspace.join("ledgers"));
                    fixture.store.register_chat_key("legacy-chat").unwrap();
                    let (release, wait) = mpsc::channel();
                    let builder = Arc::new(HeldBuilder {
                        started: Notify::new(),
                        cancelled: Notify::new(),
                        release: Mutex::new(wait),
                    });
                    let (retired, after_retirement) = oneshot::channel();
                    let ledger =
                        LedgerRetirement::new(fixture.ledger.clone(), lease.clone(), None, retired);
                    let search = SearchRetirement::new(index.clone(), lease, after_retirement);
                    ledger.attach_migration(LedgerMigration::start(
                        &fixture.store,
                        Default::default(),
                        LedgerMigrationOptions {
                            startup_delay: Duration::ZERO,
                            builder: builder.clone(),
                            ..Default::default()
                        },
                    ));
                    let deadline = Duration::from_secs(10);
                    timeout(deadline, builder.started.notified()).await.unwrap();
                    let retirement = tokio::task::spawn_local(async move {
                        if dropped {
                            drop((ledger, search));
                        } else {
                            let (ledger, search) = tokio::join!(ledger.finish(), search.finish());
                            ledger.unwrap();
                            search.unwrap();
                        }
                    });
                    timeout(deadline, builder.cancelled.notified())
                        .await
                        .unwrap();
                    let successor = || {
                        acquire_workspace_lease(
                            workspace,
                            WorkspaceLeaseOptions {
                                retries: Some(0),
                                ..Default::default()
                            },
                        )
                    };
                    assert!(matches!(
                        successor().await,
                        Err(AcquireWorkspaceLeaseError::InUse(_))
                    ));
                    assert!(!index.index_released());
                    release.send(()).unwrap();
                    timeout(deadline, retirement).await.unwrap().unwrap();
                    let lease = timeout(deadline, async {
                        loop {
                            match successor().await {
                                Ok(lease) => break lease,
                                Err(AcquireWorkspaceLeaseError::InUse(_)) => {
                                    tokio::task::yield_now().await
                                }
                                Err(error) => panic!("{error}"),
                            }
                        }
                    })
                    .await
                    .unwrap();
                    assert!(index.index_released());
                    assert!(!legacy.with_file_name("ledger-v4.sqlite").exists());
                    let db = Connection::open_with_flags(
                        &legacy,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )
                    .unwrap();
                    assert_eq!(
                        db.query_row("SELECT COUNT(*) FROM transcript_rows", [], |row| row
                            .get::<_, i64>(0))
                            .unwrap(),
                        1
                    );
                    drop(db);
                    lease.release().await.unwrap();
                }
            })
            .await;
    }

    #[tokio::test]
    async fn dropped_retirements_release_the_search_index_only_after_the_ledger_drains() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let fixture = crate::search::controller::tests::Fixture::within(root.path(), &[]);
                let lease = Rc::new(
                    acquire_controller_lease(root.path(), fixture.workspace(), Rc::new(|_| {}))
                        .await
                        .unwrap(),
                );
                let key = fixture.store.register_chat_key("held").unwrap();
                let pin = fixture.store.ensure_open_pinned(&key).await.unwrap();
                let index = &fixture.controller;
                index.initialize(true).await.unwrap();
                let (ledger_retired, after_ledger_retired) = oneshot::channel();
                let ledger = LedgerRetirement::new(
                    fixture.ledger.clone(),
                    lease.clone(),
                    None,
                    ledger_retired,
                );
                let search =
                    SearchRetirement::new(index.clone(), lease.clone(), after_ledger_retired);

                drop(ledger);
                drop(search);
                tokio::time::sleep(Duration::from_millis(500)).await;
                assert!(
                    !index.index_released(),
                    "search released its index while the ledger was still draining"
                );
                drop(pin);
                tokio::time::timeout(Duration::from_secs(10), async {
                    while !index.index_released() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                tokio::time::timeout(Duration::from_secs(10), async {
                    while Rc::strong_count(&lease) > 1 {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                if let Ok(lease) = Rc::try_unwrap(lease) {
                    lease.release().await.unwrap();
                }
            })
            .await;
    }
}
