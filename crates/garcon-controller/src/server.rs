mod catalog_configuration;
mod cleanup;
mod executor_routes;
mod generation_routes;
mod local_executor;
mod provider_catalog_routes;
mod provider_utility_routes;
#[cfg(test)]
mod reverse_cli_startup_test;
#[cfg(test)]
mod rollback_fixture;
mod runtime_environment;
#[cfg(test)]
mod test_hooks;

use std::cell::Cell;
use std::error::Error;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use garcon_base::event_loop::report_slow_steps;
use garcon_base::event_loop_stalls::{ActivityTracker, EventLoopStallOptions};
use garcon_base::executor_path::to_executor_path;
use garcon_base::log::{Logger, create_logger};
use garcon_base::panic_containment::{contain_future, test_fault};
use garcon_base::runtime_thread::build_server_runtime;
use garcon_base::server_runtime::{ServerListener, advertised_server_url, log_server_ready};
use garcon_base::shutdown_signal::ShutdownSignal;
use garcon_base::subscription::Subscription;
use garcon_base::timer_resolution::HighResolutionTimerGuard;
use garcon_chats::chat_id_allocator::ChatIdAllocator;
use garcon_contract::git_execution::GH_DETAIL_TIMEOUT_MS;
use garcon_contract::server_runtime::CliContext;
use garcon_contract::ws_revision_invalidations::TicketsInvalidatedMessage;
use garcon_execution::scheduled_prompts::registered_commands::RegisteredScheduledPromptCommands;
use garcon_http::app_title::resolve_public_app_title;
use garcon_http::cli_listener::{CliListener, CliListenerOptions};
use garcon_http::compose_routes::compose_routes;
use garcon_http::controller_cli_routes::HttpControllerCliRoutes;
use garcon_http::http_request::HttpAuthentication;
use garcon_http::http_route::{HttpRouteOptions, HttpRouter};
use garcon_http::listener::Listener;
use garcon_http::routes::chat_boards::create_chat_board_routes;
use garcon_http::routes::chat_canvases::create_canvas_routes;
use garcon_http::routes::{
    auth::AuthRoutes,
    chat_commands::create_fork_handoff_routes,
    chat_parent::create_chat_parent_routes,
    chat_tags::create_chat_tag_routes,
    chat_ticket_source::create_chat_ticket_source_routes,
    create_edge_routes,
    executors::{create_executor_connection_routes, create_executor_management_routes},
    files::create_files_routes,
    folders::create_folder_routes,
    gh::create_gh_routes,
    git::create_git_routes,
    project_resolution::create_project_resolution_routes,
    saved_searches::create_saved_search_routes,
    session_name::create_session_name_routes,
    r#static::StaticRoutes,
    terminals::create_terminal_routes,
    ticket_projects::create_ticket_project_routes,
    tickets::create_ticket_routes,
};
use garcon_http::ws::{
    BrowserSocketLimits, BrowserSocketOptions, BrowserSockets, CHAT_TOPIC, ExecutorSockets,
};
use garcon_interface::execution_runtime::ExecutionRuntimeApi;
use garcon_interface::resources::ExecutorResult;
use garcon_js::SystemClock;
use garcon_remote_client::remote_client::cli_dispatcher::ControllerCliDispatcher;
use garcon_stores::auth::passwords::BunPasswords;
use garcon_stores::auth::service::AuthService;
use garcon_stores::auth::store::AuthAccountStore;
use garcon_stores::auth::token::AuthTokens;
use garcon_stores::chat_canvas::store::CanvasStore;
use garcon_stores::executors::config_store::ExecutorConfigStore;
use garcon_stores::telegram_settings_store::TelegramSettingsStore;
use garcon_stores::tickets::service::TicketServiceOptions;
use tokio_util::sync::CancellationToken;

use self::catalog_configuration::CatalogConfiguration;
use self::cleanup::{ControllerResources, LedgerRetirement, RunningListener};
use self::local_executor::LocalExecutorSupervisor;
use super::chat_surface::{ChatSurfaceOptions, start_chat_surface};
use super::config::{ServerConfig, help_text};
use super::execution::LocalExecutor;
use super::provider_configuration::{ProviderConfiguration, ProviderProfiles};
use super::pull_request_reviews::setup_worker::PullRequestReviewsRuntime;
use super::scheduled_prompts::{ScheduledPromptDeps, ScheduledPrompts};
use super::workspace_features::{WorkspaceFeaturesOptions, compose_workspace_features};
use super::workspace_lease::{ControllerLease, acquire_controller_lease};
use super::workspace_version::open_workspace;

pub use super::provider_configuration::LocalCredentials;
pub use garcon_base::panic_containment::install_panic_hook;
pub use garcon_base::runtime_thread::run_on_server_thread;
pub use runtime_environment::{ControllerStartup, install as install_runtime_environment};
#[cfg(test)]
pub(crate) use test_hooks::ControllerTestHooks;

pub struct LocalExecutorContext<'a> {
    pub config: &'a ServerConfig,
    pub workspace_dir: &'a Path,
    pub credentials: Rc<LocalCredentials>,
}

pub(crate) const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(test)]
pub(crate) const TEST_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub struct Controller {
    pub address: SocketAddr,
    pub instance_id: String,
    listener: RunningListener,
    cli_listener: RunningListener<Result<(), garcon_http::cli_listener::CloseError>>,
    // Drop order keeps both leases held through resource teardown.
    resources: ControllerResources,
    lease: Rc<ControllerLease>,
    lease_lost: CancellationToken,
    fatal_shutdown: CancellationToken,
    shutting_down: Rc<Cell<bool>>,
    logger: Rc<dyn Logger>,
}

struct StartingController {
    // A cancelled bind must drop opened resources while still holding the lease.
    resources: ControllerResources,
    lease: Rc<ControllerLease>,
}

/// What the startup step contributes as Local.
enum LocalStart {
    InProcess(Rc<dyn ExecutionRuntimeApi>),
    Managed(Box<LocalExecutorSupervisor>),
}

/// Runs `garcon-controller` on its server thread. Local is a managed
/// `garcon-executor` child unless the configuration starts without it (ADR-030).
pub fn run(startup: ControllerStartup) -> ExitCode {
    run_on_server_thread("garcon-controller", move || {
        run_with_local(startup, async |context| {
            start_configured_local(context.config).await
        })
    })
}

/// Runs `garcon-server`, which composes Local in process until it is retired.
pub fn run_starting_local(
    startup: ControllerStartup,
    start_local: impl AsyncFnOnce(
        LocalExecutorContext<'_>,
    ) -> ExecutorResult<Option<Rc<dyn ExecutionRuntimeApi>>>,
) -> ExitCode {
    run_with_local(startup, async |context| {
        Ok(start_local(context).await?.map(LocalStart::InProcess))
    })
}

async fn start_configured_local(config: &ServerConfig) -> ExecutorResult<Option<LocalStart>> {
    if !config.local_executor_enabled {
        return Ok(None);
    }
    let supervisor = LocalExecutorSupervisor::bind(
        config,
        #[cfg(test)]
        Default::default(),
    )
    .await?;
    Ok(Some(LocalStart::Managed(Box::new(supervisor))))
}

fn run_with_local(
    startup: ControllerStartup,
    start_local: impl AsyncFnOnce(LocalExecutorContext<'_>) -> ExecutorResult<Option<LocalStart>>,
) -> ExitCode {
    let result = startup
        .0
        .map_err(Box::<dyn Error>::from)
        .and_then(|config| {
            if let Some(config) = config {
                run_process(config, start_local)
            } else {
                print!("{}", help_text());
                Ok(())
            }
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            create_logger("server").error(&format!("Failed to start or stop server: {error}"));
            ExitCode::FAILURE
        }
    }
}

fn run_process(
    config: ServerConfig,
    start_local: impl AsyncFnOnce(LocalExecutorContext<'_>) -> ExecutorResult<Option<LocalStart>>,
) -> Result<(), Box<dyn Error>> {
    let runtime = build_server_runtime()?;
    let result =
        tokio::task::LocalSet::new().block_on(&runtime, run_until_shutdown(config, start_local));
    // The original calls process.exit once its orderly shutdown returns
    // (legacy/server/controller/server.ts:971), so a blocking read left behind by the
    // teardown cannot hold the process open. Dropping the runtime waits for it.
    runtime.shutdown_background();
    result
}

async fn run_until_shutdown(
    config: ServerConfig,
    start_local: impl AsyncFnOnce(LocalExecutorContext<'_>) -> ExecutorResult<Option<LocalStart>>,
) -> Result<(), Box<dyn Error>> {
    let signal = ShutdownSignal::register()?;
    let controller = Controller::start_with_optional_local(config, start_local).await?;
    wait_for_shutdown(controller, signal.wait()).await
}

async fn wait_for_shutdown(
    controller: Controller,
    shutdown_signal: impl std::future::Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let fatal = controller.fatal_shutdown_token();
    tokio::select! {
        () = shutdown_signal => {}
        () = fatal.cancelled() => {}
    }
    controller.shutdown().await?;
    if fatal.is_cancelled() {
        return Err("A critical controller task stopped; the controller shut down".into());
    }
    Ok(())
}

impl Controller {
    /// Starts the controller on the caller's LocalSet.
    pub async fn start(
        config: ServerConfig,
        local: Rc<dyn ExecutionRuntimeApi>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_with_local(config, async move |_| Ok(local)).await
    }

    pub async fn start_with_local(
        config: ServerConfig,
        start_local: impl AsyncFnOnce(
            LocalExecutorContext<'_>,
        ) -> ExecutorResult<Rc<dyn ExecutionRuntimeApi>>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_with_optional_local(config, async move |context| {
            start_local(context)
                .await
                .map(|local| Some(LocalStart::InProcess(local)))
        })
        .await
    }

    pub async fn start_without_local(config: ServerConfig) -> Result<Self, Box<dyn Error>> {
        Self::start_with_optional_local(config, async |_| Ok(None)).await
    }

    async fn start_with_optional_local(
        config: ServerConfig,
        start_local: impl AsyncFnOnce(LocalExecutorContext<'_>) -> ExecutorResult<Option<LocalStart>>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_with_local_resources(
            config,
            start_local,
            ControllerResources::default(),
            Rc::new(create_logger("server")),
            bind_listener,
        )
        .await
    }

    /// Starts with an in-process Local runtime and injected resources.
    #[cfg(test)]
    async fn start_with_resources(
        config: ServerConfig,
        start_local: impl AsyncFnOnce(
            LocalExecutorContext<'_>,
        ) -> ExecutorResult<Option<Rc<dyn ExecutionRuntimeApi>>>,
        resources: ControllerResources,
        logger: Rc<dyn Logger>,
        bind: impl AsyncFnOnce(&ServerConfig) -> ListenerBinding,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_with_local_resources(
            config,
            async move |context| Ok(start_local(context).await?.map(LocalStart::InProcess)),
            resources,
            logger,
            bind,
        )
        .await
    }

    async fn start_with_local_resources(
        config: ServerConfig,
        start_local: impl AsyncFnOnce(LocalExecutorContext<'_>) -> ExecutorResult<Option<LocalStart>>,
        mut resources: ControllerResources,
        logger: Rc<dyn Logger>,
        bind: impl AsyncFnOnce(&ServerConfig) -> ListenerBinding,
    ) -> Result<Self, Box<dyn Error>> {
        if std::env::var_os("GARCON_AGENT_EXECUTOR_CONFIG").is_some_and(|value| !value.is_empty()) {
            return Err("GARCON_AGENT_EXECUTOR_CONFIG is no longer supported. Add executors in the app and use a fresh workspace for experimental remote-only chats.".into());
        }
        if config.rollback_carry_over_migration {
            return Err("--rollback-carryover-migration is not supported by the Rust controller; use Garcon 0.4.2".into());
        }
        resources.timer_resolution = Some(Rc::new(HighResolutionTimerGuard::acquire()));
        let lease_lost = CancellationToken::new();
        let lost = lease_lost.clone();
        let fatal_shutdown = CancellationToken::new();
        let fatal = fatal_shutdown.clone();
        let lease_logger = create_logger("server");
        let lease = acquire_controller_lease(
            Path::new(&config.config_dir),
            Path::new(&config.workspace_dir),
            Rc::new(move |error| {
                lost.cancel();
                fatal.cancel();
                lease_logger.error(&format!("Workspace lease was compromised: {error}"));
            }),
        )
        .await?;
        let mut startup = StartingController {
            resources,
            lease: Rc::new(lease),
        };
        let shutting_down = startup.resources.shutting_down.clone();
        let activities = startup.resources.activities.clone();
        let result = bind_controller(
            &config,
            &startup.lease,
            Rc::clone(&shutting_down),
            &logger,
            start_local,
            &mut startup.resources,
            bind,
        )
        .await;
        let BoundController {
            listener,
            cli_listener,
            router,
            address,
            instance_id,
        } = match result {
            Ok(values) => values,
            Err(error) => {
                shutting_down.set(true);
                if let Err(cleanup) = startup
                    .resources
                    .close_owned(None, None, startup.lease, logger.clone())
                    .await
                {
                    logger.warn(&format!("Failed to clean up controller startup: {cleanup}"));
                }
                return Err(error);
            }
        };
        startup.resources.event_loop_reporting =
            Some(observe_event_loop(&activities, logger.clone()));
        let listener_shutdown = CancellationToken::new();
        let cli_stop = CancellationToken::new();
        let cli_listener = tokio::task::spawn_local({
            let stop = cli_stop.clone();
            let fatal = fatal_shutdown.clone();
            let logger = logger.clone();
            async move {
                match contain_future("cli.accept", cli_listener.serve(stop.clone())).await {
                    Ok(result) => {
                        if !stop.is_cancelled() {
                            fatal.cancel();
                            logger.error("CLI listener stopped without a shutdown request");
                        }
                        result
                    }
                    Err(report) => {
                        fatal.cancel();
                        report.log(logger.as_ref(), "CLI listener panicked");
                        Ok(())
                    }
                }
            }
        });
        let cli_listener = RunningListener {
            task: cli_listener,
            stop: cli_stop,
        };
        let router = Rc::new(router);
        let listener = tokio::task::spawn_local({
            let stop = listener_shutdown.clone();
            let fatal = fatal_shutdown.clone();
            let logger = logger.clone();
            async move {
                let serve = listener.serve(
                    move |request, peer| {
                        let router = Rc::clone(&router);
                        async move { router.handle(request, peer).await }
                    },
                    stop.clone(),
                );
                let result = contain_future("http.accept", async {
                    test_fault::maybe_panic("http.accept");
                    serve.await;
                })
                .await;
                match result {
                    Err(report) => {
                        fatal.cancel();
                        report.log(logger.as_ref(), "HTTP listener panicked");
                    }
                    Ok(()) if !stop.is_cancelled() => {
                        fatal.cancel();
                        logger.error("HTTP listener stopped without a shutdown request");
                    }
                    Ok(()) => {}
                }
            }
        });
        let listener = RunningListener {
            task: listener,
            stop: listener_shutdown,
        };
        log_server_ready(
            &logger.as_ref(),
            ServerListener {
                bind_address: &config.bind_address,
                port: f64::from(address.port()),
                auth_disabled: config.auth_disabled,
                base_path: Some(&config.base_path),
            },
        );
        if let Some(chats) = &startup.resources.chats {
            chats.repair_metadata(
                #[cfg(test)]
                startup.resources.test.metadata_repair_gate.take(),
            );
        }
        Ok(Self {
            address,
            instance_id,
            listener,
            cli_listener,
            resources: startup.resources,
            lease: startup.lease,
            lease_lost,
            fatal_shutdown,
            shutting_down,
            logger,
        })
    }

    pub fn reviews(&self) -> Rc<PullRequestReviewsRuntime> {
        // INFALLIBLE: successful startup has already installed the workspace features.
        self.resources
            .features
            .as_ref()
            .expect("workspace features were initialized")
            .reviews()
    }

    pub async fn lease_lost(&self) {
        self.lease_lost.cancelled().await;
    }

    pub fn fatal_shutdown_token(&self) -> CancellationToken {
        self.fatal_shutdown.clone()
    }

    #[cfg(test)]
    fn chats(&self) -> &crate::chat_surface::StartedChatSurface {
        self.resources.chats.as_ref().unwrap()
    }

    #[cfg(test)]
    fn scheduled(&self) -> &crate::scheduled_prompts::ScheduledPrompts {
        self.resources.scheduled.as_ref().unwrap()
    }

    #[cfg(test)]
    pub(crate) async fn start_with_test_hooks(
        config: ServerConfig,
        local: Option<Rc<dyn ExecutionRuntimeApi>>,
        hooks: ControllerTestHooks,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_with_resources(
            config,
            async move |_| Ok(local),
            ControllerResources::with_test_hooks(hooks),
            Rc::new(create_logger("server")),
            bind_listener,
        )
        .await
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn start_managed_with_test_hooks(
        config: ServerConfig,
        mut hooks: ControllerTestHooks,
    ) -> Result<Self, Box<dyn Error>> {
        let local = std::mem::take(&mut hooks.local_executor);
        Self::start_with_local_resources(
            config,
            async move |context| {
                let supervisor = LocalExecutorSupervisor::bind(context.config, local).await?;
                Ok(Some(LocalStart::Managed(Box::new(supervisor))))
            },
            ControllerResources::with_test_hooks(hooks),
            Rc::new(create_logger("server")),
            bind_listener,
        )
        .await
    }

    #[cfg(test)]
    fn with_test_shutdown_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.resources.test.shutdown_timeout = Some(timeout);
        self
    }

    pub async fn shutdown(self) -> Result<(), Box<dyn Error>> {
        self.shutting_down.set(true);
        self.cli_listener.stop.cancel();
        self.resources
            .close_owned(
                Some(self.listener),
                Some(self.cli_listener),
                self.lease,
                self.logger,
            )
            .await
    }
}

struct BoundController {
    listener: Listener,
    cli_listener: CliListener,
    router: HttpRouter,
    address: SocketAddr,
    instance_id: String,
}

type ListenerBinding = Result<(Listener, SocketAddr), Box<dyn Error>>;

fn observe_event_loop(activities: &Rc<ActivityTracker>, logger: Rc<dyn Logger>) -> Subscription {
    let stop_stalls = activities.monitor_event_loop_stalls(
        {
            let logger = logger.clone();
            move |stall| {
                logger.warn(&format!(
                    "Event loop stalled, stallMs: {}, heapUsedMb: {}, activities: {:?}",
                    stall.stall_ms, stall.heap_used_mb, stall.activities,
                ));
            }
        },
        EventLoopStallOptions::default(),
    );
    let stop_slow_steps = report_slow_steps(Rc::new(move |operation, step_ms| {
        logger.warn(&format!(
            "Slow step, operation: {operation}, stepMs: {}",
            garcon_js::math_round(step_ms),
        ));
    }));
    Subscription::new(move || {
        stop_stalls();
        stop_slow_steps();
    })
}

async fn bind_controller(
    config: &ServerConfig,
    lease: &Rc<ControllerLease>,
    shutting_down: Rc<Cell<bool>>,
    logger: &Rc<dyn Logger>,
    start_local: impl AsyncFnOnce(LocalExecutorContext<'_>) -> ExecutorResult<Option<LocalStart>>,
    resources: &mut ControllerResources,
    bind: impl AsyncFnOnce(&ServerConfig) -> ListenerBinding,
) -> Result<BoundController, Box<dyn Error>> {
    let activities = &resources.activities;
    let instance_id = uuid::Uuid::new_v4().to_string();
    open_workspace(lease.workspace_dir()).await?;
    let clock: Rc<dyn garcon_js::Clock> = Rc::new(SystemClock);
    #[cfg(test)]
    let clock = resources.test.clock.take().unwrap_or(clock);
    let store = AuthAccountStore::open(&config.config_dir, clock.clone()).await?;
    let auth = Rc::new(AuthService::new(
        store,
        AuthTokens::new(config.jwt_token_expiry.clone(), clock.clone()),
        Rc::new(BunPasswords),
        clock.clone(),
    ));
    let auth_routes = resources.auth_routes.insert(AuthRoutes::new(
        auth.clone(),
        config.auth_disabled,
        config.trust_proxy_enabled,
    )?);
    let profiles = ProviderProfiles::open(&config.config_dir, clock.clone()).await?;
    let executors = resources
        .executors
        .insert(ExecutorConfigStore::open(&lease.workspace_dir().to_string_lossy()).await?);
    let providers = resources
        .providers
        .insert(ProviderConfiguration::open(profiles, lease.workspace_dir(), executors).await?);
    #[cfg(not(test))]
    let telegram = TelegramSettingsStore::open(&config.config_dir, clock.clone()).await?;
    #[cfg(test)]
    let telegram = match resources.test.telegram_settings_writes.take() {
        Some(gate) => {
            garcon_stores::telegram_settings_store::testing::open_gated(
                &config.config_dir,
                clock.clone(),
                gate,
            )
            .await?
        }
        None => TelegramSettingsStore::open(&config.config_dir, clock.clone()).await?,
    };
    let telegram = Rc::new(telegram);
    let canvases = resources.canvases.insert(CanvasStore::new(
        &lease.workspace_dir().to_string_lossy(),
        clock.clone(),
    ));
    let catalogs = resources.catalogs.insert(
        CatalogConfiguration::open(&lease.workspace_dir().to_string_lossy(), clock.as_ref())
            .await?,
    );
    if !garcon_js::is_integer(config.max_ws_clients.0) || config.max_ws_clients.0 < 1.0 {
        return Err("WebSocket maximum must be a positive integer".into());
    }
    if config.http_idle_timeout_seconds.0 > f64::from(u8::MAX) {
        return Err("HTTP idle timeout must be at most 255 seconds".into());
    }
    let socket_options = BrowserSocketOptions {
        max_clients: config.max_ws_clients.0 as usize,
        limits: BrowserSocketLimits::from_config(
            config.ws_max_payload_length,
            config.ws_idle_timeout_seconds,
            config.ws_backpressure_limit,
        )?,
        auth_disabled: config.auth_disabled,
        shutting_down: Rc::clone(&shutting_down),
    };
    let credentials = providers.local_credentials();
    let local = match start_local(LocalExecutorContext {
        config,
        workspace_dir: lease.workspace_dir(),
        credentials: credentials.clone(),
    })
    .await?
    {
        Some(LocalStart::InProcess(local)) => {
            credentials.bind(&local);
            Some(LocalExecutor::InProcess(local))
        }
        Some(LocalStart::Managed(supervisor)) => Some(LocalExecutor::Managed(
            resources.local_executor.insert(*supervisor).link(),
        )),
        None => None,
    };
    // A slow database open must not consume the chat surface's startup search publication window.
    #[cfg(not(test))]
    let prepared_tickets =
        garcon_stores::tickets::setup::prepare_tickets(lease.workspace_dir()).await;
    #[cfg(test)]
    let prepared_tickets = garcon_stores::tickets::setup::prepare_tickets_with_options(
        lease.workspace_dir(),
        std::mem::take(&mut resources.test.ticket_store),
    )
    .await;
    #[cfg(not(test))]
    let prepared_reviews = super::pull_request_reviews::setup_worker::prepare_reviews(
        lease.workspace_dir(),
        clock.now_ms(),
    )
    .await;
    #[cfg(test)]
    let prepared_reviews =
        super::pull_request_reviews::setup_worker::prepare_reviews_with_test_options(
            lease.workspace_dir(),
            clock.now_ms(),
            std::mem::take(&mut resources.test.review_store),
        )
        .await;
    let chats = resources.chats.insert(
        start_chat_surface(ChatSurfaceOptions {
            workspace: lease.workspace_dir(),
            base_path: config.base_path.clone(),
            trust_proxy: config.trust_proxy_enabled,
            shared_page: garcon_http::routes::shares::SharedPageOptions {
                web_build_dir: PathBuf::from(&config.web_build_dir),
                public_url: config.public_url.clone(),
            },
            instance_id: instance_id.clone(),
            local,
            config: executors.clone(),
            preambles: catalogs.stores.preambles.clone(),
            max_sessions: config.max_sessions.0,
            providers,
            logger: logger.clone(),
            activities: activities.clone(),
            clock: clock.clone(),
            ledger_opened: Box::new({
                let retirement = &mut resources.ledger_retirement;
                let timer_resolution = resources.timer_resolution.clone();
                move |ledger| {
                    *retirement = Some(LedgerRetirement::new(
                        ledger,
                        lease.clone(),
                        timer_resolution,
                    ));
                }
            }),
            #[cfg(test)]
            test: std::mem::take(&mut resources.test.chat_surface),
            bind_browser: Box::new({
                let instance_id = instance_id.clone();
                let activities = activities.clone();
                let (auth, clock) = (auth.clone(), clock.clone());
                move |chat, terminals| {
                    BrowserSockets::new_with_chat_services(
                        socket_options,
                        auth,
                        instance_id,
                        clock,
                        chat,
                        terminals,
                        activities,
                    )
                }
            }),
        })
        .await?,
    );
    // Local is ready before anything reads it, as an in-process Local was.
    if let Some(local) = &mut resources.local_executor {
        local
            .launch(&chats.execution.runtime.manager, lease)
            .await?;
    }
    let browser_sockets = chats.sockets.clone();
    let boards = chats.boards.clone();
    let chat_ids = Rc::new(ChatIdAllocator::new(clock.clone()));
    let scheduled = resources
        .scheduled
        .insert(Rc::new(ScheduledPrompts::initialize(ScheduledPromptDeps {
            workspace: lease.workspace_dir(),
            chats: chats.registry(),
            directory: chats.execution.runtime.directory.clone(),
            inspect_project: chats.execution.runtime.manager.clone(),
            preambles: catalogs.stores.preambles.clone(),
            commands: RegisteredScheduledPromptCommands::new(
                chats.execution.start_commands.clone(),
                chats.execution.queue_commands.clone(),
                chats.execution.session_commands.clone(),
            ),
            chat_ids: chat_ids.clone(),
            retain_executor_references: chats.execution.runtime.retain_executor_references.clone(),
            retain_provider_references: providers.settings_options().retain_provider_references,
            clock: clock.clone(),
        })));
    scheduled.on_invalidated(&browser_sockets);
    let features =
        resources
            .features
            .insert(compose_workspace_features(WorkspaceFeaturesOptions {
                prepared_reviews,
                execution: &chats.execution,
                registry: chats.registry(),
                chat_ids: chat_ids.clone(),
                settings: chats.settings.clone(),
                metadata: chats.execution.start_commands.metadata.clone(),
                sockets: chats.sockets.clone(),
                telegram,
                providers: providers.access().store.clone(),
                clock: clock.clone(),
                project_base_path: chats
                    .execution
                    .runtime
                    .manager
                    .local_project_base_path()
                    .map_or_else(
                        || to_executor_path(&config.project_base_path, None),
                        str::to_owned,
                    ),
                search_settings: chats.search_settings(),
                #[cfg(test)]
                telegram_transport: resources.test.telegram_transport.take(),
            })?);
    let executor_sockets = resources
        .executor_sockets
        .insert(Rc::new(ExecutorSockets::new({
            let manager = Rc::downgrade(&chats.execution.runtime.manager);
            move |executor_id| manager.upgrade()?.inbound_link(executor_id)
        })?));
    let settings = chats.settings.clone();
    let folder_routes = create_folder_routes(&settings, clock.clone());
    let saved_search_routes = create_saved_search_routes(&settings, clock.clone());
    let session_name_routes = create_session_name_routes(&settings, chats.registry());
    let catalog_routes = catalogs.routes(chats, clock.clone())?;
    let provider_utility_routes = provider_utility_routes::create_provider_utility_routes(
        &chats.execution,
        providers.access(),
        clock.clone(),
        config.http_idle_timeout_seconds.0,
    )?;
    let generation_routes = generation_routes::create_generation_routes(
        settings.clone(),
        chats.registry(),
        chats.execution.runtime.title_generator.clone(),
        config.trust_proxy_enabled,
    )?;
    let (model_catalog_cache, model_catalog_subscriptions) =
        provider_catalog_routes::create_model_catalog_cache(
            &chats.execution.runtime.manager,
            clock.clone(),
            logger.clone(),
        );
    resources.model_catalog_subscriptions = Some(model_catalog_subscriptions);
    let provider_routes = providers.routes(
        &browser_sockets,
        &model_catalog_cache,
        Rc::new({
            let registry = chats.registry();
            let ownership = chats.ownership.clone();
            let scheduled = scheduled.clone();
            let reviews = features.reviews();
            let settings = settings.clone();
            move |id| {
                registry.references_api_provider(id)
                    || ownership.references_api_provider(id)
                    || scheduled.references_api_provider(id)
                    || reviews.references_api_provider(id)
                    || settings.references_api_provider(id)
            }
        }),
    );
    let provider_catalog_routes = provider_catalog_routes::create_provider_catalog_routes(
        &chats.execution,
        providers.access(),
        model_catalog_cache.clone(),
        clock.clone(),
    )?;
    let title_settings = settings.clone();
    let edge_routes = create_edge_routes(
        StaticRoutes {
            web_build_dir: PathBuf::from(&config.web_build_dir),
            base_path: config.base_path.clone(),
            app_title: Rc::new(move || {
                let current = title_settings.snapshot();
                resolve_public_app_title(&current.ui, current.remote_settings_version)
            }),
        },
        auth_routes,
    )?;
    let ticket_sockets = Rc::downgrade(&browser_sockets);
    let (tickets, ticket_owner) = prepared_tickets
        .bind(TicketServiceOptions {
            chat_exists: Rc::new({
                let registry = chats.registry();
                move |chat_id| registry.has_chat(chat_id)
            }),
            commands_enabled: Rc::new(move || {
                let commands = settings.feature_settings().agent_commands;
                commands.enabled && commands.tickets
            }),
            on_invalidated: Some(Rc::new(move |revision| {
                let Some(sockets) = ticket_sockets.upgrade() else {
                    return Ok(());
                };
                let payload = serde_json::to_vec(&TicketsInvalidatedMessage::new(revision))?;
                sockets.publish(CHAT_TOPIC, &payload.into());
                Ok(())
            })),
            clock: clock.clone(),
        })
        .into_owned();
    resources.tickets = Some(ticket_owner);
    chats.bind_agent_commands(
        clock,
        chat_ids,
        scheduled,
        tickets.clone(),
        garcon_stores::api_providers::service::ApiProviderService::new(providers.access()),
    )?;
    // A due schedule can start a turn as soon as the scheduler starts.
    scheduled.start().await?;
    let idle = config.http_idle_timeout_seconds.0;
    let git_budget_ms = if idle > 0.0 {
        (idle * 1000.0 - 2000.0).max(1000.0)
    } else {
        GH_DETAIL_TIMEOUT_MS as f64
    };
    let routes = compose_routes([
        &edge_routes,
        &create_executor_connection_routes(
            executors,
            config.public_url.clone(),
            config.base_path.clone(),
        ),
        &create_executor_management_routes(
            &chats.execution.runtime.manager,
            config.public_url.clone(),
            config.base_path.clone(),
        ),
        &provider_utility_routes,
        &create_ticket_routes(&tickets),
        &create_ticket_project_routes(chats.execution.runtime.manager.clone()),
        &create_chat_ticket_source_routes(chats.registry(), chats.transcript_reader()),
        &chats.routes,
        &chats.command_routes()?,
        &create_chat_tag_routes(&chats.execution.chat_tags),
        &create_chat_parent_routes(chats.parents.clone()),
        &create_fork_handoff_routes(chats.fork_handoff.clone()),
        &chats.search_routes,
        &create_files_routes(chats.registry(), chats.execution.runtime.manager.clone()),
        &create_gh_routes(chats.execution.runtime.manager.clone(), git_budget_ms),
        &create_git_routes(chats.execution.runtime.manager.clone(), git_budget_ms),
        &generation_routes::create_git_generation_routes(&chats.execution, chats.settings.clone()),
        &create_terminal_routes(chats.terminals.clone()),
        &create_project_resolution_routes(
            chats.registry(),
            chats.execution.runtime.manager.clone(),
        ),
        &provider_catalog_routes,
        &provider_routes,
        &generation_routes,
        &folder_routes,
        &saved_search_routes,
        &session_name_routes,
        &scheduled.routes(),
        &catalog_routes,
        &create_chat_board_routes(&boards),
        &create_canvas_routes(canvases),
        features.routes(),
    ])?;
    #[cfg(test)]
    {
        resources.test.workspace_route_inventory = routes
            .iter()
            .flat_map(|(path, methods)| {
                methods.iter().map(move |(method, route)| {
                    (
                        format!("{method} {path}"),
                        route.metadata.workspace_mutation,
                    )
                })
            })
            .collect();
    }
    let cli_routes = Rc::new(
        HttpControllerCliRoutes::new(&routes)
            .with_workspace_writes(chats.http_workspace_writes.clone()),
    );
    let router = HttpRouter::new(
        routes,
        HttpRouteOptions {
            base_path: config.base_path.clone(),
            auth_disabled: config.auth_disabled,
            compression_enabled: config.http_compression_enabled,
            server_instance_id: Some(instance_id.clone()),
            shutting_down: shutting_down.clone(),
        },
        Rc::new(HttpAuthentication::new(auth)),
    )
    .with_activity_tracker(activities.clone())
    .with_workspace_writes(chats.http_workspace_writes.clone())
    .with_browser_sockets(browser_sockets.clone())
    .with_executor_sockets(executor_sockets.clone());
    // Installed before the listener binds, as in the original: remote executors are already
    // dialing and must not find the controller CLI still initializing.
    chats
        .execution
        .runtime
        .manager
        .set_cli_dispatcher(Rc::new(ControllerCliDispatcher::new(
            cli_routes.clone(),
            instance_id.clone(),
            config.workspace_name.clone(),
            Rc::new({
                let shutting_down = shutting_down.clone();
                move || shutting_down.get()
            }),
            activities.clone(),
        )));
    #[cfg(test)]
    if resources.test.close_reviews_on_start {
        features.reviews().close_blocking();
    }
    features.start()?;
    #[cfg(test)]
    if let Some(observe) = resources.test.before_listener_bind.take() {
        observe(tickets.clone(), features.reviews());
    }
    let (listener, address) = bind(config).await?;
    let cli_options = CliListenerOptions {
        web_origin: cli_web_origin(address)?,
        body_limit: config.max_request_body_size.0 as usize,
        idle_seconds: config.http_idle_timeout_seconds.0 as u8,
        quiescing: shutting_down,
        routes: cli_routes,
        activities: activities.clone(),
    };
    let cli_listener = CliListener::bind(
        Path::new(&config.config_dir),
        CliContext {
            server_instance_id: instance_id.clone(),
            default_executor_id: "local".into(),
            workspace_name: config.workspace_name.clone(),
        },
        cli_options,
    )
    .await?;
    resources.executor_changes = Some(executor_routes::ExecutorChanges::observe(
        &chats.execution.runtime.manager,
        &browser_sockets,
        chats.settings.clone(),
        providers.access().assignments.clone(),
        chats.ownership.clone(),
    ));
    Ok(BoundController {
        listener,
        cli_listener,
        router,
        address,
        instance_id,
    })
}

fn cli_web_origin(address: SocketAddr) -> Result<url::Url, url::ParseError> {
    let ip = match address.ip() {
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    url::Url::parse(&advertised_server_url(
        &ip.to_string(),
        f64::from(address.port()),
    ))
}

async fn bind_listener(config: &ServerConfig) -> ListenerBinding {
    let listener = Listener::bind(
        &config.bind_address,
        config.port,
        config.max_request_body_size.0 as usize,
        config.http_idle_timeout_seconds.0 as u8,
    )
    .await?;
    let address = listener.local_addr()?;
    Ok((listener, address))
}

#[cfg(test)]
mod tests {
    mod agent_command_faults;
    mod event_loop_monitor;
    #[cfg(target_os = "linux")]
    mod ledger_custody;
    mod local_credentials;
    mod search_status;
    mod share_shutdown;
    mod shutdown_bounds;
    mod shutdown_order;
    mod stalled_handoff;
    mod storage_startup;
    mod telegram_shutdown;
    mod workspace_write_shutdown;

    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::*;
    use crate::config::{ConfigEnvironment, parse_server_config};
    use garcon_base::workspace_lease::WORKSPACE_LOCK_NAME;
    use garcon_ipc::{Endpoint, RuntimeKind};
    use garcon_stores::settings::{SettingsStore, SettingsStoreOptions};
    use serde_json::Value;
    use tokio::fs;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::task::LocalSet;

    pub(super) fn config(root: &Path) -> ServerConfig {
        let args = vec![
            "--port=0".to_string(),
            "--base-path=/fixture".to_string(),
            "--bind-address=127.0.0.1".to_string(),
            format!("--config-dir={}", root.join("config").display()),
            format!("--workspace-dir={}", root.join("workspace").display()),
        ];
        parse_server_config(
            &args,
            &ConfigEnvironment {
                variables: &BTreeMap::new(),
                server_root: "/fixture",
                process_home: "/fixture/home",
            },
        )
        .unwrap()
    }

    async fn cli_endpoint(config_dir: &Path) -> Endpoint {
        Endpoint::resolve(config_dir, RuntimeKind::Controller)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn accept_loop_panic_runs_orderly_shutdown_and_fails_the_run() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let workspace_lock = Path::new(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let config_dir = PathBuf::from(&config.config_dir);
                let config_lock = config_dir.join(WORKSPACE_LOCK_NAME);
                let _fault = test_fault::arm_once("http.accept");
                let controller = Controller::start_without_local(config)
                    .await
                    .unwrap()
                    .with_test_shutdown_timeout(TEST_SHUTDOWN_TIMEOUT);
                let endpoint = cli_endpoint(&config_dir).await;
                assert!(endpoint.is_present().await.unwrap());
                let error = tokio::time::timeout(
                    TEST_SHUTDOWN_TIMEOUT * 3,
                    wait_for_shutdown(controller, std::future::pending()),
                )
                .await
                .unwrap()
                .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "A critical controller task stopped; the controller shut down"
                );
                assert!(!endpoint.is_present().await.unwrap());
                assert!(!workspace_lock.exists());
                assert!(!config_lock.exists());
            })
            .await;
    }

    #[tokio::test]
    async fn failed_start_awaits_local_disposal_before_and_after_manager_ownership() {
        use super::rollback_fixture::DisposeProbe;

        #[derive(Debug)]
        enum FailedStage {
            Artifacts,
            Stores,
            Journal,
            Listener,
        }

        LocalSet::new()
            .run_until(async {
                for stage in [
                    FailedStage::Artifacts,
                    FailedStage::Stores,
                    FailedStage::Journal,
                    FailedStage::Listener,
                ] {
                    let root = tempfile::tempdir().unwrap();
                    let mut config = config(root.path());
                    let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                        .await
                        .unwrap();
                    let workspace = PathBuf::from(&config.workspace_dir);
                    if matches!(stage, FailedStage::Listener) {
                        config.port = occupied.local_addr().unwrap().port();
                    }
                    let local = Rc::new(DisposeProbe::default());
                    let result = Controller::start_with_local(config, async |_| {
                        match stage {
                            FailedStage::Artifacts => {
                                std::fs::write(workspace.join("shares"), "not a directory")
                                    .unwrap();
                            }
                            FailedStage::Stores => {
                                std::fs::write(workspace.join("chats.json"), "not json").unwrap();
                            }
                            FailedStage::Journal => {
                                std::fs::write(
                                    workspace.join("agent-ownership-journal.json"),
                                    "not json",
                                )
                                .unwrap();
                            }
                            FailedStage::Listener => {}
                        }
                        Ok(local.clone() as Rc<dyn ExecutionRuntimeApi>)
                    })
                    .await;
                    assert!(result.is_err());
                    assert_eq!(local.0.get(), 1, "failed stage: {stage:?}");
                    assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
                }
            })
            .await;
    }

    #[tokio::test]
    async fn propagates_scheduled_producer_startup_failure() {
        use super::rollback_fixture::DisposeProbe;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let workspace = PathBuf::from(&config.workspace_dir);
                let config_dir = PathBuf::from(&config.config_dir);
                let local = Rc::new(DisposeProbe::default());
                let result = Controller::start_with_resources(
                    config,
                    async |_| {
                        fs::write(
                            workspace.join("scheduled-prompts.json"),
                            r#"{"version":999,"prompts":[]}"#,
                        )
                        .await?;
                        Ok(Some(local.clone() as Rc<dyn ExecutionRuntimeApi>))
                    },
                    ControllerResources::default(),
                    Rc::new(create_logger("server")),
                    async |_| panic!("listener bound after scheduler startup failed"),
                )
                .await;

                let error = result
                    .err()
                    .expect("the bad schedule version must refuse startup");
                assert_eq!(
                    error.to_string(),
                    "Unsupported scheduled-prompts.json version: 999"
                );
                assert_eq!(local.0.get(), 1);
                assert!(!cli_endpoint(&config_dir).await.is_present().await.unwrap());
                assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
            })
            .await;
    }

    #[tokio::test]
    async fn review_dispatcher_failure_aborts_startup_before_binding() {
        use super::rollback_fixture::DisposeProbe;
        use garcon_base::domain_error::as_domain_error;
        use garcon_contract::error_codes::ErrorCode;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                let config_dir = PathBuf::from(&config.config_dir);
                let lock = PathBuf::from(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .unwrap();
                config.port = occupied.local_addr().unwrap().port();
                let local = Rc::new(DisposeProbe::default());

                let result = Controller::start_with_test_hooks(
                    config,
                    Some(local.clone() as Rc<dyn ExecutionRuntimeApi>),
                    ControllerTestHooks {
                        close_reviews_on_start: true,
                        ..Default::default()
                    },
                )
                .await;
                let error = result.err().unwrap();
                assert_eq!(
                    as_domain_error(error.as_ref()).map(|error| error.code),
                    Some(ErrorCode::PULL_REQUEST_REVIEW_STORAGE_UNAVAILABLE),
                    "{error}"
                );
                assert_eq!(local.0.get(), 1);
                assert!(!cli_endpoint(&config_dir).await.is_present().await.unwrap());
                assert!(!lock.exists());
            })
            .await;
    }

    #[tokio::test]
    async fn failed_listener_bind_closes_every_open_resource() {
        use super::rollback_fixture::DisposeProbe;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .unwrap();
                config.port = occupied.local_addr().unwrap().port();
                let workspace_lock = Path::new(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let resources = ControllerResources::default();
                let closed = resources.test.closed.clone();
                let local = Rc::new(DisposeProbe::default());
                let error = Controller::start_with_resources(
                    config,
                    async |_| Ok(Some(local.clone() as Rc<dyn ExecutionRuntimeApi>)),
                    resources,
                    Rc::new(create_logger("server")),
                    bind_listener,
                )
                .await
                .err()
                .expect("the occupied listener port must fail startup");
                assert_eq!(
                    error.downcast_ref::<std::io::Error>().unwrap().kind(),
                    std::io::ErrorKind::AddrInUse,
                );
                assert_eq!(
                    closed.borrow().as_slice(),
                    [
                        "provider observers",
                        "model_catalog_subscriptions",
                        "scheduled",
                        "browser sockets",
                        "executors",
                        "chats",
                        "executor_sockets",
                        "transcript rendering",
                        "auth_routes",
                        "chat settings",
                        "providers",
                        "catalogs",
                        "boards",
                        "canvases",
                        "workspace writes drain",
                        "features",
                        "tickets",
                    ]
                );
                assert_eq!(local.0.get(), 1);
                assert!(!workspace_lock.exists());
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_drains_executor_changes_before_their_stores_and_local() {
        use super::rollback_fixture::DisposeProbe;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let resources = ControllerResources::default();
                let closed = resources.test.closed.clone();
                let local = Rc::new(DisposeProbe::default());
                let controller = Controller::start_with_resources(
                    config,
                    async |_| Ok(Some(local.clone() as Rc<dyn ExecutionRuntimeApi>)),
                    resources,
                    Rc::new(create_logger("server")),
                    bind_listener,
                )
                .await
                .unwrap();
                let (release, hold) = tokio::sync::oneshot::channel();
                let (entered, started) = tokio::sync::oneshot::channel();
                controller
                    .resources
                    .executor_changes
                    .as_ref()
                    .unwrap()
                    .tasks()
                    .spawn_local(async move {
                        entered.send(()).unwrap();
                        hold.await.unwrap();
                    });
                started.await.unwrap();

                let mut shutdown = Box::pin(controller.shutdown());
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut shutdown)
                        .await
                        .is_err()
                );
                assert_eq!(local.0.get(), 0);
                release.send(()).unwrap();
                shutdown.await.unwrap();

                let closed = closed.borrow();
                let at = |name| closed.iter().position(|stage| *stage == name).unwrap();
                assert!(at("executors") < at("executor_changes"));
                assert!(at("executor_changes") < at("chat settings"));
                assert!(at("executor_changes") < at("providers"));
                assert!(at("executor_changes") < at("chats"));
                assert_eq!(local.0.get(), 1);
            })
            .await;
    }

    #[tokio::test]
    async fn enqueues_executor_removal_cleanup_before_later_listeners_run() {
        use std::cell::Cell;

        use futures::FutureExt;

        LocalSet::new()
            .run_until(async {
                let (_root, _, _, controller) = start_with_chats(&[]).await;
                let surface = controller.chats();
                let manager = surface.execution.runtime.manager.clone();
                let ownership = surface.ownership.clone();
                let executor = manager
                    .create(
                        serde_json::json!({
                            "direction": "executor-connects", "label": "Fixture", "noTls": true
                        }),
                        None,
                        None,
                    )
                    .await
                    .unwrap();
                ownership.wait_for_provider_cleanup().await;

                let checked = Rc::new(Cell::new(false));
                let listener = manager.on_changed(Rc::new({
                    let checked = checked.clone();
                    let config = manager.config.clone();
                    let id = executor.id.clone();
                    let ownership = ownership.clone();
                    move || {
                        if config.list().iter().any(|entry| entry.id == id) || checked.replace(true)
                        {
                            return;
                        }
                        assert!(
                            ownership
                                .wait_for_provider_cleanup()
                                .now_or_never()
                                .is_none()
                        );
                    }
                }));
                manager.remove(executor.id, None).await.unwrap();
                assert!(checked.get());
                ownership.wait_for_provider_cleanup().await;
                drop(listener);
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_waits_for_tracked_startup_work_before_disposing_local() {
        use super::rollback_fixture::DisposeProbe;

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let local = Rc::new(DisposeProbe::default());
                let controller = Controller::start(config(root.path()), local.clone())
                    .await
                    .unwrap();
                let (release, held) = tokio::sync::oneshot::channel();
                let (entered, started) = tokio::sync::oneshot::channel();
                controller.chats().startup_tasks().spawn_local(async move {
                    entered.send(()).unwrap();
                    held.await.unwrap();
                });
                started.await.unwrap();
                let mut shutdown = Box::pin(controller.shutdown());
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut shutdown)
                        .await
                        .is_err()
                );
                assert_eq!(local.0.get(), 0);
                release.send(()).unwrap();
                shutdown.await.unwrap();
                assert_eq!(local.0.get(), 1);
            })
            .await;
    }

    fn add_chat(registry: &Rc<garcon_chats::store::ChatRegistry>, chat: &str) {
        use garcon_chats::store::NewChatRegistryEntry;
        use garcon_contract::{chat_id::parse_chat_id, preambles::ChatPreambleSelection};

        registry
            .add_chat(NewChatRegistryEntry::new(
                parse_chat_id(&serde_json::json!(chat)).unwrap(),
                "codex".into(),
                "fixture-model".into(),
                "/fixture".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            ))
            .unwrap();
    }

    fn add_controller_chat(controller: &Controller, chat: &str) {
        let chats = controller.chats();
        let store = &chats.execution.start_commands.transcript_store;
        store.register_chat_key(chat).unwrap();
        add_chat(&chats.registry(), chat);
    }

    async fn start_with_chats(
        chats: &[&str],
    ) -> (
        tempfile::TempDir,
        PathBuf,
        Rc<super::rollback_fixture::DisposeProbe>,
        Controller,
    ) {
        use super::rollback_fixture::DisposeProbe;

        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let workspace = PathBuf::from(&config.workspace_dir);
        let local = Rc::new(DisposeProbe::default());
        let controller = Controller::start(config, local.clone()).await.unwrap();
        for chat in chats {
            add_controller_chat(&controller, chat);
        }
        (root, workspace, local, controller)
    }

    /// Holds the chat lock, admits a write and drops its reply, and checks
    /// that shutdown waits for the write before Local is disposed.
    async fn assert_shutdown_drains_parked_write(
        controller: Controller,
        local: &super::rollback_fixture::DisposeProbe,
        chat: &str,
        reply: impl std::future::Future,
    ) {
        use tokio::{sync::oneshot, time::timeout};

        let lock = controller
            .chats()
            .execution
            .session_commands
            .support
            .chat_mutation_lock
            .clone();
        let key = format!("chat:{chat}");
        let (entered, held) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let holder = tokio::task::spawn_local(async move {
            lock.run_exclusive(
                &key,
                || async {
                    entered.send(()).unwrap();
                    released.await.unwrap();
                },
                None,
            )
            .await
            .unwrap();
        });
        held.await.unwrap();
        // Polls the reply once, which admits the write, then drops it as a disconnected requester does.
        tokio::select! {
            biased;
            _ = reply => unreachable!("the chat lock is held"),
            () = std::future::ready(()) => {}
        }
        let mut shutdown = Box::pin(controller.shutdown());
        assert!(
            timeout(Duration::from_millis(100), &mut shutdown)
                .await
                .is_err(),
            "{chat}: shutdown did not wait for the parked write"
        );
        assert_eq!(
            local.0.get(),
            0,
            "{chat}: Local was disposed under a parked write"
        );
        release.send(()).unwrap();
        holder.await.unwrap();
        shutdown.await.unwrap();
        assert_eq!(local.0.get(), 1);
    }

    #[tokio::test]
    async fn shutdown_drains_a_command_after_its_waiter_disconnects() {
        const CHAT: &str = "1787000000000001";

        LocalSet::new()
            .run_until(async {
                let (_root, _workspace, local, controller) = start_with_chats(&[CHAT]).await;
                let support = controller
                    .chats()
                    .execution
                    .session_commands
                    .support
                    .clone();
                let chat = garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap();
                let finished = Rc::new(Cell::new(false));
                let marked = finished.clone();
                let reply = support.with_chat_mutation_locks(
                    std::slice::from_ref(&chat),
                    move |_| async move {
                        marked.set(true);
                        Ok(())
                    },
                );
                assert_shutdown_drains_parked_write(controller, &local, CHAT, reply).await;
                assert!(finished.get());
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_drains_a_parked_tag_write_before_the_registry_is_flushed() {
        use garcon_chats::store::ChatRegistry;
        use garcon_contract::chat_tags_contracts::SetChatTagsRequest;

        const CHAT: &str = "1787000000000001";

        LocalSet::new()
            .run_until(async {
                let (_root, workspace, local, controller) = start_with_chats(&[CHAT]).await;
                let tags = controller.chats().execution.chat_tags.clone();
                let reply = tags.set(SetChatTagsRequest {
                    chat_id: CHAT.into(),
                    tags: vec!["review".into()],
                });
                assert_shutdown_drains_parked_write(controller, &local, CHAT, reply).await;
                let stored = ChatRegistry::open(&workspace).await.unwrap();
                assert_eq!(stored.get_chat(CHAT).unwrap().tags, ["review"]);
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_drains_a_parked_parent_write_before_the_registry_is_flushed() {
        use garcon_chats::store::ChatRegistry;
        use garcon_contract::{
            chat_id::parse_chat_id, chat_parent_contracts::SetChatParentRequest,
        };

        const CHAT: &str = "1787000000000001";
        const PARENT: &str = "1787000000000002";

        LocalSet::new()
            .run_until(async {
                let (_root, workspace, local, controller) = start_with_chats(&[CHAT, PARENT]).await;
                let parents = controller.chats().parents.clone();
                let reply = parents.set(SetChatParentRequest {
                    chat_id: parse_chat_id(&serde_json::json!(CHAT)).unwrap(),
                    parent_chat_id: Some(parse_chat_id(&serde_json::json!(PARENT)).unwrap()),
                });
                assert_shutdown_drains_parked_write(controller, &local, CHAT, reply).await;
                let stored = ChatRegistry::open(&workspace).await.unwrap();
                assert_eq!(
                    stored.get_chat(CHAT).unwrap().parent_chat_id,
                    Some(parse_chat_id(&serde_json::json!(PARENT)).unwrap())
                );
            })
            .await;
    }

    fn parked_schedule_work(
        scheduled: &crate::scheduled_prompts::ScheduledPrompts,
    ) -> (
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let (release, held) = tokio::sync::oneshot::channel();
        let (entered, started) = tokio::sync::oneshot::channel();
        scheduled.spawn_tracked(async move {
            entered.send(()).unwrap();
            held.await.unwrap();
        });
        (release, started)
    }

    #[tokio::test]
    async fn shutdown_drains_accepted_schedule_work_before_releasing_the_lease() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let workspace_lock = PathBuf::from(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let controller = Controller::start_without_local(config).await.unwrap();
                let (release, started) = parked_schedule_work(controller.scheduled());
                started.await.unwrap();

                let mut shutdown = Box::pin(controller.shutdown());
                tokio::time::pause();
                assert!(
                    tokio::time::timeout(SHUTDOWN_TIMEOUT * 2, &mut shutdown)
                        .await
                        .is_err()
                );
                tokio::time::resume();
                assert!(workspace_lock.exists());
                release.send(()).unwrap();
                shutdown.await.unwrap();
                assert!(!workspace_lock.exists());
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_bounds_a_schedule_write_that_never_settles() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let workspace_lock = PathBuf::from(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let controller = Controller::start_without_local(config)
                    .await
                    .unwrap()
                    .with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
                let (_release, started) = parked_schedule_work(controller.scheduled());
                started.await.unwrap();

                let shutdown = tokio::time::timeout(Duration::from_secs(30), controller.shutdown())
                    .await
                    .expect("the bounded drain ends the wait")
                    .unwrap_err();
                assert_eq!(
                    shutdown.to_string(),
                    "server: scheduled prompt drain timed out"
                );
                assert!(!workspace_lock.exists());
            })
            .await;
    }

    #[tokio::test]
    async fn broadcasts_chat_added_and_pinned_settings_changes() {
        LocalSet::new()
            .run_until(async {
                const CHAT: &str = "1787000000000001";
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                config.auth_disabled = true;
                let controller = Controller::start_without_local(config)
                    .await
                    .unwrap();
                let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
                tokio::time::timeout(Duration::from_secs(3), async {
                    let mut socket = TcpStream::connect(address).await.unwrap();
                    socket.write_all(b"GET /fixture/ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        head.push(socket.read_u8().await.unwrap());
                    }
                    assert!(head.starts_with(b"HTTP/1.1 101 "));
                    controller.chats().settings.ensure_in_normal(CHAT).await.unwrap();
                    controller.chats().settings.toggle_pin(CHAT).await.unwrap();
                    for reason in ["chat-added", "pinned-toggled"] {
                        assert_eq!(socket.read_u8().await.unwrap(), 0x81);
                        let size = socket.read_u8().await.unwrap();
                        assert!(size < 126);
                        let mut bytes = vec![0; usize::from(size)];
                        socket.read_exact(&mut bytes).await.unwrap();
                        let event: Value = garcon_js::json::from_slice(&bytes).unwrap();
                        assert_eq!(event, serde_json::json!({
                            "type": "chat-list-refresh-requested",
                            "reason": reason,
                            "chatId": CHAT,
                        }));
                    }
                })
                .await
                .unwrap();
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn shutdown_bounds_archive_toggles_waiting_for_a_chat_mutation() {
        use tokio::sync::oneshot;
        use tokio::time::{advance, pause, resume, timeout};

        LocalSet::new()
            .run_until(async {
                const CHAT: &str = "1787000000000001";
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                config.auth_disabled = true;
                let workspace_lock = PathBuf::from(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
                let controller = Controller::start_without_local(config)
                    .await
                    .unwrap()
                    .with_test_shutdown_timeout(SHUTDOWN_TIMEOUT);
                add_chat(&controller.chats().registry(), CHAT);
                let settings = controller.chats().settings.clone();
                let closed = controller.resources.test.closed.clone();
                let lock = controller
                    .chats()
                    .execution
                    .session_commands
                    .support
                    .chat_mutation_lock
                    .clone();
                let pending = controller.chats().order_tasks().clone();
                let (entered, held) = oneshot::channel();
                let (release, released) = oneshot::channel();
                let holder = tokio::task::spawn_local(async move {
                    lock.run_exclusive(
                        &format!("chat:{CHAT}"),
                        || async {
                            entered.send(()).unwrap();
                            released.await.unwrap();
                        },
                        None,
                    )
                    .await
                    .unwrap();
                });
                held.await.unwrap();

                let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
                let mut socket = TcpStream::connect(address).await.unwrap();
                let body = format!(r#"{{"chatId":"{CHAT}"}}"#);
                let request = format!(
                    "POST /fixture/api/v1/chats/archive HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len(),
                );
                socket.write_all(request.as_bytes()).await.unwrap();
                timeout(Duration::from_secs(2), async {
                    while pending.is_empty() {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();

                let mut shutdown = Box::pin(controller.shutdown());
                tokio::select! {
                    biased;
                    _ = &mut shutdown => panic!("shutdown skipped the queued archive toggle"),
                    () = async {
                        while !pending.is_closed() {
                            tokio::task::yield_now().await;
                        }
                    } => {}
                }
                pause();
                advance(SHUTDOWN_TIMEOUT).await;
                resume();
                let shutdown = tokio::select! {
                    biased;
                    result = &mut shutdown => result,
                    () = async {
                        while !closed.borrow().contains(&"chats") {
                            tokio::task::yield_now().await;
                        }
                        tokio::task::yield_now().await;
                    } => {
                        assert!(pending.is_empty(), "the archive request still waits for the chat lock");
                        shutdown.await
                    }
                };
                release.send(()).unwrap();
                holder.await.unwrap();
                let error = shutdown.unwrap_err();
                assert!(!workspace_lock.exists());
                assert!(pending.is_empty());
                assert!(!settings.is_archived(CHAT));
                assert_eq!(error.to_string(), "server: shutdown background phases timed out");
            })
            .await;
    }

    #[tokio::test]
    async fn serves_private_readiness_context_and_removes_the_endpoint_on_shutdown() {
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = config(root.path());
            let lock = PathBuf::from(&config.workspace_dir).join(WORKSPACE_LOCK_NAME);
            let config_dir = PathBuf::from(&config.config_dir);
            let controller = Controller::start_without_local(config).await.unwrap();
            let endpoint = cli_endpoint(&config_dir).await;
            assert!(!config_dir.join("runtime.json").exists());
            assert!(lock.is_dir());
            let addr = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let (status, body) = get_fixture_route(&controller, "/api/v1/auth/status").await;
            assert_eq!(status, "HTTP/1.1 200 OK");
            let auth: Value = garcon_js::json::from_str(&body).unwrap();
            assert!(auth["needsSetup"].is_boolean());
            let connection = endpoint.connect(None).await.unwrap();
            let mut stream = connection.stream;
            stream.write_all(b"GET /api/v1/cli/context HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response)).await.unwrap().unwrap();
            assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
            let (_, body) = response.split_once("\r\n\r\n").unwrap();
            let json: Value = garcon_js::json::from_str(body).unwrap();
            assert_eq!(json["serverInstanceId"], controller.instance_id);
            assert_eq!(json["endpointGeneration"], connection.generation.to_string());
            assert_eq!(json["role"], "controller");
            let snapshots = controller.chats().execution.runtime.manager.list();
            assert_eq!(snapshots.len(), 1);
            assert_eq!(snapshots[0].id, "local");
            assert_eq!(snapshots[0].last_error.as_ref().unwrap().message, "Local executor is unavailable");

            drop(stream);
            controller.shutdown().await.unwrap();
            assert!(!endpoint.is_present().await.unwrap());
            assert!(!config_dir.join("runtime.json").exists());
            assert!(!lock.exists());
            assert!(TcpStream::connect(addr).await.is_err());
        }).await;
    }

    #[tokio::test]
    async fn stopping_model_catalog_observation_releases_both_callbacks() {
        LocalSet::new()
            .run_until(async {
                let dir = tempfile::tempdir().unwrap();
                let controller = Controller::start_without_local(config(dir.path()))
                    .await
                    .unwrap();
                let manager = controller.chats().execution.runtime.manager.clone();
                let (cache, subscriptions) = provider_catalog_routes::create_model_catalog_cache(
                    &manager,
                    Rc::new(garcon_js::SystemClock),
                    Rc::new(create_logger("test")),
                );
                assert_eq!(Rc::weak_count(&cache), 2);
                drop(subscriptions);
                assert_eq!(Rc::weak_count(&cache), 0);
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn native_start_binds_the_live_coordinator_and_title_settings() {
        use garcon_execution::types::ChatExecutionCommands;

        LocalSet::new()
            .run_until(async {
                let dir = tempfile::tempdir().unwrap();
                let controller = Controller::start_without_local(config(dir.path()))
                    .await
                    .unwrap();
                let execution = &controller.chats().execution;
                assert!(Rc::ptr_eq(
                    &execution.session_commands.ledger,
                    &execution.runtime.command_ledger
                ));
                assert!(Rc::ptr_eq(
                    &execution.queue_commands.ledger,
                    &execution.runtime.command_ledger
                ));
                assert!(Rc::ptr_eq(
                    &execution.start_commands.ledger,
                    &execution.runtime.command_ledger
                ));
                assert!(Rc::ptr_eq(
                    &execution.start_commands.settings,
                    &controller.chats().settings
                ));
                assert!(Rc::ptr_eq(
                    &execution.start_commands.support.chat_mutation_lock,
                    &execution.session_commands.support.chat_mutation_lock,
                ));
                assert!(Rc::ptr_eq(
                    &execution.chat_tags,
                    &execution.session_commands.tags
                ));
                let chat_id = "1787000000000000";
                let reservation = execution
                    .runtime
                    .coordinator
                    .reserve_transcript_snapshot(chat_id)
                    .unwrap();
                assert!(execution.runtime.queries.owns_execution(chat_id));
                execution
                    .runtime
                    .coordinator
                    .release_transcript_snapshot(&reservation)
                    .await
                    .unwrap();
                assert!(!execution.runtime.queries.owns_execution(chat_id));
                controller
                    .chats()
                    .settings
                    .set_session_name(chat_id, "1\u{fe0f}\u{20e3} Synthetic title")
                    .await
                    .unwrap();
                assert_eq!(
                    execution
                        .runtime
                        .title_generator
                        .recent_icons
                        .recent_icons(),
                    ["1\u{fe0f}\u{20e3}"],
                );
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn title_route_generates_through_the_start_paths_title_generator() {
        use std::cell::RefCell;

        use async_trait::async_trait;
        use garcon_chats::{
            registry_entry_codec::normalize_chat_registry_entry, store::NewChatRegistryEntry,
        };
        use garcon_execution::{
            generation_services::GenerationQuery, runtime_router::SingleQueryOptions,
            title_generator::TitleGenerator, types::ExecutionOperationResult,
        };
        use garcon_http::http_route_types::{
            AuthenticateHttpRequest, RouteFuture, RouteResponse, ServerPrincipal,
        };
        use garcon_http::listener::HttpRequest;

        const CHAT: &str = "1787000000000001";
        const EXISTING: &str = "\u{1f3af} Existing title";
        const ROUTED: &str = "\u{1f9ea} Routed title";

        struct Probe(RefCell<Vec<String>>);

        #[async_trait(?Send)]
        impl GenerationQuery for Probe {
            async fn run(
                &self,
                prompt: &str,
                _: &SingleQueryOptions<'_>,
            ) -> ExecutionOperationResult<String> {
                self.0.borrow_mut().push(prompt.to_owned());
                Ok(ROUTED.into())
            }

            fn runs_tools_without_permission(&self, _: &str, _: &str) -> bool {
                false
            }
        }

        struct LocalPrincipal;

        impl AuthenticateHttpRequest for LocalPrincipal {
            fn authenticate<'a>(
                &'a self,
                _: &'a HttpRequest,
            ) -> RouteFuture<'a, Result<ServerPrincipal, Box<RouteResponse>>> {
                Box::pin(async { Ok(ServerPrincipal::Local) })
            }
        }

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let controller =
                    Controller::start_without_local(config(root.path()))
                        .await
                        .unwrap();
                let start = controller.chats().execution.runtime.title_generator.clone();
                let raw = serde_json::json!({
                    "agentId": "codex", "agentOwnershipEpoch": "fixture-epoch",
                    "projectPath": "/fixture", "model": "fixture-model",
                    "agentSettingsById": {}, "parentChatId": null, "lineage": null,
                    "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
                    "preambleSelection": {"revision": 0, "orderedPreambleIds": []},
                    "carryOverSegments": [],
                });
                controller
                    .chats()
                    .registry()
                    .add_chat(NewChatRegistryEntry {
                        id: garcon_contract::chat_id::parse_chat_id(&Value::String(CHAT.into()))
                            .unwrap(),
                        entry: normalize_chat_registry_entry(raw.as_object().unwrap(), CHAT)
                            .unwrap(),
                    })
                    .unwrap();
                let settings = controller.chats().settings.clone();
                settings.set_session_name(CHAT, EXISTING).await.unwrap();
                let mut patch = serde_json::Map::new();
                patch.insert(
                    "chatTitle".into(),
                    serde_json::json!({"enabled": true, "agentId": "synthetic", "model": "m"}),
                );
                settings.set_ui_settings(&patch).await.unwrap();
                // Only the query is replaced; the store and settings stay the start path's.
                let probe = Rc::new(Probe(RefCell::default()));
                let routes = generation_routes::create_generation_routes(
                    settings,
                    controller.chats().registry().clone(),
                    Rc::new(TitleGenerator {
                        discovery: start.discovery.clone(),
                        query: probe.clone(),
                        settings: start.settings.clone(),
                        recent_icons: start.recent_icons.clone(),
                    }),
                    false,
                )
                .unwrap();
                let listener = Listener::bind("127.0.0.1", 0, 1024, 0).await.unwrap();
                let address = SocketAddr::from((
                    [127, 0, 0, 1],
                    listener.local_addr().unwrap().port(),
                ));
                let router = Rc::new(
                    HttpRouter::new(
                        routes,
                        HttpRouteOptions {
                            base_path: "/fixture".into(),
                            auth_disabled: true,
                            compression_enabled: false,
                            server_instance_id: None,
                            shutting_down: Rc::new(Cell::new(false)),
                        },
                        Rc::new(LocalPrincipal),
                    ),
                );
                let stop = CancellationToken::new();
                tokio::task::spawn_local(listener.serve(
                    move |request, peer| {
                        let router = Rc::clone(&router);
                        async move { router.handle(request, peer).await }
                    },
                    stop.clone(),
                ));
                let body = format!(r#"{{"chatId":"{CHAT}","message":"Synthetic message"}}"#);
                let mut socket = TcpStream::connect(address).await.unwrap();
                socket.write_all(format!("POST /fixture/api/v1/chats/title/generate HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                let mut reply = String::new();
                tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut reply))
                    .await
                    .unwrap()
                    .unwrap();
                stop.cancel();
                let (head, payload) = reply.split_once("\r\n\r\n").unwrap();
                assert!(head.starts_with("HTTP/1.1 200 "), "{reply}");
                assert_eq!(garcon_js::json::parse(payload).unwrap()["title"], ROUTED);
                let prompts = probe.0.borrow().clone();
                assert_eq!(prompts.len(), 1, "the route must run the supplied generator");
                assert!(
                    prompts[0].contains("Available:\n\u{1f3af}\n"),
                    "{}",
                    prompts[0]
                );
                assert_eq!(
                    start.recent_icons.recent_icons(),
                    ["\u{1f9ea}", "\u{1f3af}"],
                    "a routed title must reach the start path's recent icons"
                );
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn start_sweeps_unreferenced_carryover_but_preserves_registry_roots() {
        use garcon_chats::{
            carryover::{
                segment_types::SeedSanitationOutcome,
                transcript_store::{CarryOverTranscriptStore, PrepareCarryOverSegmentRequest},
            },
            registry_entry_codec::normalize_chat_registry_entry,
            store::{ChatRegistry, NewChatRegistryEntry},
        };
        use garcon_contract::chat_types::{AssistantMessage, ChatMessage};

        LocalSet::new()
            .run_until(async {
                const CHAT: &str = "1787000000000000";
                const ROOT: &str = "11111111-1111-4111-8111-111111111111";
                const ORPHAN: &str = "22222222-2222-4222-8222-222222222222";
                const AT: &str = "2026-01-01T00:00:00.000Z";
                let dir = tempfile::tempdir().unwrap();
                let config = config(dir.path());
                let workspace = Path::new(&config.workspace_dir);
                fs::create_dir_all(workspace).await.unwrap();
                open_workspace(workspace).await.unwrap();
                let archive = CarryOverTranscriptStore::new(workspace, Default::default());
                archive.initialize().await.unwrap();
                for id in [ROOT, ORPHAN] {
                    let prepared = archive
                        .prepare_segment(PrepareCarryOverSegmentRequest {
                            operation_id: "fixture",
                            id,
                            seed_sanitation: SeedSanitationOutcome::NotApplicable,
                            messages: vec![ChatMessage::Assistant(AssistantMessage {
                                timestamp: AT.into(),
                                content: "Synthetic archive".into(),
                                questions: None,
                            })],
                            signal: None,
                        })
                        .await
                        .unwrap();
                    prepared.commit().await.unwrap();
                    prepared.release_root();
                }
                let abandoned = workspace.join("carryover-transcripts/tmp/abandoned");
                fs::create_dir(&abandoned).await.unwrap();
                let registry = ChatRegistry::open(workspace).await.unwrap();
                let raw = serde_json::json!({
                    "agentId": "codex", "agentOwnershipEpoch": "fixture-epoch",
                    "projectPath": "/fixture", "model": "fixture-model",
                    "agentSettingsById": {}, "parentChatId": null, "lineage": null,
                    "nativeSeedReceipt": null, "carryOverMigrationQuarantine": null,
                    "preambleSelection": {"revision": 0, "orderedPreambleIds": []},
                    "carryOverSegments": [{"id": ROOT, "agentId": "codex", "model": "fixture-model",
                        "capturedAt": AT, "storedMessageCount": 1, "visibleMessageCount": 1, "trailingHandoff": null}],
                });
                registry
                    .add_chat(NewChatRegistryEntry {
                        id: garcon_contract::chat_id::parse_chat_id(&Value::String(CHAT.into())).unwrap(),
                        entry: normalize_chat_registry_entry(raw.as_object().unwrap(), CHAT).unwrap(),
                    })
                    .unwrap();
                registry.flush().await.unwrap();
                drop(registry);

                let segments = workspace.join("carryover-transcripts/segments");
                let controller = Controller::start_without_local(config)
                    .await
                    .unwrap();
                assert!(segments.join(ROOT).is_dir());
                assert!(!segments.join(ORPHAN).exists());
                assert!(!abandoned.exists());
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn initializes_telegram_secrets_before_publishing_readiness() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let initial = config(root.path());
                let notifications = Path::new(&initial.config_dir).join("notifications.json");
                let controller = Controller::start_without_local(initial).await.unwrap();
                let bytes = fs::read(&notifications).await.unwrap();
                let value: Value = garcon_js::json::from_slice(&bytes).unwrap();
                assert_eq!(value["version"], 1);
                assert_eq!(value["telegram"]["botToken"], "");
                controller.shutdown().await.unwrap();

                fs::write(&notifications, br#"{"version":2}"#)
                    .await
                    .unwrap();
                let error = Controller::start_without_local(config(root.path()))
                    .await
                    .err()
                    .unwrap();
                assert!(
                    error
                        .to_string()
                        .starts_with("State file notifications.json is corrupt.")
                );
                assert!(!notifications.exists());
                assert!(!notifications.with_file_name("runtime.json").exists());
            })
            .await;
    }

    #[tokio::test]
    async fn serves_the_persisted_app_title_in_the_public_shell_and_manifest() {
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            let build = root.path().join("web-build");
            fs::create_dir(&build).await.unwrap();
            fs::write(build.join("index.html"), r#"<html><head><title>Default</title><link href="__GARCON_RUNTIME_BASE_PATH__/site.webmanifest"></head><body></body></html>"#).await.unwrap();
            fs::write(build.join("site.webmanifest"), r#"{"name":"Default","short_name":"Default"}"#).await.unwrap();
            config.web_build_dir = build.to_string_lossy().into_owned();

            fs::create_dir_all(&config.workspace_dir).await.unwrap();
            open_workspace(Path::new(&config.workspace_dir)).await.unwrap();
            let settings = SettingsStore::open(&config.workspace_dir, SettingsStoreOptions::default()).await.unwrap();
            settings.save_settings(&serde_json::json!({
                "ui":{"appIdentity":{"title":"  Tool & <Team>  "}},
                "remoteSettingsVersion": 19,
            })).await.unwrap();
            drop(settings);

            let controller = Controller::start_without_local(config).await.unwrap();
            let addr = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            for path in ["/fixture/", "/fixture/chat/parity", "/fixture/site.webmanifest"] {
                let mut stream = TcpStream::connect(addr).await.unwrap();
                stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                let mut response = String::new();
                tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response)).await.unwrap().unwrap();
                assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
                if path.ends_with("webmanifest") {
                    let (_, body) = response.split_once("\r\n\r\n").unwrap();
                    let manifest: Value = garcon_js::json::from_str(body).unwrap();
                    assert_eq!(manifest["name"], "Tool & <Team>");
                    assert_eq!(manifest["short_name"], "Tool & <Team>");
                } else {
                    assert!(response.contains("<title>Tool &amp; &lt;Team&gt;</title>"), "{response}");
                    assert!(response.contains(r#"__GARCON_APP_TITLE__={"title":"Tool & \u003cTeam>","version":19}"#), "{response}");
                }
            }
            controller.shutdown().await.unwrap();
        }).await;
    }

    #[tokio::test]
    async fn exports_the_stored_executor_connection_for_an_unavailable_local() {
        async fn read(address: SocketAddr, path: &str) -> String {
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream.write_all(format!("GET /fixture/api/v1/executors{path} HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response))
                .await
                .unwrap()
                .unwrap();
            response
        }

        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                config.auth_disabled = true;
                config.public_url = Some("https://public.test/fixture/".into());
                let workspace = PathBuf::from(&config.workspace_dir);
                fs::create_dir_all(&workspace).await.unwrap();
                open_workspace(&workspace).await.unwrap();
                let store = ExecutorConfigStore::open(&config.workspace_dir)
                    .await
                    .unwrap();
                let stored = store
                    .create(
                        serde_json::json!({"direction":"executor-connects","label":"Fixture"}),
                        None,
                    )
                    .await
                    .unwrap();
                let path = workspace.join("executors.json");
                let before = fs::read(&path).await.unwrap();
                let controller = Controller::start_without_local(config).await.unwrap();
                let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
                let connection_path = format!("/{}/connection", stored.id);
                let response = read(address, &connection_path).await;
                let (head, body) = response.split_once("\r\n\r\n").unwrap();
                assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
                assert!(head.contains("\r\ncache-control: no-store"), "{head}");
                let payload = garcon_js::json::parse(body).unwrap();
                assert_eq!(
                    payload["connectionUrl"],
                    format!(
                        "wss://public.test/fixture/executor/{}#secret={}",
                        stored.id, stored.secret
                    )
                );
                let list = read(address, "").await;
                assert!(list.starts_with("HTTP/1.1 200 "), "{list}");
                assert!(list.contains("\r\ncache-control: no-store\r\n"), "{list}");
                assert!(
                    !list.contains(&stored.secret),
                    "list exposed the connection secret"
                );
                assert_eq!(fs::read(path).await.unwrap(), before);
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    async fn seed_ticket_chat(workspace: &Path) {
        fs::create_dir(workspace).await.unwrap();
        let scenario = garcon_js::json::parse(include_str!(
            "../tests/fixtures/scenarios/ticket-source.json"
        ))
        .unwrap();
        for name in [
            "workspace-version.json",
            "chats.json",
            "api-provider-assignments.json",
        ] {
            let contents = scenario["server"]["files"][format!("workspace/{name}")]
                .as_str()
                .unwrap();
            fs::write(workspace.join(name), contents).await.unwrap();
        }
    }

    async fn ticket_exchange(address: SocketAddr, method: &str, path: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let wire = format!(
            "{method} /fixture/api/v1{path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(wire.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    }

    #[tokio::test]
    async fn publishes_ticket_invalidation_after_committing_a_valid_chat_assignment() {
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let workspace = PathBuf::from(&config.workspace_dir);
            seed_ticket_chat(&workspace).await;
            let controller = Controller::start_without_local(config).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut ws = TcpStream::connect(address).await.unwrap();
                ws.write_all(b"GET /fixture/ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") { head.push(ws.read_u8().await.unwrap()); }
                assert!(head.starts_with(b"HTTP/1.1 101 "));

                let boot = ticket_exchange(address, "GET", "/tickets/bootstrap", "").await;
                assert!(boot.starts_with("HTTP/1.1 200 "), "{boot}");
                let boot = garcon_js::json::parse(boot.split_once("\r\n\r\n").unwrap().1).unwrap();
                let path = workspace.join("tickets.sqlite");
                let wal = workspace.join("tickets.sqlite-wal");
                let before = (fs::read(&path).await.unwrap(), fs::read(&wal).await.unwrap());
                let mut value = serde_json::json!({"requestId":"00000000-0000-4000-8000-000000000001",
                    "expectedStoreId":boot["storeId"],"payload":{"action":"create","input":{"title":"Fixture","project":"sample",
                    "assignee":{"kind":"chat","chatId":"1999999999999999"}}}});
                let missing = ticket_exchange(address, "POST", "/tickets/mutate", &value.to_string()).await;
                assert!(missing.starts_with("HTTP/1.1 404 "), "{missing}");
                let missing = garcon_js::json::parse(missing.split_once("\r\n\r\n").unwrap().1).unwrap();
                assert_eq!(missing["errorCode"], "TICKET_CHAT_NOT_FOUND");
                assert_eq!((fs::read(path).await.unwrap(), fs::read(wal).await.unwrap()), before);
                value["payload"]["input"]["assignee"]["chatId"] = "1000000000000001".into();
                let created = ticket_exchange(address, "POST", "/tickets/mutate", &value.to_string()).await;
                assert!(created.starts_with("HTTP/1.1 201 "), "{created}");
                let created = garcon_js::json::parse(created.split_once("\r\n\r\n").unwrap().1).unwrap();
                assert_eq!(created["ticket"]["id"], "G-1");
                assert_eq!(created["ticket"]["assignee"]["chatId"], "1000000000000001");
                let event = loop {
                    assert_eq!(ws.read_u8().await.unwrap(), 0x81);
                    let size = match ws.read_u8().await.unwrap() {
                        126 => usize::from(ws.read_u16().await.unwrap()),
                        size => usize::from(size),
                    };
                    let mut bytes = vec![0; size];
                    ws.read_exact(&mut bytes).await.unwrap();
                    let event: Value = garcon_js::json::from_slice(&bytes).unwrap();
                    if event["type"] == "tickets-invalidated" {
                        break event;
                    }
                };
                assert_eq!(event["revision"].as_u64(), Some(1));
                let detail = ticket_exchange(address, "GET", "/tickets/detail?ticketId=G-1", "").await;
                assert!(detail.starts_with("HTTP/1.1 200 "), "{detail}");
                let detail = garcon_js::json::parse(detail.split_once("\r\n\r\n").unwrap().1).unwrap();
                assert_eq!(detail["ticket"]["assignee"], created["ticket"]["assignee"]);
            }).await.unwrap();
            controller.shutdown().await.unwrap();
        }).await;
    }

    #[tokio::test]
    async fn finds_the_correlated_ticket_outcome_through_the_mounted_reader() {
        use garcon_ledger::{
            contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
            store::{InitializeViewInput, TranscriptLedgerStore},
        };

        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let workspace = Path::new(&config.workspace_dir);
            seed_ticket_chat(workspace).await;
            let chat = "1000000000000001";
            let view = "11111111-1111-4111-8111-111111111111";
            let notice = |message: &str, detail| LedgerRowDraft {
                at: "2026-01-01T00:00:00.000Z".into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: message.into(),
                    detail: LedgerNoticeDetail::Other(detail),
                },
            };
            TranscriptLedgerStore::seed_on_disk_for_test(
                &workspace.join("transcript-ledgers").to_string_lossy(),
                Default::default(),
                chat,
                InitializeViewInput {
                    view_id: Some(transcript_view_id(view).unwrap()),
                    content_start_ordinal: 1,
                    rows: &[
                        notice("Synthetic request", garcon_js::json::Opaque::parse(r#"{"type":"other"}"#).unwrap()),
                        notice("Synthetic outcome", garcon_js::json::Opaque::from_value(serde_json::json!({
                            "type":"ticket-command-outcome", "command":"create", "ticketId":"G-1",
                            "requestViewId":view, "requestOrdinal":1, "status":"ok", "revision":1,
                        }))),
                    ],
                },
            ).await.unwrap();

            let controller = Controller::start_without_local(config).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let reply = tokio::time::timeout(Duration::from_secs(3), ticket_exchange(address, "GET", &format!(
                "/chats/ticket-source?chatId={chat}&transcriptViewId={view}&ordinal=1"
            ), "")).await.unwrap();
            assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");
            assert!(reply.contains("\r\ncache-control: no-store\r\n"), "{reply}");
            let (_, body) = reply.split_once("\r\n\r\n").unwrap();
            assert_eq!(garcon_js::json::parse(body).unwrap(), serde_json::json!({
                "kind":"found", "target":{"chatId":chat, "transcriptViewId":view, "ordinal":2.0},
            }));
            controller.shutdown().await.unwrap();
        }).await;
    }

    #[tokio::test]
    async fn mounts_browser_sessions_with_the_controller_instance_identity() {
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let controller = Controller::start_without_local(config).await.unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let mut socket = TcpStream::connect(address).await.unwrap();
            socket.write_all(b"GET /fixture/ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
            let payload = br#"{"type":"ws-ping","clientRequestId":"fixture"}"#;
            let mask = [1, 2, 3, 4];
            let mut request = vec![0x81, 0x80 | u8::try_from(payload.len()).unwrap()];
            request.extend(mask);
            request.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ mask[index % 4]));
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(socket.read_u8().await.unwrap());
                }
                assert!(head.starts_with(b"HTTP/1.1 101 "), "{}", String::from_utf8_lossy(&head));
                socket.write_all(&request).await.unwrap();
                assert_eq!(socket.read_u8().await.unwrap(), 0x81);
                let size = match socket.read_u8().await.unwrap() {
                    126 => usize::from(socket.read_u16().await.unwrap()),
                    size => usize::from(size),
                };
                let mut response = vec![0; size];
                socket.read_exact(&mut response).await.unwrap();
                let response: Value = garcon_js::json::from_slice(&response).unwrap();
                assert_eq!(response["type"], "ws-pong");
                assert_eq!(response["clientRequestId"], "fixture");
                assert_eq!(response["serverInstanceId"], controller.instance_id);
            }).await.unwrap();
            controller.shutdown().await.unwrap();
        }).await;
    }

    #[tokio::test]
    async fn edge_review_validates_the_http_idle_limit_before_websocket_options() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                config.http_idle_timeout_seconds = garcon_js::Number(256.0);
                config.ws_idle_timeout_seconds = garcon_js::Number(961.0);
                let error = Controller::start_without_local(config).await.err().unwrap();
                assert_eq!(
                    error.to_string(),
                    "HTTP idle timeout must be at most 255 seconds"
                );
            })
            .await;
    }

    #[tokio::test]
    async fn refuses_a_legacy_workspace_and_releases_the_leases() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let config = config(root.path());
                let workspace = PathBuf::from(&config.workspace_dir);
                let config_dir = PathBuf::from(&config.config_dir);
                fs::create_dir(&workspace).await.unwrap();
                fs::write(
                    workspace.join("workspace-version.json"),
                    br#"{"version":9}"#,
                )
                .await
                .unwrap();
                let error = Controller::start_without_local(config).await.err().unwrap();
                assert!(error.to_string().contains("open it with Garcon 0.4.2"));
                assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
                assert!(!config_dir.join(WORKSPACE_LOCK_NAME).exists());
                assert!(!config_dir.join("runtime.json").exists());
            })
            .await;
    }

    #[tokio::test]
    async fn serves_invalid_login_and_rate_limit_errors_with_auth_response_headers() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let controller = Controller::start_without_local(config(root.path())).await.unwrap();
                let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
                let body = r#"{"username":"fixture","password":"password"}"#;
                for attempt in 0..=10 {
                    let mut socket = TcpStream::connect(address).await.unwrap();
                    let request = format!(
                        "POST /fixture/api/v1/auth/login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len(),
                    );
                    socket.write_all(request.as_bytes()).await.unwrap();
                    let mut response = String::new();
                    tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut response)).await.unwrap().unwrap();
                    let (head, body) = response.split_once("\r\n\r\n").unwrap();
                    assert!(head.contains("\r\ncache-control: no-store"), "{head}");
                    let payload = garcon_js::json::parse(body).unwrap();
                    if attempt == 10 {
                        assert!(head.starts_with("HTTP/1.1 429 "), "{response}");
                        assert!(head.contains("\r\nretry-after: 5"), "{head}");
                        assert_eq!(payload["errorCode"], "RATE_LIMITED");
                        assert_eq!(payload["retryable"], true);
                    } else {
                        assert!(head.starts_with("HTTP/1.1 401 "), "{response}");
                        assert!(!head.contains("\r\nretry-after:"), "{head}");
                        assert_eq!(payload["errorCode"], "AUTH_CREDENTIALS_INVALID");
                    }
                }
                controller.shutdown().await.unwrap();
            })
            .await;
    }

    async fn get_fixture_route(controller: &Controller, path: &str) -> (String, String) {
        let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(
                format!(
                    "GET /fixture{path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response))
            .await
            .unwrap()
            .unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        (head.lines().next().unwrap().to_owned(), body.to_owned())
    }

    #[tokio::test]
    async fn settings_snapshot_uses_local_project_base_path_with_an_offline_fallback() {
        use super::rollback_fixture::DisposeProbe;

        LocalSet::new()
            .run_until(async {
                let configured_path = r"C:\configured\projects";
                let local_path = "C:/from-local/projects";
                let fallback = if cfg!(windows) {
                    "C:/configured/projects"
                } else {
                    configured_path
                };
                for (reported, expected) in [(Some(local_path), local_path), (None, fallback)] {
                    let root = tempfile::tempdir().unwrap();
                    let mut config = config(root.path());
                    config.auth_disabled = true;
                    config.project_base_path = configured_path.into();
                    let local =
                        Rc::new(reported.map_or_else(
                            DisposeProbe::default,
                            DisposeProbe::with_project_base_path,
                        ));
                    let controller = Controller::start(config, local).await.unwrap();
                    let (status, body) =
                        get_fixture_route(&controller, "/api/v1/app/settings").await;
                    controller.shutdown().await.unwrap();
                    assert!(status.starts_with("HTTP/1.1 200 "), "{status}: {body}");
                    let settings = garcon_js::json::parse(&body).unwrap();
                    assert_eq!(settings["projectBasePath"], expected);
                }
            })
            .await;
    }

    #[tokio::test]
    async fn serves_the_review_routes_from_the_features_composed_after_the_chat_surface() {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let mut config = config(root.path());
                config.auth_disabled = true;
                let controller = Controller::start_without_local(config).await.unwrap();
                let (status, body) =
                    get_fixture_route(&controller, "/api/v1/pull-request-reviews").await;
                assert!(status.starts_with("HTTP/1.1 200 "), "{status}: {body}");
                let snapshot = garcon_js::json::parse(&body).unwrap();
                assert_eq!(
                    garcon_js::json::stringify(&snapshot),
                    r#"{"revision":0,"repositories":[],"inbox":[],"recentRuns":[]}"#
                );
                let (status, _) =
                    get_fixture_route(&controller, "/api/v1/pull-request-reviews/runs/recovery")
                        .await;
                assert!(status.starts_with("HTTP/1.1 200 "), "{status}");
                let reviews = controller.reviews();
                assert!(!reviews.references_api_provider("unused"));
                controller.shutdown().await.unwrap();
                assert!(reviews.references_api_provider("unused"));
            })
            .await;
    }
}
