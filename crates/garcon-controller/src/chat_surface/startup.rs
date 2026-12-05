use std::{cell::RefCell, collections::HashSet, future::Future, path::Path, pin::Pin, rc::Rc};

use crate::execution::{
    CommandSurface, ExecutionAdoption, ExecutionFoundation, ExecutionHandles, ExecutionStartup,
    ExecutionStores, HandoffSurface,
};
use crate::provider_configuration::ProviderConfiguration;
use crate::search::startup::{SearchSurface, SearchSurfaceOptions};
use crate::server::SHUTDOWN_TIMEOUT;
use async_trait::async_trait;
use garcon_base::{
    KeyedLock,
    errors::abort_error,
    event_loop::spawn_started,
    event_loop_stalls::ActivityTracker,
    log::{Logger, create_agent_logger},
    subscription::Subscription,
    unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipJournalOptions,
        OwnershipLedger,
    },
    carryover::{
        segments::{archived_logical_count, carry_over_revision},
        transcript_store::{CarryOverTranscriptStore, CarryOverTranscriptStoreOptions},
    },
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
    directory::AgentDirectory,
    preamble_selection::StoredPreambleSelection,
    session_settings_service::SettingsCommitCallback,
};
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::{Route, WorkspaceWriteFence},
    routes::{
        chat_commands::ForkHandoffRoutes, chat_order::ChatOrderRoutes,
        chat_read::create_chat_read_routes, shares::SharedPageOptions,
    },
    server_event_wiring::ServerEventWiring,
    terminal_controller::TerminalController,
    ws::{BrowserChatServices, BrowserSockets, CHAT_TOPIC},
};
use garcon_interface::{execution_runtime::ExecutionRuntimeApi, resources::ExecutorResult};
use garcon_js::{Clock, clock::performance_now_ms};
use garcon_ledger::{
    clear::TranscriptClearService,
    service::{GarconCommandSink, TranscriptLedgerService, TranscriptLedgerServiceOptions},
    store::{LedgerAdmissionError, TranscriptLedgerStore},
    view_reader::TranscriptViewReader,
};
use garcon_stores::{
    api_providers::service::ApiProviderService,
    chat_boards::{service::ChatBoardService, setup::initialize_chat_board_service},
    executors::config_store::ExecutorConfigStore,
    preambles::store::PreambleStore,
    settings::SettingsStore,
    tickets::setup::TicketRuntime,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::scheduled_prompts::ScheduledPrompts;

#[cfg(test)]
#[path = "shutdown_phase_tests.rs"]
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

type BindBrowser =
    dyn FnOnce(BrowserChatServices, Rc<TerminalController>) -> ExecutorResult<Rc<BrowserSockets>>;

#[cfg(test)]
#[derive(Default)]
pub(crate) struct StartupObserver {
    pub repair: Option<tokio::sync::oneshot::Receiver<()>>,
    pub metadata_close: Option<StartupMetadataCloseGate>,
    pub store_constructor: Option<super::TranscriptStoreConstructor>,
}

#[cfg(test)]
pub(crate) struct StartupMetadataCloseGate {
    pub resume: tokio::sync::oneshot::Receiver<()>,
    pub closed: tokio::sync::oneshot::Sender<()>,
}

pub(crate) struct ChatSurfaceOptions<'a> {
    pub(crate) workspace: &'a Path,
    pub(crate) base_path: String,
    pub(crate) trust_proxy: bool,
    pub(crate) shared_page: SharedPageOptions,
    pub(crate) instance_id: String,
    pub(crate) local: Option<Rc<dyn ExecutionRuntimeApi>>,
    pub(crate) config: Rc<ExecutorConfigStore>,
    pub(crate) preambles: Rc<PreambleStore>,
    pub(crate) max_sessions: f64,
    pub(crate) providers: &'a ProviderConfiguration,
    pub(crate) logger: Rc<dyn Logger>,
    pub(crate) activities: Rc<ActivityTracker>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) ledger_opened: Box<dyn FnOnce(Rc<TranscriptLedgerService>) + 'a>,
    pub(crate) bind_browser: Box<BindBrowser>,
    #[cfg(test)]
    pub(crate) metadata_close_gate: Option<StartupMetadataCloseGate>,
    #[cfg(test)]
    pub(crate) store_constructor: Option<super::TranscriptStoreConstructor>,
}

struct OpenedChatStores {
    storage: ChatReadStorage,
    ownership: Rc<AgentOwnershipJournal>,
    carryover: Rc<CarryoverLifecycle>,
    carryover_archive: Rc<CarryOverTranscriptStore>,
    adoption: Rc<ExecutionAdoption>,
    metadata: Rc<MetadataIndex>,
    metadata_source: Rc<LedgerMetadataSource>,
    chat_mutation_lock: Rc<KeyedLock>,
}

pub(crate) struct StartedChatSurface {
    pub(crate) routes: RouteMap<Route>,
    pub(crate) fork_handoff: ForkHandoffRoutes,
    pub(crate) search_routes: RouteMap<Route>,
    pub(crate) settings: Rc<SettingsStore>,
    pub(crate) sockets: Rc<BrowserSockets>,
    pub(crate) terminals: Rc<TerminalController>,
    pub(crate) boards: Rc<ChatBoardService>,
    pub(crate) execution: ExecutionHandles,
    pub(crate) parents: Rc<ChatParentMutationService>,
    pub(crate) preamble_selection: Rc<ChatPreambleSelectionService>,
    chats: Rc<ChatRegistry>,
    pub(crate) ownership: Rc<AgentOwnershipJournal>,
    ledger: Rc<TranscriptLedgerService>,
    agent_commands: Rc<AgentCommandRuntime>,
    agent_command_subscriptions: Option<[Subscription; 2]>,
    clear: Rc<TranscriptClearService>,
    reload: Rc<garcon_http::ws::ChatReloadHandler>,
    feeds: Rc<ChatTransientFeedStore>,
    last_selected: Rc<InMemoryLastSelectedChatState>,
    carryover: Rc<CarryoverLifecycle>,
    metadata: Rc<MetadataIndex>,
    reader: Rc<TranscriptViewReader>,
    artifacts: Rc<TranscriptArtifactRoutes>,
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
        bind_browser,
        #[cfg(test)]
        metadata_close_gate,
        #[cfg(test)]
        store_constructor,
    } = options;
    let artifacts = match TranscriptArtifactRoutes::open(
        workspace,
        base_path,
        trust_proxy,
        shared_page,
        clock.clone(),
    )
    .await
    {
        Ok(artifacts) => Rc::new(artifacts),
        Err(error) => {
            // The manager takes over Local disposal only after this stage.
            if let Some(local) = local
                && let Err(dispose) = local.dispose().await
            {
                logger.warn(&format!(
                    "Failed to dispose Local after startup failure: {dispose}"
                ));
            }
            return Err(error);
        }
    };
    let provider_access = providers.access();
    let preambles = Rc::new(StoredPreambleSelection(preambles));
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
    let unhandled_rejections = Rc::new(install_unhandled_rejection_policy(logger.clone()));
    let foundation = ExecutionFoundation::start(ExecutionStartup {
        executor_config: config.clone(),
        provider_access: provider_access.clone(),
        local,
        resolve_credential: Rc::new(move |executor, protocols, request| {
            let access = provider_access.clone();
            Box::pin(async move {
                if request.signal.is_cancelled() {
                    return Err(abort_error());
                }
                Ok(Some(access.resolve_integration_credential(
                    &executor,
                    &request.reference,
                    &protocols,
                )?))
            })
        }),
    })
    .await;
    let foundation = match foundation {
        Ok(foundation) => foundation,
        Err(error) => {
            artifacts.close().await;
            return Err(error);
        }
    };
    let agent_commands = Rc::new(AgentCommandRuntime::default());
    let opened = open_chat_stores(
        &foundation,
        OpenChatStores {
            workspace,
            providers,
            config,
            instance_id: instance_id.clone(),
            clock: clock.clone(),
            logger: logger.clone(),
            activities: activities.clone(),
            events: events.clone(),
            command_sink: agent_commands.sink(),
            ledger_opened,
            #[cfg(test)]
            store_constructor,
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
    let mut execution = match foundation.build_execution(
        instance_id.clone(),
        unhandled_rejections.clone(),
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
                    let _ = events.publish(ChatSurfaceEvent::ExecutorProcessingChanged(executor));
                }
            }),
        },
        runtime,
    ) {
        Ok(execution) => execution,
        Err(error) => {
            drain_startup_ownership(&opened.ownership, logger.as_ref()).await;
            foundation.dispose_after_failed_start().await;
            artifacts.close().await;
            opened.carryover.close();
            opened.carryover.drain().await;
            close_startup_ledger(&opened.storage.transcript.service, logger.as_ref()).await;
            close_startup_metadata(
                &opened.metadata,
                #[cfg(test)]
                metadata_close_gate,
            )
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
            archived_logical_count,
            execution: execution.queries.clone(),
            executors: execution.manager.clone(),
            notify_operational_notice,
        },
    }
    .compose();
    let terminals = TerminalController::new(execution.manager.clone());
    let bound = async {
        let surface = surface?;
        let routes = compose_routes([
            &surface.routes,
            &Rc::new(ChatOrderRoutes {
                registry: chats.clone(),
                settings: settings.clone(),
                metadata: opened.metadata.clone(),
                chat_mutation_lock: opened.chat_mutation_lock.clone(),
                pending: order_tasks.clone(),
                cancel_lock_waits: cancel_order_lock_waits.clone(),
            })
            .routes(),
            &create_chat_read_routes(&chats, clock.clone()),
        ])?;
        let reload = chat_reload_handler(ChatReloadOptions {
            chats: chats.clone(),
            ledger: ledger.clone(),
            reader: surface.reader.clone(),
            carryover: opened.carryover_archive.clone(),
            adoption: opened.adoption.clone(),
            directory: execution.directory.clone(),
            registry: execution.registry.clone(),
            coordinator: execution.coordinator.clone(),
            chat_mutation_lock: opened.chat_mutation_lock.clone(),
            unhandled_rejections: unhandled_rejections.clone(),
            clock: clock.clone(),
        });
        let sockets = bind_browser(
            BrowserChatServices {
                subscriptions: surface.subscriptions.clone(),
                session_state: surface.session_state.clone(),
                reload: Some(reload.clone()),
            },
            terminals.clone(),
        )?;
        let boards = initialize_chat_board_service(
            &workspace.to_string_lossy(),
            Some(Rc::new({
                let sockets = Rc::downgrade(&sockets);
                move |event| {
                    if let Some(sockets) = sockets.upgrade() {
                        sockets.publish(CHAT_TOPIC, &serde_json::to_vec(&event)?.into());
                    }
                    Ok(())
                }
            })),
        )
        .await?;
        let (wiring, transcript_events) = surface.wire_events(
            chats.clone(),
            &ledger,
            &execution.registry,
            &sockets,
            activities.clone(),
        );
        reload.bind_event_wiring(wiring.clone());
        let execution_events = match wiring.wire_execution(
            &execution.coordinator,
            &execution.registry,
            execution.command_ledger.clone(),
            clock.clone(),
            mark_search_catalog_dirty.clone(),
        ) {
            Ok(events) => events,
            Err(error) => {
                drop(transcript_events);
                boards.drain().await;
                return Err(error);
            }
        };
        let event_subscriptions = [execution_events, transcript_events];
        Ok((
            surface,
            sockets,
            wiring,
            event_subscriptions,
            boards,
            routes,
            reload,
        ))
    }
    .await;
    let (surface, sockets, wiring, event_subscriptions, boards, routes, reload) = match bound {
        Ok(bound) => bound,
        Err(error) => {
            execution.unsubscribe();
            if tokio::time::timeout(SHUTDOWN_TIMEOUT, execution.drain_availability())
                .await
                .is_err()
            {
                logger.warn("server: startup executor availability cleanup timed out");
            }
            drain_startup_ownership(&opened.ownership, logger.as_ref()).await;
            artifacts.close().await;
            opened.carryover.close();
            opened.carryover.drain().await;
            let mut cleanup_error = None;
            record_error(
                &mut cleanup_error,
                execution.manager.dispose().await,
                logger.as_ref(),
            );
            close_startup_ledger(&ledger, logger.as_ref()).await;
            close_startup_metadata(
                &opened.metadata,
                #[cfg(test)]
                metadata_close_gate,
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
        preambles: preambles.0.clone(),
        ownership: opened.ownership.clone(),
        chat_mutation_lock: opened.chat_mutation_lock.clone(),
        selection_admission_lock,
        on_selection_committed: super::preamble_changes::publish_partial(&wiring),
        clock: clock.clone(),
    });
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
        preambles,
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
    };
    let execution = execution.bind_commands(commands);
    let clear = chat_clear_service(
        &execution,
        ledger.clone(),
        opened.ownership.clone(),
        unhandled_rejections,
    );
    let parents = Rc::new(ChatParentMutationService::new(
        chats.clone(),
        opened.chat_mutation_lock,
    ));
    artifacts.bind_share_revocation(&chats, logger.clone());
    let browser_observer = events.observe({
        let wiring = Rc::downgrade(&wiring);
        let clock = clock.clone();
        let mark_search_catalog_dirty = mark_search_catalog_dirty.clone();
        move |event| {
            let Some(wiring) = wiring.upgrade() else {
                return Ok(());
            };
            match event {
                ChatSurfaceEvent::Notice(chat, kind, message, detail) => {
                    let chat = ChatId::parse_str(chat)?;
                    wiring.notify_operational_notice(
                        &chat,
                        *kind,
                        (*message).into(),
                        Some(detail.clone()),
                        clock.as_ref(),
                    )?;
                }
                ChatSurfaceEvent::SettingsCommitted(chat) => {
                    let chat = ChatId::parse_str(chat)?;
                    wiring.notify_chat_settings_updated(&chat, mark_search_catalog_dirty.clone());
                }
                ChatSurfaceEvent::ExecutorProcessingChanged(executor) => {
                    wiring.executor_processing_invalidated(executor);
                }
                ChatSurfaceEvent::CatalogChanged(_) => {}
            }
            Ok(())
        }
    });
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
    });
    let settings_changes = super::settings_changes::wire_settings_changes(&settings, &sockets);
    let metadata_changes = super::metadata_changes::wire_metadata_changes(&chats, &wiring);
    Ok(StartedChatSurface {
        routes,
        fork_handoff,
        search_routes: search.routes(chats.clone(), surface.projector),
        settings,
        sockets,
        terminals,
        boards,
        execution,
        parents,
        preamble_selection,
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

struct OpenChatStores<'a> {
    workspace: &'a Path,
    providers: &'a ProviderConfiguration,
    config: Rc<ExecutorConfigStore>,
    instance_id: String,
    clock: Rc<dyn Clock>,
    logger: Rc<dyn Logger>,
    activities: Rc<ActivityTracker>,
    events: Rc<ChatSurfaceEvents>,
    command_sink: Rc<GarconCommandSink>,
    ledger_opened: Box<dyn FnOnce(Rc<TranscriptLedgerService>) + 'a>,
    #[cfg(test)]
    store_constructor: Option<super::TranscriptStoreConstructor>,
}

async fn open_chat_stores(
    foundation: &ExecutionFoundation,
    options: OpenChatStores<'_>,
) -> ExecutorResult<OpenedChatStores> {
    let OpenChatStores {
        workspace,
        providers,
        config,
        instance_id,
        clock,
        logger,
        activities,
        events,
        command_sink,
        ledger_opened,
        #[cfg(test)]
        store_constructor,
    } = options;
    providers.bind_executor_retention(foundation.retain_executor_references.clone())?;
    let mut settings_options = providers.settings_options();
    let retain_executors = foundation.retain_executor_references.clone();
    let retain_providers = settings_options.retain_provider_references.clone();
    settings_options.retain_executor_references = Some(retain_executors.clone());
    let carryover = Rc::new(CarryOverTranscriptStore::new(
        workspace,
        CarryOverTranscriptStoreOptions {
            clock: clock.clone(),
            ..Default::default()
        },
    ));
    carryover.initialize().await?;
    let storage = ChatReadStorage::open(
        workspace,
        ChatRegistryOptions {
            retain_executor_references: Some(retain_executors.clone()),
            retain_provider_references: retain_providers.clone(),
            ..Default::default()
        },
        settings_options,
        TranscriptLedgerServiceOptions {
            clock: Some(clock.clone()),
            server_instance_id: Some(instance_id),
            command_sink: Some(command_sink),
            on_listener_error: Some(Rc::new({
                let logger = logger.clone();
                move |error| logger.warn(&format!("Transcript commit listener failed: {error}"))
            })),
            ..Default::default()
        },
        activities,
        #[cfg(test)]
        store_constructor,
    )
    .await?;
    ledger_opened(storage.transcript.service.clone());
    let managed = storage.transcript.service.has_managed_lifecycle();
    if managed {
        storage
            .transcript
            .remove_unregistered_chat_directories(&storage.registry)
            .await?;
        super::bootstrap_ledger_views(&storage.transcript.store, &storage.registry).await?;
    }
    let ownership_transcript = Rc::new(OwnershipTranscript {
        ledger: storage.transcript.service.clone(),
        store: storage.transcript.store.clone(),
        bootstrap_chats: RefCell::new(managed.then(|| {
            storage
                .registry
                .list_chat_ids()
                .into_iter()
                .map(|id| id.to_string())
                .collect()
        })),
    });
    let ownership = AgentOwnershipJournal::open(
        workspace,
        storage.registry.clone(),
        Rc::new(OwnershipDirectory(foundation.directory.clone())),
        ownership_transcript.clone(),
        Rc::new(move |id| id == LOCAL_EXECUTOR_ID || config.get(id).is_some()),
        OwnershipJournalOptions {
            retain_executor_references: Some(retain_executors),
            retain_provider_references: retain_providers,
            clock: clock.clone(),
            ..Default::default()
        },
    )
    .await;
    ownership_transcript.bootstrap_chats.borrow_mut().take();
    let ownership = match ownership {
        Ok(ownership) => ownership,
        Err(error) => {
            close_startup_ledger(&storage.transcript.service, logger.as_ref()).await;
            return Err(error);
        }
    };
    let carryover_lifecycle =
        match CarryoverLifecycle::start(&storage.registry, &ownership, &carryover).await {
            Ok(carryover) => carryover,
            Err(error) => {
                drain_startup_ownership(&ownership, logger.as_ref()).await;
                close_startup_ledger(&storage.transcript.service, logger.as_ref()).await;
                return Err(error.into());
            }
        };
    let adoption = storage.transcript_adoption(
        foundation.directory.clone(),
        carryover.clone(),
        Some(Rc::new(move |chat_id| {
            events.publish(ChatSurfaceEvent::CatalogChanged(chat_id))
        })),
        create_agent_logger("transcript-adoption"),
        clock.clone(),
    );
    let (metadata, metadata_source) = match storage.open_metadata(workspace, clock).await {
        Ok(metadata) => metadata,
        Err(error) => {
            carryover_lifecycle.close();
            drain_startup_ownership(&ownership, logger.as_ref()).await;
            close_startup_ledger(&storage.transcript.service, logger.as_ref()).await;
            return Err(error);
        }
    };
    let chat_mutation_lock = Rc::new(KeyedLock::new());
    Ok(OpenedChatStores {
        storage,
        ownership,
        carryover: carryover_lifecycle,
        carryover_archive: carryover,
        adoption,
        metadata,
        metadata_source,
        chat_mutation_lock,
    })
}

async fn close_startup_ledger(ledger: &TranscriptLedgerService, logger: &dyn Logger) {
    if !ledger.has_managed_lifecycle() {
        record_error(&mut None, ledger.close_for_shutdown(), logger);
        ledger.wait_for_trash_removals().await;
    }
}

async fn close_startup_metadata(
    metadata: &MetadataIndex,
    #[cfg(test)] gate: Option<StartupMetadataCloseGate>,
) {
    #[cfg(test)]
    let closed = match gate {
        Some(gate) => {
            gate.resume.await.unwrap();
            Some(gate.closed)
        }
        None => None,
    };
    metadata.cancel_save_waits();
    metadata.close().await;
    #[cfg(test)]
    if let Some(closed) = closed {
        closed.send(()).unwrap();
    }
    metadata.drain_saves().await;
}

async fn drain_startup_ownership(ownership: &AgentOwnershipJournal, logger: &dyn Logger) {
    if tokio::time::timeout(SHUTDOWN_TIMEOUT, ownership.drain())
        .await
        .is_err()
    {
        logger.warn("server: startup ownership cleanup timed out");
    }
    let persistence = ownership.persistence();
    persistence.seal();
    persistence.wait().await;
}

impl StartedChatSurface {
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
        self.execution.start_commands.cancel_title_generation();
        self.agent_commands.shutdown();
        self.http_workspace_writes.close();
        self.startup_tasks.close();
        self.carryover.quiesce();
        let metadata = self.metadata.clone();
        let metadata_closed = spawn_started(async move { metadata.close().await });
        let reserved = self.execution.runtime.coordinator.begin_shutdown();
        self.execution.runtime.manager.quiesce();
        self.execution.handoffs.shutdown();
        self.reader.close();
        QuiescedChatSurface {
            reserved,
            metadata_closed,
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

    #[cfg(test)]
    pub(crate) fn agent_command_request_count(&self) -> usize {
        self.agent_commands.requests.get()
    }

    #[cfg(test)]
    pub(crate) fn agent_command_terminal_waits(&self) -> Rc<std::cell::Cell<usize>> {
        self.agent_commands.terminal_waits.clone()
    }

    #[cfg(test)]
    pub(crate) fn capture_agent_command_requests(&self) {
        self.agent_commands.capture_requests.set(true);
    }

    pub(crate) fn transcript_reader(&self) -> Rc<TranscriptViewReader> {
        self.reader.clone()
    }

    pub(crate) fn repair_metadata(
        &self,
        #[cfg(test)] gate: Option<tokio::sync::oneshot::Receiver<()>>,
    ) {
        let wiring = self.wiring.clone();
        let logger = self.logger.clone();
        self.startup_tasks.spawn_local(async move {
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.await;
            }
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

    pub(crate) async fn abort_for_shutdown(
        &self,
        quiesced: &mut QuiescedChatSurface,
        timeout: std::time::Duration,
    ) -> ExecutorResult<()> {
        abort_execution_on_shutdown(
            &self.execution.runtime,
            std::mem::take(&mut quiesced.reserved),
            timeout,
            &self.logger,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn dispose(self, quiesced: QuiescedChatSurface) -> ExecutorResult<()> {
        let ledger = self.ledger.clone();
        let persistence = self.persistence();
        let mut flushes = Vec::new();
        let mut result = self
            .dispose_with_flushes(quiesced, &mut flushes, crate::server::TEST_SHUTDOWN_TIMEOUT)
            .await;
        for flush in flushes {
            let flushed = flush.await?;
            if result.is_ok() {
                result = flushed;
            }
        }
        ledger.wait_for_trash_removals().await;
        for owner in persistence {
            owner.wait().await;
        }
        result
    }

    pub(crate) async fn dispose_with_flushes(
        mut self,
        quiesced: QuiescedChatSurface,
        flushes: &mut Vec<tokio::task::JoinHandle<ExecutorResult<()>>>,
        timeout: std::time::Duration,
    ) -> ExecutorResult<()> {
        let metadata_closed = quiesced.metadata_closed;
        let mut error = None;
        let drained = BackgroundDrain {
            commands: Box::pin(self.drain_command_producers()),
            recovery: Box::pin(self.drain_recovery()),
            artifacts: Box::pin(async {
                self.artifacts.close().await;
                Ok(())
            }),
        }
        .wait(timeout, &mut error, self.logger.as_ref())
        .await;
        for persistence in self.persistence() {
            persistence.seal();
        }
        if drained.is_err() {
            self.cancel_order_lock_waits.cancel();
            self.artifacts.close_without_draining();
        }
        record_error(
            &mut error,
            drained.map_err(|_| "server: shutdown background phases timed out".into()),
            self.logger.as_ref(),
        );
        if self.ledger.has_managed_lifecycle() {
            self.http_workspace_writes.wait().await;
            self.ledger.drain_commit_notifications().await;
            record_error(
                &mut error,
                self.wiring.wait_for_idle().await,
                self.logger.as_ref(),
            );
        }
        drop(self.surface_observers);
        drop(self.event_subscriptions);
        drop(self.settings_changes);
        drop(self.metadata_changes);
        drop(self.agent_command_subscriptions.take());
        self.execution.runtime.unsubscribe();
        settle_shutdown_cleanups(
            [
                Box::pin(self.search.close(timeout)),
                Box::pin(async {
                    self.carryover.close();
                    Ok(())
                }),
                Box::pin(
                    self.execution
                        .runtime
                        .manager
                        .dispose_after_mutation_drain(),
                ),
                Box::pin(async {
                    if self.ledger.has_managed_lifecycle() {
                        Ok(())
                    } else {
                        self.ledger.close_for_shutdown()
                    }
                }),
                Box::pin(async {
                    let deadline = tokio::time::Instant::now() + timeout;
                    let closed = tokio::time::timeout_at(deadline, metadata_closed).await;
                    let metadata = self.metadata.clone();
                    let mut flush = tokio::task::spawn_local(async move {
                        metadata.drain_saves().await;
                        metadata.flush_on_shutdown().await
                    });
                    match tokio::time::timeout_at(deadline, &mut flush).await {
                        Ok(result) => {
                            closed.map_err(|_| "server: metadata drain timed out")??;
                            result?
                        }
                        Err(_) => {
                            self.metadata.cancel_save_waits();
                            flushes.push(flush);
                            Err("server: metadata drain timed out".into())
                        }
                    }
                }),
            ],
            &mut error,
            self.logger.as_ref(),
        )
        .await;
        let carryover = self.carryover.clone();
        flushes.push(tokio::task::spawn_local(async move {
            carryover.drain().await;
            Ok(())
        }));
        record_error(
            &mut error,
            {
                let flush = self.chats.flush_on_shutdown();
                let mut flush =
                    tokio::task::spawn_local(async move { flush.await.map_err(Into::into) });
                match tokio::time::timeout(timeout, &mut flush).await {
                    Ok(result) => result.map_err(Into::into).and_then(|result| result),
                    Err(_) => {
                        self.chats.cancel_save_waits();
                        flushes.push(flush);
                        Err("server: chat registry drain timed out".into())
                    }
                }
            },
            self.logger.as_ref(),
        );
        error.map_or(Ok(()), Err)
    }

    pub(crate) fn persistence(&self) -> [garcon_base::persistence::Persistence; 2] {
        [self.artifacts.persistence(), self.ownership.persistence()]
    }

    pub(crate) fn ledger(&self) -> Rc<TranscriptLedgerService> {
        self.ledger.clone()
    }

    async fn drain_command_producers(&self) -> ExecutorResult<()> {
        self.order_tasks.close();
        self.http_workspace_writes.wait().await;
        self.order_tasks.wait().await;
        self.startup_tasks.wait().await;
        self.execution.runtime.drain_availability().await;
        self.execution.handoffs.drain().await;
        self.execution.runtime.session_settings.drain().await;
        self.agent_commands.drain().await;
        self.execution.session_commands.support.drain().await;
        self.execution
            .runtime
            .coordinator
            .wait_for_dispatches()
            .await
    }

    async fn drain_recovery(&self) -> ExecutorResult<()> {
        self.execution
            .runtime
            .coordinator
            .wait_for_execution_owners()
            .await;
        self.preamble_selection.drain().await;
        self.clear.drain().await;
        self.reload.drain().await;
        self.ownership.drain().await;
        self.carryover.drain().await;
        // Tag and parent writes publish registry events that the wiring delivers before it goes idle.
        self.parents.drain().await;
        self.execution.chat_tags.drain().await;
        self.ledger.drain_commit_notifications().await;
        self.chats.drain().await;
        self.wiring.wait_for_idle().await
    }
}

type ShutdownPhase<'a> = Pin<Box<dyn Future<Output = ExecutorResult<()>> + 'a>>;

struct BackgroundDrain<'a> {
    commands: ShutdownPhase<'a>,
    recovery: ShutdownPhase<'a>,
    artifacts: ShutdownPhase<'a>,
}

impl BackgroundDrain<'_> {
    async fn wait(
        self,
        timeout: std::time::Duration,
        first: &mut Option<Box<dyn std::error::Error>>,
        logger: &dyn Logger,
    ) -> Result<(), tokio::time::error::Elapsed> {
        tokio::time::timeout(
            timeout,
            settle_shutdown_cleanups(
                [self.commands, self.recovery, self.artifacts],
                first,
                logger,
            ),
        )
        .await
    }
}

async fn settle_shutdown_cleanups<const N: usize>(
    phases: [ShutdownPhase<'_>; N],
    first: &mut Option<Box<dyn std::error::Error>>,
    logger: &dyn Logger,
) {
    for phase in phases {
        record_error(first, phase.await, logger);
    }
}

fn record_error(
    first: &mut Option<Box<dyn std::error::Error>>,
    result: ExecutorResult<()>,
    logger: &dyn Logger,
) {
    if let Err(error) = result {
        logger.warn(&format!("server: shutdown cleanup error: {error}"));
        first.get_or_insert(error);
    }
}

struct OwnershipDirectory(Rc<AgentDirectory>);

impl OwnershipAgentDirectory for OwnershipDirectory {
    fn get(&self, agent_id: &str, executor_id: Option<&str>) -> Option<OwnershipAgent> {
        self.0
            .get(agent_id, executor_id)
            .map(|agent| OwnershipAgent {
                agent_id: agent.descriptor.id.clone(),
                settings: agent.settings.clone(),
                native_sessions: agent.native_sessions.clone(),
            })
    }
}

struct OwnershipTranscript {
    ledger: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    bootstrap_chats: RefCell<Option<HashSet<String>>>,
}

#[async_trait(?Send)]
impl OwnershipLedger for OwnershipTranscript {
    async fn delete_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        if self.ledger.has_managed_lifecycle() {
            let key = match self.store.capture_chat_key(chat_id) {
                Ok(key) => key,
                Err(error)
                    if matches!(
                        error.downcast_ref(),
                        Some(LedgerAdmissionError::UnknownChat)
                    ) && self
                        .bootstrap_chats
                        .borrow()
                        .as_ref()
                        .is_some_and(|ids| !ids.contains(chat_id)) =>
                {
                    return self.store.confirm_startup_delete_absent(chat_id).await;
                }
                Err(error) => return Err(error),
            };
            return self.ledger.delete_managed_chat(&key).await;
        }
        self.ledger.close_chat(chat_id)?;
        self.store.delete_chat_unmanaged(chat_id)
    }
}
