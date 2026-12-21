use std::{cell::RefCell, collections::HashSet, future::Future, path::Path, pin::Pin, rc::Rc};

use crate::execution::{
    CommandSurface, ExecutionAdoption, ExecutionFoundation, ExecutionHandles, ExecutionStartup,
    ExecutionStores, HandoffSurface, LocalExecutor,
};
use crate::provider_configuration::ProviderConfiguration;
use crate::search::{
    controller::TranscriptSearchController,
    startup::{SearchSurface, SearchSurfaceOptions},
};
use crate::server::SHUTDOWN_TIMEOUT;
use async_trait::async_trait;
use garcon_base::performance_clock::performance_now_ms;
use garcon_base::{
    KeyedLock,
    detached_failures::DetachedFailures,
    errors::abort_error,
    event_loop::spawn_started,
    event_loop_stalls::ActivityTracker,
    log::{Logger, create_agent_logger},
    panic_containment::test_fault,
    subscription::Subscription,
};
use garcon_chats::{
    ShutdownFlushPhase, ShutdownFlushProgress,
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipJournalOptions,
        OwnershipLedger,
    },
    carryover::segments::carry_over_revision,
    chat_id_allocator::ChatIdAllocator,
    chat_parent_mutation_service::ChatParentMutationService,
    chat_transient_feed::ChatTransientFeedStore,
    last_selected_chat_state::InMemoryLastSelectedChatState,
    metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
    native_activity::OperationalNotice,
    store::{ChatRegistry, ChatRegistryOptions},
};
use garcon_contract::{chat_id::ChatId, executors::LOCAL_EXECUTOR_ID};
use garcon_execution::{
    chat_selection_service::{ChatPreambleSelectionService, ChatPreambleSelectionServiceDeps},
    command_chat_projection::CommandChatProjection,
    command_support::CommandSupport,
    preamble_selection::StoredPreambleSelection,
    session_commands::ChatDeletionGuard,
    session_settings_service::SettingsCommitCallback,
};
use garcon_http::browser_hub::BrowserHub;
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::{Route, WorkspaceWriteFence},
    routes::{
        chat_commands::ForkHandoffRoutes, chat_order::ChatOrderRoutes,
        chat_read::create_chat_read_routes, shares::SharedPageOptions,
    },
    server_event_wiring::ServerEventWiring,
    terminal_controller::TerminalController,
    ws::{BROWSER_TOPIC, BrowserChatServices, BrowserSockets, CHAT_TOPIC},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_ledger::{
    clear::TranscriptClearService,
    service::{GarconCommandSink, TranscriptLedgerService, TranscriptLedgerServiceOptions},
    store::{LedgerAdmissionError, TranscriptLedgerStore, TranscriptLedgerStoreOptions},
    view_reader::TranscriptViewReader,
};
use garcon_remote_client::directory::AgentDirectory;
use garcon_stores::{
    api_providers::service::ApiProviderService,
    chat_boards::{service::ChatBoardService, setup::initialize_chat_board_service},
    executors::config_store::ExecutorConfigStore,
    preambles::{setup::install_opt_in_script_preamble, store::PreambleStore},
    settings::SettingsStore,
    tickets::setup::TicketRuntime,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::fault_points::{BUILD_EXECUTION, METADATA_REPAIR};
use crate::scheduled_prompts::ScheduledPrompts;

#[cfg(test)]
mod shutdown_phase_tests;

use super::{
    ChatReadPorts, ChatReadStartup, ChatReadStorage, TranscriptArtifactRoutes,
    agent_commands::{AgentCommandRuntime, AgentCommandRuntimeOptions},
    carryover::CarryoverLifecycle,
    commands::{
        ChatControlServices, ChatReloadOptions, chat_clear_service, chat_command_routes,
        chat_reload_handler,
    },
    fork_handoff::{ForkHandoffOptions, bind_fork_handoff},
    runtime_binding::{RuntimeBindingOptions, abort_execution_on_shutdown, runtime_bindings},
    startup_events::{ChatSurfaceEvent, ChatSurfaceEvents},
};

type BindBrowser = dyn FnOnce(
    BrowserChatServices,
    Rc<TerminalController>,
    Rc<BrowserHub>,
) -> ExecutorResult<Rc<BrowserSockets>>;

mod handles;
mod shutdown;
mod stages;
mod store_bootstrap;

use shutdown::record_error;
#[cfg(test)]
use shutdown::{BackgroundDrain, settle_shutdown_cleanups};
use stages::{
    BoundReadSurface, FailedBindingCleanup, ReadSurfaceBinding, bind_read_surface,
    observe_surface_events, start_foundation, unwind_failed_binding, unwind_failed_execution,
};
use store_bootstrap::{
    OpenChatStores, OpenedChatStores, close_startup_metadata, drain_startup_ownership,
    open_chat_stores,
};

pub(crate) struct ChatSurfaceOptions<'a> {
    pub(crate) workspace: &'a Path,
    pub(crate) base_path: String,
    pub(crate) trust_proxy: bool,
    pub(crate) shared_page: SharedPageOptions,
    pub(crate) instance_id: String,
    pub(crate) local: Option<LocalExecutor>,
    pub(crate) config: Rc<ExecutorConfigStore>,
    pub(crate) preambles: Rc<PreambleStore>,
    pub(crate) max_sessions: usize,
    pub(crate) providers: &'a ProviderConfiguration,
    pub(crate) logger: Rc<dyn Logger>,
    pub(crate) activities: Rc<ActivityTracker>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) ledger_opened: Box<dyn FnOnce(Rc<TranscriptLedgerService>) + 'a>,
    pub(crate) search_opened: Box<dyn FnOnce(Rc<TranscriptSearchController>) + 'a>,
    pub(crate) bind_browser: Box<BindBrowser>,
    pub(crate) ledger_store: TranscriptLedgerStoreOptions,
    pub(crate) deletion_guard: Rc<ChatDeletionGuard>,
}

pub(crate) struct StartedChatSurface {
    preambles: Rc<PreambleStore>,
    script_services: super::ScriptChatServices,
    pub(crate) routes: RouteMap<Route>,
    pub(crate) fork_handoff: ForkHandoffRoutes,
    pub(crate) search_routes: RouteMap<Route>,
    pub(crate) settings: Rc<SettingsStore>,
    pub(crate) sockets: Rc<BrowserSockets>,
    pub(crate) terminals: Rc<TerminalController>,
    pub(crate) browser: Rc<BrowserHub>,
    pub(crate) boards: Rc<ChatBoardService>,
    pub(crate) execution: ExecutionHandles,
    pub(crate) parents: Rc<ChatParentMutationService>,
    pub(crate) preamble_selection: Rc<ChatPreambleSelectionService>,
    pub(crate) script_permissions: Rc<crate::script_permissions::ScriptPermissionService>,
    pub(crate) script_activities: Rc<garcon_chats::script_activities::ScriptActivityStore>,
    chats: Rc<ChatRegistry>,
    pub(crate) ownership: Rc<AgentOwnershipJournal>,
    ledger: Rc<TranscriptLedgerService>,
    agent_commands: Rc<AgentCommandRuntime>,
    agent_command_subscriptions: Option<[Subscription; 3]>,
    clear: Rc<TranscriptClearService>,
    reload: Rc<garcon_http::ws::ChatReloadHandler>,
    feeds: Rc<ChatTransientFeedStore>,
    last_selected: Rc<InMemoryLastSelectedChatState>,
    carryover: Rc<CarryoverLifecycle>,
    metadata: Rc<MetadataIndex>,
    reader: Rc<TranscriptViewReader>,
    pub(crate) artifacts: Rc<TranscriptArtifactRoutes>,
    wiring: Rc<ServerEventWiring>,
    search: SearchSurface,
    event_subscriptions: [Subscription; 2],
    surface_observers: [Subscription; 2],
    settings_changes: Subscription,
    metadata_changes: Subscription,
    order_tasks: TaskTracker,
    cancel_order_lock_waits: CancellationToken,
    pub(crate) http_workspace_writes: WorkspaceWriteFence,
    startup_tasks: TaskTracker,
    logger: Rc<dyn Logger>,
}

pub(crate) struct QuiescedChatSurface {
    reserved: Vec<String>,
    metadata_closed: tokio::task::JoinHandle<()>,
    metadata_flush_progress: Rc<ShutdownFlushProgress>,
}

pub(crate) async fn start_chat_surface(
    options: ChatSurfaceOptions<'_>,
) -> ExecutorResult<StartedChatSurface> {
    let ChatSurfaceOptions {
        workspace,
        base_path,
        trust_proxy,
        shared_page,
        instance_id,
        local,
        config,
        preambles,
        max_sessions,
        providers,
        logger,
        activities,
        clock,
        ledger_opened,
        search_opened,
        bind_browser,
        ledger_store,
        deletion_guard,
    } = options;
    let artifacts = Rc::new(
        TranscriptArtifactRoutes::open(
            workspace,
            base_path,
            trust_proxy,
            shared_page,
            clock.clone(),
        )
        .await?,
    );
    let provider_access = providers.access();
    let events = Rc::new(ChatSurfaceEvents::default());
    let notify_operational_notice: Rc<OperationalNotice> = Rc::new({
        let events = events.clone();
        move |chat, kind, message, detail| {
            events.publish(ChatSurfaceEvent::Notice(chat, kind, message, detail))
        }
    });
    let mark_search_catalog_dirty = events.catalog_invalidator();
    let on_settings_committed: Rc<SettingsCommitCallback> = Rc::new({
        let events = events.clone();
        move |chat| events.publish(ChatSurfaceEvent::SettingsCommitted(chat))
    });
    let detached_failures = Rc::new(DetachedFailures::new(logger.clone()));
    let foundation = start_foundation(config.clone(), provider_access, local, workspace).await;
    let foundation = match foundation {
        Ok(foundation) => foundation,
        Err(error) => {
            artifacts.close().await;
            return Err(error);
        }
    };
    let agent_commands = Rc::new(AgentCommandRuntime::new(
        #[cfg(test)]
        workspace,
    ));
    let opened = open_chat_stores(
        &foundation,
        OpenChatStores {
            workspace,
            providers,
            config,
            instance_id: instance_id.clone(),
            clock: clock.clone(),
            logger: logger.clone(),
            events: events.clone(),
            command_sink: agent_commands.sink(),
            ledger_opened,
            ledger_store,
        },
    )
    .await;
    let opened = match opened {
        Ok(opened) => opened,
        Err(error) => {
            foundation.dispose_after_failed_start().await;
            artifacts.close().await;
            return Err(error);
        }
    };
    let settings = opened.storage.settings.clone();
    let configured = settings
        .script_policy()
        .is_some_and(|policy| policy.master_enabled && policy.scripts_enabled);
    if let Err(error) = install_opt_in_script_preamble(
        &preambles,
        clock.as_ref(),
        configured,
        Some(foundation.retain_executor_references.clone()),
    )
    .await
    {
        unwind_failed_execution(&foundation, &artifacts, &opened, workspace, logger.as_ref()).await;
        return Err(error.into());
    }
    let preambles = Rc::new(
        StoredPreambleSelection::new(preambles).with_script_guidance({
            let commands = Rc::downgrade(&agent_commands);
            move |chat_id, profile| commands.upgrade()?.script_guidance(chat_id, profile)
        }),
    );
    let (runtime, compaction) = runtime_bindings(
        &foundation,
        RuntimeBindingOptions {
            storage: &opened.storage,
            carryover: &opened.carryover,
            preambles: preambles.clone(),
            chat_mutation_lock: opened.chat_mutation_lock.clone(),
            notify_operational_notice: notify_operational_notice.clone(),
            on_settings_committed,
            max_sessions,
        },
    );
    let selection_admission_lock = Rc::new(KeyedLock::new());
    let built = if test_fault::reach(BUILD_EXECUTION, workspace).await == test_fault::Reached::Fail
    {
        Err("Injected execution build failure".into())
    } else {
        foundation.build_execution(
            instance_id.clone(),
            detached_failures.clone(),
            ExecutionStores {
                chats: opened.storage.registry.clone(),
                ownership: opened.ownership.clone(),
                ledger_store: opened.storage.transcript.store.clone(),
                ledger: opened.storage.transcript.service.clone(),
                adoption: opened.adoption.clone(),
                get_carry_over_revision: Rc::new(|entry| {
                    carry_over_revision(
                        &entry.carry_over_segments,
                        entry.carry_over_migration_quarantine.as_ref(),
                    )
                }),
                selection_admission_lock: selection_admission_lock.clone(),
                publish_executor_processing: Rc::new({
                    let events = events.clone();
                    move |executor| {
                        let _ =
                            events.publish(ChatSurfaceEvent::ExecutorProcessingChanged(executor));
                    }
                }),
            },
            runtime,
        )
    };
    let mut execution = match built {
        Ok(execution) => execution,
        Err(error) => {
            unwind_failed_execution(&foundation, &artifacts, &opened, workspace, logger.as_ref())
                .await;
            return Err(error);
        }
    };
    let chats = opened.storage.registry.clone();
    let settings = opened.storage.settings.clone();
    let ledger = opened.storage.transcript.service.clone();
    let store = opened.storage.transcript.store.clone();
    let order_tasks = TaskTracker::new();
    let cancel_order_lock_waits = CancellationToken::new();
    let surface = ChatReadStartup {
        artifacts: artifacts.clone(),
        fitting: opened.carryover.fitting.clone(),
        registry: chats.clone(),
        settings: settings.clone(),
        transcript: opened.storage.transcript,
        adoption: execution.adoption.clone(),
        ownership_journal: opened.ownership.clone(),
        metadata: opened.metadata.clone(),
        metadata_source: opened.metadata_source,
        chat_mutation_lock: opened.chat_mutation_lock.clone(),
        server_instance_id: instance_id,
        clock: clock.clone(),
        logger: logger.clone(),
        ports: ChatReadPorts {
            agents: execution.registry.clone(),
            directory: execution.directory.clone(),
            execution: execution.queries.clone(),
            executors: execution.manager.clone(),
            notify_operational_notice,
        },
    }
    .compose();
    let terminals = TerminalController::new(execution.manager.clone());
    let browser = BrowserHub::new(execution.manager.clone());
    let bound = bind_read_surface(
        surface,
        bind_browser,
        ReadSurfaceBinding {
            workspace,
            chats: &chats,
            settings: &settings,
            ledger: &ledger,
            metadata: &opened.metadata,
            adoption: &opened.adoption,
            chat_mutation_lock: &opened.chat_mutation_lock,
            execution: &execution,
            order_tasks: &order_tasks,
            cancel_order_lock_waits: &cancel_order_lock_waits,
            detached_failures: &detached_failures,
            terminals: &terminals,
            browser: &browser,
            mark_search_catalog_dirty: &mark_search_catalog_dirty,
            clock: &clock,
            activities: &activities,
            ownership: &opened.ownership,
        },
    )
    .await;
    let BoundReadSurface {
        surface,
        sockets,
        wiring,
        event_subscriptions,
        boards,
        routes,
        reload,
    } = match bound {
        Ok(bound) => bound,
        Err(error) => {
            unwind_failed_binding(
                &mut execution,
                FailedBindingCleanup {
                    ownership: &opened.ownership,
                    artifacts: &artifacts,
                    carryover: &opened.carryover,
                    metadata: &opened.metadata,
                    workspace,
                    logger: logger.as_ref(),
                },
            )
            .await;
            return Err(error);
        }
    };
    let preamble_selection = ChatPreambleSelectionService::new(ChatPreambleSelectionServiceDeps {
        registry: chats.clone(),
        adoption: execution.adoption.clone(),
        ledger: ledger.clone(),
        transcripts: store.clone(),
        preambles: preambles.store.clone(),
        ownership: opened.ownership.clone(),
        chat_mutation_lock: opened.chat_mutation_lock.clone(),
        selection_admission_lock,
        on_selection_committed: super::preamble_changes::publish_partial(&wiring),
        clock: clock.clone(),
    });
    let script_activities = garcon_chats::script_activities::ScriptActivityStore::new(Rc::new({
        let wiring = Rc::downgrade(&wiring);
        move |chat| {
            if let Some(wiring) = wiring.upgrade() {
                wiring.notify_chat_script_permissions_invalidated(chat);
            }
        }
    }));
    let script_permissions = crate::script_permissions::ScriptPermissionService::new(
        crate::script_permissions::ScriptPermissionServiceDeps {
            chats: chats.clone(),
            settings: settings.clone(),
            executors: execution.manager.clone(),
            transcripts: store.clone(),
            ledger: &ledger,
            wiring: &wiring,
            chat_lock: opened.chat_mutation_lock.clone(),
            clock: clock.clone(),
            activities: script_activities.clone(),
        },
    );
    let checkpoint_chats = Rc::new(garcon_base::reference_retention::ReferenceWrites::default());
    let commands = CommandSurface {
        support: CommandSupport {
            chats: chats.clone(),
            adoption: execution.adoption.clone(),
            transcripts: store.clone(),
            chat_mutation_lock: opened.chat_mutation_lock.clone(),
            now: Rc::new(performance_now_ms),
            tasks: TaskTracker::new(),
        },
        ledger: ledger.clone(),
        transcripts: store.clone(),
        settings: settings.clone(),
        metadata: surface.metadata.clone(),
        projector: Rc::new(CommandChatProjection {
            projector: surface.projector.clone(),
            capture_fanout: Rc::new({
                let wiring = wiring.clone();
                move |chat| wiring.capture_commit_fanout(chat)
            }),
        }),
        remove_failed_start: Rc::new({
            let wiring = wiring.clone();
            move |chat| wiring.remove_failed_start(chat)
        }),
        preambles: preambles.clone(),
        boards: boards.clone(),
        handoffs: HandoffSurface {
            ownership: opened.ownership.clone(),
            compaction,
            prepared: opened.carryover.prepared.clone(),
            on_committed: Rc::new({
                let wiring = Rc::downgrade(&wiring);
                let mark_search_catalog_dirty = mark_search_catalog_dirty.clone();
                move |chat| {
                    if let Some(wiring) = wiring.upgrade() {
                        let chat = ChatId::parse_str(chat)?;
                        wiring.notify_agent_handoff(&chat, mark_search_catalog_dirty.clone());
                    }
                    Ok(())
                }
            }),
        },
        deletion_guard: Rc::new({
            let checkpoint_chats = checkpoint_chats.clone();
            move |chat| {
                if checkpoint_chats.contains(chat) {
                    return Err(garcon_interface::domain_error::DomainError::new(
                        garcon_contract::error_codes::ErrorCode::SESSION_BUSY,
                        "A workflow checkpoint is being recorded for this chat.",
                        409,
                        true,
                    ));
                }
                deletion_guard(chat)
            }
        }),
    };
    let execution = execution.bind_commands(commands);
    let clear = chat_clear_service(
        &execution,
        ledger.clone(),
        opened.ownership.clone(),
        detached_failures,
    );
    let parents = Rc::new(ChatParentMutationService::new(
        chats.clone(),
        opened.chat_mutation_lock,
    ));
    artifacts.bind_share_revocation(&chats, logger.clone());
    let browser_observer = observe_surface_events(
        &events,
        &wiring,
        clock.clone(),
        mark_search_catalog_dirty.clone(),
    );
    let startup_tasks = TaskTracker::new();
    let handoffs = execution.handoffs.clone();
    startup_tasks.spawn_local(async move { handoffs.recover_pending_handoffs().await });
    let search = SearchSurface::start(SearchSurfaceOptions {
        workspace,
        registry: &chats,
        settings: settings.clone(),
        store,
        ledger: ledger.clone(),
        adoption: execution.runtime.adoption.clone(),
        executors: &execution.runtime.manager,
        sockets: &sockets,
        logger: create_agent_logger("transcript-search"),
        activities: activities.clone(),
        opened: search_opened,
    })
    .await;
    let search_observer = events.observe({
        let index = Rc::downgrade(&search.index);
        move |event| {
            if let ChatSurfaceEvent::CatalogChanged(chat) = event
                && let Some(index) = index.upgrade()
            {
                index.catalog_may_have_changed(chat);
            }
            Ok(())
        }
    });
    let fork_handoff = bind_fork_handoff(ForkHandoffOptions {
        execution: &execution,
        settings: settings.clone(),
        metadata: surface.metadata.clone(),
        ownership: opened.ownership.clone(),
        clock,
        checkpoint_chats,
    });
    let settings_changes = super::settings_changes::wire_settings_changes(&settings, &sockets);
    let metadata_changes = super::metadata_changes::wire_metadata_changes(&chats, &wiring);
    Ok(StartedChatSurface {
        preambles: preambles.store.clone(),
        script_services: surface.script_services,
        routes,
        fork_handoff,
        search_routes: search.routes(chats.clone(), surface.projector),
        settings,
        sockets,
        terminals,
        browser,
        boards,
        execution,
        parents,
        preamble_selection,
        script_permissions,
        script_activities,
        chats,
        ownership: opened.ownership,
        ledger,
        agent_commands,
        agent_command_subscriptions: None,
        clear,
        reload,
        feeds: surface.feeds,
        last_selected: surface.last_selected,
        carryover: opened.carryover,
        metadata: surface.metadata,
        reader: surface.reader,
        artifacts,
        wiring,
        search,
        event_subscriptions,
        surface_observers: [browser_observer, search_observer],
        settings_changes,
        metadata_changes,
        order_tasks,
        cancel_order_lock_waits,
        http_workspace_writes: WorkspaceWriteFence::default(),
        startup_tasks,
        logger,
    })
}

impl StartedChatSurface {
    pub(crate) fn inter_agent_messages(
        &self,
    ) -> &garcon_chats::agent_command_composition::InterAgentMessageComposition {
        self.agent_commands.inter_agent_messages()
    }
    pub(crate) fn bind_agent_commands(
        &mut self,
        clock: Rc<dyn Clock>,
        chat_ids: Rc<ChatIdAllocator>,
        scheduled: &Rc<ScheduledPrompts>,
        tickets: Rc<TicketRuntime>,
        providers: Rc<ApiProviderService>,
    ) -> ExecutorResult<()> {
        self.agent_command_subscriptions =
            Some(self.agent_commands.initialize(AgentCommandRuntimeOptions {
                execution: &self.execution,
                settings: &self.settings,
                ownership: self.ownership.clone(),
                store: self.execution.start_commands.transcript_store.clone(),
                ledger: self.ledger.clone(),
                clock,
                chat_ids,
                scheduled,
                tickets,
                providers,
                preambles: self.preambles.clone(),
                script_approvals: self.script_permissions.broker.clone(),
                script_activities: self.script_activities.clone(),
                script_search: self.search.index.clone(),
                services: self.script_services.clone(),
                forks: self.fork_handoff.fork.clone(),
            })?);
        Ok(())
    }

    pub(crate) fn search_settings(
        &self,
    ) -> Rc<crate::search::settings_coordinator::TranscriptSearchSettingsCoordinator> {
        self.search.settings()
    }

    pub(crate) fn command_routes(&self) -> Result<RouteMap<Route>, DuplicateRoute> {
        chat_command_routes(
            &self.chats,
            &self.execution,
            self.fork_handoff.handoff.clone(),
            ChatControlServices {
                ownership: &self.ownership,
                settings: &self.settings,
                feeds: &self.feeds,
                last_selected: &self.last_selected,
                clear: &self.clear,
            },
        )
    }

    pub(crate) fn quiesce_execution(&self) -> QuiescedChatSurface {
        self.script_permissions.close();
        self.execution.start_commands.cancel_title_generation();
        self.agent_commands.shutdown();
        self.http_workspace_writes.close();
        self.startup_tasks.close();
        let metadata = self.metadata.clone();
        let metadata_flush_progress = Rc::new(ShutdownFlushProgress::new(
            ShutdownFlushPhase::JoiningMetadataClose,
        ));
        let metadata_closed = spawn_started({
            let progress = metadata_flush_progress.clone();
            async move { metadata.close_for_shutdown(&progress).await }
        });
        let reserved = self.execution.runtime.coordinator.begin_shutdown();
        self.execution.runtime.manager.quiesce();
        self.execution.handoffs.shutdown();
        self.reader.close();
        QuiescedChatSurface {
            reserved,
            metadata_closed,
            metadata_flush_progress,
        }
    }

    pub(crate) fn registry(&self) -> Rc<ChatRegistry> {
        self.chats.clone()
    }

    #[cfg(test)]
    pub(crate) fn wiring_for_test(&self) -> &Rc<ServerEventWiring> {
        &self.wiring
    }

    #[cfg(test)]
    pub(crate) fn metadata_for_test(&self) -> Rc<MetadataIndex> {
        self.metadata.clone()
    }

    pub(crate) fn transcript_reader(&self) -> Rc<TranscriptViewReader> {
        self.reader.clone()
    }

    pub(crate) fn workflow_search_index(
        &self,
    ) -> Rc<dyn garcon_chats::workspace_reads::ChatSearchDep> {
        self.search.index.clone()
    }

    pub(crate) fn repair_metadata(&self, workspace: &Path) {
        let wiring = self.wiring.clone();
        let logger = self.logger.clone();
        let workspace = workspace.to_owned();
        self.startup_tasks.spawn_local(async move {
            test_fault::reach(METADATA_REPAIR, &workspace).await;
            if let Err(error) = wiring.repair_chat_metadata().await {
                logger.warn(&format!("Metadata repair failed: {error}"));
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn startup_tasks(&self) -> &TaskTracker {
        &self.startup_tasks
    }

    #[cfg(test)]
    pub(crate) fn order_tasks(&self) -> &TaskTracker {
        &self.order_tasks
    }

    #[cfg(test)]
    pub(crate) fn share_test_handles(
        &self,
    ) -> impl Fn() -> (Rc<garcon_stores::shares::ShareStore>, TaskTracker) + use<> {
        let artifacts = self.artifacts.clone();
        move || artifacts.share_test_handles()
    }

    #[cfg(test)]
    pub(crate) fn transcript_rendering_for_test(
        &self,
    ) -> Rc<garcon_chats::transcript_rendering::TranscriptRenderingWorker> {
        self.artifacts.rendering_for_test()
    }
}

#[cfg(test)]
mod search_custody_tests {
    use super::*;

    impl StartedChatSurface {
        pub(crate) fn search_index_for_test(&self) -> Rc<TranscriptSearchController> {
            self.search.index.clone()
        }
    }
}
