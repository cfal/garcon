use garcon_http::compose_routes::RouteMap;
use garcon_http::http_route_types::Route;
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_ledger::migration::{LedgerMigration, LedgerMigrationOptions, LedgerMigrationPorts};
use garcon_pull_request_reviews::setup_worker::PreparedPullRequestReviews;
use garcon_stores::tickets::setup::{PreparedTickets, TicketRuntime, TicketRuntimeOwner};
use tokio::sync::oneshot;

use super::*;
use crate::chat_surface::StartedChatSurface;
use crate::pull_request_triggers::PullRequestTriggers;
use crate::workflows::{OpenedWorkflowJournal, WorkflowDeps, WorkflowFeatures};
use crate::workspace_features::WorkspaceFeatures;
use garcon_contract::error_codes::ErrorCode;
use garcon_execution::executor_config_guards::executor_config_guards;
use garcon_execution::session_commands::ChatDeletionGuard;
use garcon_interface::domain_error::DomainError;
use garcon_remote_client::executor_manager::ExecutorConfigGuards;

pub(super) struct StartupContext<'a> {
    pub web_build: garcon_http::WebBuild,
    pub config: &'a ServerConfig,
    pub lease: &'a Rc<ControllerLease>,
    pub clock: &'a Rc<dyn Clock>,
    pub logger: &'a Rc<dyn Logger>,
    pub activities: &'a Rc<ActivityTracker>,
    pub shutting_down: &'a Rc<Cell<bool>>,
    pub instance_id: &'a str,
}

pub(super) struct StoreSlots<'r> {
    pub auth_routes: &'r mut Option<Rc<AuthRoutes>>,
    pub executors: &'r mut Option<Rc<ExecutorConfigStore>>,
    pub providers: &'r mut Option<ProviderConfiguration>,
}

pub(super) struct OpenedStores<'r> {
    pub auth: Rc<AuthService>,
    pub auth_routes: &'r Rc<AuthRoutes>,
    pub executors: &'r Rc<ExecutorConfigStore>,
    pub providers: &'r ProviderConfiguration,
}

pub(super) async fn open_stores<'r>(
    startup: &StartupContext<'_>,
    slots: StoreSlots<'r>,
) -> Result<OpenedStores<'r>, Box<dyn Error>> {
    let StartupContext {
        config,
        lease,
        clock,
        ..
    } = *startup;
    open_workspace(lease.workspace_dir()).await?;
    let config_dir = &config.config_dir;
    let store = AuthAccountStore::open(config_dir, clock.clone()).await?;
    let auth = Rc::new(AuthService::new(
        store,
        AuthTokens::new(config.jwt_token_expiry.clone(), clock.clone()),
        Rc::new(DefaultPasswords),
        clock.clone(),
    ));
    let auth_routes = slots.auth_routes.insert(AuthRoutes::new(
        auth.clone(),
        config.auth_disabled,
        config.trust_proxy_enabled,
    )?);
    let profiles = ProviderProfiles::open(config_dir, clock.clone()).await?;
    let executors = slots
        .executors
        .insert(ExecutorConfigStore::open(lease.workspace_dir()).await?);
    let providers = slots
        .providers
        .insert(ProviderConfiguration::open(profiles, lease.workspace_dir(), executors).await?);
    Ok(OpenedStores {
        auth,
        auth_routes,
        executors,
        providers,
    })
}

pub(super) struct CatalogSlots<'r> {
    pub canvases: &'r mut Option<Rc<CanvasStore>>,
    pub browser_policy: &'r mut Option<Rc<BrowserPolicyStore>>,
    pub catalogs: &'r mut Option<CatalogConfiguration>,
}

pub(super) struct OpenedCatalogs<'r> {
    pub canvases: &'r Rc<CanvasStore>,
    pub browser_policy: &'r Rc<BrowserPolicyStore>,
    pub catalogs: &'r CatalogConfiguration,
}

pub(super) async fn open_catalogs<'r>(
    startup: &StartupContext<'_>,
    slots: CatalogSlots<'r>,
) -> Result<OpenedCatalogs<'r>, Box<dyn Error>> {
    let workspace = startup.lease.workspace_dir();
    let config_dir = &startup.config.config_dir;
    let browser_policy = slots
        .browser_policy
        .insert(Rc::new(BrowserPolicyStore::open(config_dir).await?));
    let canvases = slots
        .canvases
        .insert(CanvasStore::new(workspace, startup.clock.clone()));
    let catalogs = slots
        .catalogs
        .insert(CatalogConfiguration::open(workspace, startup.clock.as_ref()).await?);
    Ok(OpenedCatalogs {
        canvases,
        browser_policy,
        catalogs,
    })
}

pub(super) async fn start_local_executor(
    startup: &StartupContext<'_>,
    start_local: impl AsyncFnOnce(&Path) -> ExecutorResult<LocalExecutorStart>,
    supervisor: &mut Option<LocalExecutorSupervisor>,
) -> Result<Option<LocalExecutor>, Box<dyn Error>> {
    Ok(match start_local(startup.lease.workspace_dir()).await? {
        LocalExecutorStart::Disabled => None,
        LocalExecutorStart::Managed(local) => Some(LocalExecutor::Managed(
            supervisor
                .insert(LocalExecutorSupervisor::bind(startup.config, local).await?)
                .link(),
        )),
        #[cfg(any(test, feature = "test-support"))]
        LocalExecutorStart::Runtime(local) => Some(LocalExecutor::TestDouble(local)),
    })
}

pub(super) struct ChatStageInput<'a> {
    pub deletion_guard: Rc<ChatDeletionGuard>,
    pub local: Option<LocalExecutor>,
    pub stores: &'a OpenedStores<'a>,
    pub catalogs: &'a OpenedCatalogs<'a>,
    pub ledger_store: TranscriptLedgerStoreOptions,
}

pub(super) struct ChatSlots<'r> {
    pub chats: &'r mut Option<StartedChatSurface>,
    pub ledger_retirement: &'r mut Option<LedgerRetirement>,
    pub search_retirement: &'r mut Option<SearchRetirement>,
    pub local_executor: &'r mut Option<LocalExecutorSupervisor>,
    pub timer_resolution: Option<Rc<HighResolutionTimerGuard>>,
}

pub(super) async fn start_chats<'r>(
    startup: &StartupContext<'_>,
    input: ChatStageInput<'_>,
    slots: ChatSlots<'r>,
) -> Result<&'r mut StartedChatSurface, Box<dyn Error>> {
    let StartupContext {
        config,
        lease,
        clock,
        logger,
        activities,
        shutting_down,
        instance_id,
        ..
    } = *startup;
    let ChatSlots {
        chats,
        ledger_retirement,
        search_retirement,
        local_executor,
        timer_resolution,
    } = slots;
    let socket_options = BrowserSocketOptions {
        max_clients: config.max_ws_clients,
        limits: BrowserSocketLimits::new(
            config.ws_max_payload_length,
            config.ws_idle_timeout,
            config.ws_backpressure_limit,
        ),
        auth_disabled: config.auth_disabled,
        shutting_down: Rc::clone(shutting_down),
    };
    let (ledger_retired, after_ledger_retired) = oneshot::channel();
    let chats = chats.insert(
        start_chat_surface(ChatSurfaceOptions {
            workspace: lease.workspace_dir(),
            base_path: config.base_path.clone(),
            trust_proxy: config.trust_proxy_enabled,
            shared_page: garcon_http::routes::shares::SharedPageOptions {
                web_build: startup.web_build.clone(),
                public_url: config.public_url.clone(),
            },
            instance_id: instance_id.to_owned(),
            local: input.local,
            config: input.stores.executors.clone(),
            preambles: input.catalogs.catalogs.stores.preambles.clone(),
            max_sessions: config.max_sessions,
            providers: input.stores.providers,
            logger: logger.clone(),
            activities: activities.clone(),
            clock: clock.clone(),
            ledger_opened: Box::new({
                let ledger_retirement = &mut *ledger_retirement;
                move |ledger| {
                    *ledger_retirement = Some(LedgerRetirement::new(
                        ledger,
                        lease.clone(),
                        timer_resolution,
                        ledger_retired,
                    ));
                }
            }),
            search_opened: Box::new(move |index| {
                *search_retirement = Some(SearchRetirement::new(
                    index,
                    lease.clone(),
                    after_ledger_retired,
                ));
            }),
            ledger_store: input.ledger_store,
            deletion_guard: input.deletion_guard,
            bind_browser: Box::new({
                let instance_id = instance_id.to_owned();
                let activities = activities.clone();
                let (auth, clock) = (input.stores.auth.clone(), clock.clone());
                move |chat, terminals, browser| {
                    BrowserSockets::new_with_chat_services(
                        socket_options,
                        auth,
                        instance_id,
                        clock,
                        chat,
                        ExecutorStreamServices { terminals, browser },
                        activities,
                    )
                }
            }),
        })
        .await?,
    );
    if let Some(retirement) = ledger_retirement.as_ref() {
        retirement.attach_migration(start_ledger_migration(chats, config));
    }
    if let Some(local) = local_executor {
        local.launch(chats.executors(), lease).await?;
    }
    Ok(chats)
}

fn start_ledger_migration(
    chats: &StartedChatSurface,
    config: &ServerConfig,
) -> Rc<LedgerMigration> {
    LedgerMigration::start(
        &chats.execution.start_commands.transcript_store,
        ledger_migration_ports(chats),
        LedgerMigrationOptions {
            startup_delay: config.ledger_migration_delay,
            ..Default::default()
        },
    )
}

pub(super) fn ledger_migration_ports(chats: &StartedChatSurface) -> LedgerMigrationPorts {
    let registry = Rc::downgrade(&chats.registry());
    let coordinator = Rc::downgrade(&chats.execution.runtime.coordinator);
    let agents = Rc::downgrade(chats.agent_registry());
    LedgerMigrationPorts {
        chat_exists: Rc::new({
            let coordinator = coordinator.clone();
            let agents = agents.clone();
            move |chat_id| {
                coordinator.upgrade().is_some()
                    && agents.upgrade().is_some()
                    && registry
                        .upgrade()
                        .is_some_and(|registry| registry.has_chat(chat_id))
            }
        }),
        chat_busy: Rc::new(move |chat_id| {
            coordinator
                .upgrade()
                .is_none_or(|coordinator| coordinator.owns_execution(chat_id))
        }),
        has_live_turns: Rc::new(move || {
            agents
                .upgrade()
                .is_none_or(|agents| agents.get_running_session_count() != 0)
        }),
    }
}

pub(super) struct FeatureInputs {
    pub workflow_journal: OpenedWorkflowJournal,
    pub telegram: Rc<TelegramSettingsStore>,
    pub prepared_reviews: PreparedPullRequestReviews,
    pub telegram_transport: Option<crate::telegram::TelegramTransport>,
}

pub(super) struct FeatureSlots<'r> {
    pub scheduled: &'r mut Option<Rc<ScheduledPrompts>>,
    pub features: &'r mut Option<WorkspaceFeatures>,
    pub workflows: &'r mut Option<WorkflowFeatures>,
    pub executor_sockets: &'r mut Option<Rc<ExecutorSockets>>,
}

pub(super) struct ComposedFeatures<'r> {
    pub chat_ids: Rc<ChatIdAllocator>,
    pub scheduled: &'r Rc<ScheduledPrompts>,
    pub features: &'r WorkspaceFeatures,
    pub workflows: &'r WorkflowFeatures,
    pull_request_triggers: Rc<PullRequestTriggers>,
    pub executor_sockets: &'r Rc<ExecutorSockets>,
}

pub(super) fn compose_features<'r>(
    startup: &StartupContext<'_>,
    chats: &StartedChatSurface,
    stores: &OpenedStores<'_>,
    catalogs: &OpenedCatalogs<'_>,
    inputs: FeatureInputs,
    slots: FeatureSlots<'r>,
) -> Result<ComposedFeatures<'r>, Box<dyn Error>> {
    let StartupContext {
        config,
        lease,
        clock,
        ..
    } = *startup;
    let providers = stores.providers;
    let chat_ids = Rc::new(ChatIdAllocator::new(clock.clone()));
    let scheduled_commands = chats.scheduled_prompt_commands();
    let scheduled =
        slots
            .scheduled
            .insert(Rc::new(ScheduledPrompts::initialize(ScheduledPromptDeps {
                workspace: lease.workspace_dir(),
                chats: chats.registry(),
                directory: chats.agent_directory().clone(),
                endpoints: chats.model_endpoints().clone(),
                inspect_project: chats.executors().clone(),
                preambles: catalogs.catalogs.stores.preambles.clone(),
                commands: scheduled_commands.clone(),
                chat_ids: chat_ids.clone(),
                retain_executor_references: chats.retain_executor_references().clone(),
                retain_provider_references: providers.settings_options().retain_provider_references,
                clock: clock.clone(),
            })));
    scheduled.bind_trusted_commands(scheduled_commands);
    scheduled.on_invalidated(&chats.sockets);
    let features = slots
        .features
        .insert(compose_workspace_features(WorkspaceFeaturesOptions {
            prepared_reviews: inputs.prepared_reviews,
            execution: &chats.execution,
            registry: chats.registry(),
            chat_ids: chat_ids.clone(),
            settings: chats.settings.clone(),
            metadata: chats.chat_metadata().clone(),
            sockets: chats.sockets.clone(),
            telegram: inputs.telegram,
            providers: providers.access().store.clone(),
            clock: clock.clone(),
            project_base_path: chats.executors().local_project_base_path().map_or_else(
                || to_executor_path(&config.project_base_path, None),
                str::to_owned,
            ),
            search_settings: chats.search_settings(),
            telegram_transport: inputs.telegram_transport,
        })?);
    let workflows = slots
        .workflows
        .insert(WorkflowFeatures::compose(WorkflowDeps {
            journal: inputs.workflow_journal,
            chats,
            chat_ids: chat_ids.clone(),
            providers: providers.access(),
            scheduled: scheduled.clone(),
            clock: clock.clone(),
        })?);
    let authority = garcon_http::routes::workflow_approval::TriggerAuthority::new(
        (!config.auth_disabled).then(|| stores.auth.store.clone()),
    );
    scheduled.bind_workflows(workflows, authority.clone());
    guard_executor_removal(chats, features, workflows, scheduled);
    let pull_request_triggers = PullRequestTriggers::new(
        &features.reviews(),
        workflows.run_service(),
        clock.clone(),
        authority,
    );
    let executor_sockets = slots.executor_sockets.insert(Rc::new(ExecutorSockets::new({
        let manager = Rc::downgrade(chats.executors());
        move |executor_id| manager.upgrade()?.inbound_link(executor_id)
    })?));
    Ok(ComposedFeatures {
        chat_ids,
        scheduled,
        features,
        workflows,
        pull_request_triggers,
        executor_sockets,
    })
}

fn guard_executor_removal(
    chats: &StartedChatSurface,
    features: &WorkspaceFeatures,
    workflows: &WorkflowFeatures,
    scheduled: &Rc<ScheduledPrompts>,
) {
    let base = executor_config_guards(
        chats.registry(),
        chats.execution.runtime.queries.clone(),
        chats.ownership.clone(),
    );
    let reviews = Rc::downgrade(&features.reviews());
    let workflows = workflows.executor_references();
    let scheduled = Rc::downgrade(scheduled);
    chats.executors().set_guards(ExecutorConfigGuards {
        assert_idle: base.assert_idle,
        assert_removable: Rc::new(move |id| {
            (base.assert_removable)(id)?;
            let message = if workflows(id) {
                "A workflow run references this executor. Archive or finish it before deleting the executor."
            } else if scheduled.upgrade().is_none_or(|scheduled| scheduled.references_workflow_executor(id)) {
                "A workflow schedule references this executor or its references are unavailable."
            } else if reviews.upgrade().is_none_or(|reviews| reviews.references_browser_executor(id)) {
                "A pull request connection references this executor or its references are unavailable."
            } else {
                return Ok(());
            };
            Err(DomainError::new(ErrorCode::EXECUTOR_IN_USE, message, 409, false).into())
        }),
    });
}

pub(super) struct FeatureRoutes {
    pub folders: RouteMap<Route>,
    pub saved_searches: RouteMap<Route>,
    pub session_names: RouteMap<Route>,
    pub catalogs: RouteMap<Route>,
    pub provider_utilities: RouteMap<Route>,
    pub generation: RouteMap<Route>,
    pub providers: RouteMap<Route>,
    pub provider_catalogs: RouteMap<Route>,
    pub edge: RouteMap<Route>,
}

pub(super) fn build_routes(
    startup: &StartupContext<'_>,
    chats: &StartedChatSurface,
    stores: &OpenedStores<'_>,
    catalogs: &OpenedCatalogs<'_>,
    features: &ComposedFeatures<'_>,
    model_catalog_subscriptions: &mut Option<[Subscription; 2]>,
) -> Result<FeatureRoutes, Box<dyn Error>> {
    let StartupContext {
        config,
        clock,
        logger,
        ..
    } = *startup;
    let providers = stores.providers;
    let settings = chats.settings.clone();
    let folders = create_folder_routes(&settings, clock.clone());
    let saved_searches = create_saved_search_routes(&settings, clock.clone());
    let session_names = create_session_name_routes(&settings, chats.registry());
    let catalog_routes = catalogs.catalogs.routes(chats, clock.clone())?;
    let provider_utilities = provider_utility_routes::create_provider_utility_routes(
        chats,
        providers.access(),
        clock.clone(),
        config.http_idle_timeout,
    )?;
    let generation = generation_routes::create_generation_routes(
        settings.clone(),
        chats.registry(),
        chats.title_generator().clone(),
        config.trust_proxy_enabled,
    )?;
    let (model_catalog_cache, subscriptions) = provider_catalog_routes::create_model_catalog_cache(
        chats.executors(),
        clock.clone(),
        logger.clone(),
    );
    *model_catalog_subscriptions = Some(subscriptions);
    let provider_routes = providers.routes(
        &chats.sockets,
        &model_catalog_cache,
        Rc::new({
            let registry = chats.registry();
            let ownership = chats.ownership.clone();
            let scheduled = features.scheduled.clone();
            let reviews = features.features.reviews();
            let workflows = features.workflows.provider_references();
            let settings = settings.clone();
            move |id| {
                registry.references_api_provider(id)
                    || ownership.references_api_provider(id)
                    || scheduled.references_api_provider(id)
                    || reviews.references_api_provider(id)
                    || workflows(id)
                    || settings.references_api_provider(id)
            }
        }),
    );
    let provider_catalogs = provider_catalog_routes::create_provider_catalog_routes(
        chats,
        providers.access(),
        model_catalog_cache.clone(),
        clock.clone(),
    )?;
    let title_settings = settings.clone();
    let edge = create_edge_routes(
        StaticRoutes {
            web_build: startup.web_build.clone(),
            base_path: config.base_path.clone(),
            app_title: Rc::new(move || {
                let current = title_settings.snapshot();
                resolve_public_app_title(&current.ui, current.remote_settings_version)
            }),
        },
        stores.auth_routes,
    )?;
    Ok(FeatureRoutes {
        folders,
        saved_searches,
        session_names,
        catalogs: catalog_routes,
        provider_utilities,
        generation,
        providers: provider_routes,
        provider_catalogs,
        edge,
    })
}

pub(super) async fn bind_services(
    startup: &StartupContext<'_>,
    chats: &mut StartedChatSurface,
    stores: &OpenedStores<'_>,
    features: &ComposedFeatures<'_>,
    prepared_tickets: PreparedTickets,
    ticket_owner: &mut Option<TicketRuntimeOwner>,
) -> Result<Rc<TicketRuntime>, Box<dyn Error>> {
    let ticket_sockets = Rc::downgrade(&chats.sockets);
    let settings = chats.settings.clone();
    let (tickets, owner) = prepared_tickets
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
            clock: startup.clock.clone(),
        })
        .into_owned();
    *ticket_owner = Some(owner);
    features.workflows.bind_tickets(tickets.clone())?;
    chats.bind_agent_commands(
        startup.clock.clone(),
        features.chat_ids.clone(),
        features.scheduled,
        tickets.clone(),
        garcon_stores::api_providers::service::ApiProviderService::new(stores.providers.access()),
    )?;
    features.scheduled.start().await?;
    Ok(tickets)
}

pub(super) fn compose_workspace_routes(
    startup: &StartupContext<'_>,
    chats: &StartedChatSurface,
    stores: &OpenedStores<'_>,
    catalogs: &OpenedCatalogs<'_>,
    features: &ComposedFeatures<'_>,
    tickets: &Rc<TicketRuntime>,
    routes: FeatureRoutes,
) -> Result<RouteMap<Route>, Box<dyn Error>> {
    let config = startup.config;
    let idle = config.http_idle_timeout;
    let git_budget_ms = if idle.is_zero() {
        GH_DETAIL_TIMEOUT_MS as f64
    } else {
        let budget = idle.saturating_sub(std::time::Duration::from_secs(2));
        budget.max(std::time::Duration::from_secs(1)).as_secs_f64() * 1000.0
    };
    Ok(compose_routes([
        &routes.edge,
        &create_executor_connection_routes(
            stores.executors,
            config.public_url.clone(),
            config.base_path.clone(),
        ),
        &create_executor_management_routes(
            chats.executors(),
            config.public_url.clone(),
            config.base_path.clone(),
        ),
        &routes.provider_utilities,
        &create_ticket_routes(tickets),
        &create_ticket_project_routes(chats.executors().clone()),
        &create_chat_ticket_source_routes(chats.registry(), chats.transcript_reader()),
        &chats.routes,
        &chats.command_routes()?,
        &create_chat_tag_routes(chats.chat_tags()),
        &create_chat_parent_routes(chats.parents.clone()),
        &garcon_http::routes::script_permissions::create_script_permission_routes(
            chats.script_permissions.clone(),
        ),
        &create_fork_handoff_routes(chats.fork_handoff.clone()),
        &chats.search_routes,
        &create_files_routes(chats.registry(), chats.executors().clone()),
        &create_gh_routes(chats.executors().clone(), git_budget_ms),
        &create_git_routes(chats.executors().clone(), git_budget_ms),
        &generation_routes::create_git_generation_routes(chats, chats.settings.clone()),
        &create_terminal_routes(chats.terminals.clone()),
        &create_browser_routes(chats.browser.clone(), catalogs.browser_policy.clone()),
        &create_project_resolution_routes(chats.registry(), chats.executors().clone()),
        &routes.provider_catalogs,
        &routes.providers,
        &routes.generation,
        &routes.folders,
        &routes.saved_searches,
        &routes.session_names,
        &features.scheduled.routes(),
        &routes.catalogs,
        &create_chat_board_routes(&chats.boards),
        &create_canvas_routes(catalogs.canvases),
        features.features.routes(),
        features.workflows.routes(),
        &garcon_http::routes::pull_request_triggers::create_pull_request_trigger_routes(
            features.pull_request_triggers.clone(),
        ),
    ])?)
}

pub(super) fn build_router(
    startup: &StartupContext<'_>,
    chats: &StartedChatSurface,
    auth: Rc<AuthService>,
    executor_sockets: &Rc<ExecutorSockets>,
    routes: RouteMap<Route>,
) -> (HttpRouter, Rc<HttpControllerCliRoutes>) {
    let StartupContext {
        config,
        activities,
        shutting_down,
        instance_id,
        ..
    } = *startup;
    let cli_routes = Rc::new(
        HttpControllerCliRoutes::new(&routes)
            .with_chat_registry(chats.registry())
            .with_workspace_writes(chats.http_workspace_writes.clone()),
    );
    let router = HttpRouter::new(
        routes,
        HttpRouteOptions {
            base_path: config.base_path.clone(),
            auth_disabled: config.auth_disabled,
            compression_enabled: config.http_compression_enabled,
            server_instance_id: Some(instance_id.to_owned()),
            shutting_down: shutting_down.clone(),
        },
        Rc::new(HttpAuthentication::new(auth)),
    )
    .with_activity_tracker(activities.clone())
    .with_workspace_writes(chats.http_workspace_writes.clone())
    .with_browser_sockets(chats.sockets.clone())
    .with_executor_sockets(executor_sockets.clone());
    chats
        .executors()
        .set_cli_permission_settings(chats.settings.clone());
    chats
        .executors()
        .set_cli_dispatcher(Rc::new(ControllerCliDispatcher::new(
            cli_routes.clone(),
            instance_id.to_owned(),
            config.workspace_name.clone(),
            Rc::new({
                let shutting_down = shutting_down.clone();
                move || shutting_down.get()
            }),
            activities.clone(),
        )));
    (router, cli_routes)
}

pub(super) struct BoundListeners {
    pub listener: Listener,
    pub address: SocketAddr,
    pub cli_listener: CliListener,
}

pub(super) async fn bind_listeners(
    startup: &StartupContext<'_>,
    chats: &StartedChatSurface,
    providers: &ProviderConfiguration,
    cli_routes: Rc<HttpControllerCliRoutes>,
    bind: impl AsyncFnOnce(&ServerConfig) -> ListenerBinding,
    executor_changes: &mut Option<executor_routes::ExecutorChanges>,
) -> Result<BoundListeners, Box<dyn Error>> {
    let StartupContext {
        config,
        activities,
        shutting_down,
        instance_id,
        ..
    } = *startup;
    let (listener, address) = bind(config).await?;
    let cli_options = CliListenerOptions {
        web_origin: cli_web_origin(address)?,
        body_limit: config.max_request_body_size,
        idle_timeout: config.http_idle_timeout,
        quiescing: shutting_down.clone(),
        routes: cli_routes,
        activities: activities.clone(),
    };
    let cli_listener = CliListener::bind(
        Path::new(&config.config_dir),
        CliContext {
            server_instance_id: instance_id.to_owned(),
            default_executor_id: LOCAL_EXECUTOR_ID.into(),
            workspace_name: config.workspace_name.clone(),
        },
        cli_options,
    )
    .await?;
    *executor_changes = Some(executor_routes::ExecutorChanges::observe(
        chats.executors(),
        &chats.sockets,
        chats.settings.clone(),
        providers.access().assignments.clone(),
        chats.ownership.clone(),
    ));
    Ok(BoundListeners {
        listener,
        address,
        cli_listener,
    })
}
