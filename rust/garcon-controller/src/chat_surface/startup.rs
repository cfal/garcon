use std::{
    cell::RefCell,
    path::Path,
    rc::{Rc, Weak},
    time::Duration,
};

use crate::execution::{
    CommandSurface, ExecutionBindings, ExecutionHandles, ExecutionReadBindings, ExecutionStartup,
    HandoffSurface, start_execution,
};
use crate::provider_configuration::ProviderConfiguration;
use crate::search::{
    controller::TranscriptSearchController,
    startup::{SearchSurface, SearchSurfaceOptions},
};
use async_trait::async_trait;
use garcon_base::{
    KeyedLock,
    errors::NamedError,
    event_loop_stalls::ActivityTracker,
    log::{Logger, create_logger},
    unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipJournalOptions,
        OwnershipLedger,
    },
    carryover::{
        compaction::CarryOverCompaction,
        segments::{archived_logical_count, carry_over_revision},
        transcript_store::{CarryOverTranscriptStore, CarryOverTranscriptStoreOptions},
    },
    metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
    native_activity::OperationalNotice,
    store::{ChatRegistry, ChatRegistryOptions, ReferenceLease, RetainReferences},
};
use garcon_contract::{chat_id::parse_chat_id, executors::LOCAL_EXECUTOR_ID};
use garcon_execution::{
    command_chat_projection::CommandChatProjection, command_support::CommandSupport,
    directory::AgentDirectory, preamble_selection::StoredPreambleSelection,
    session_settings_service::SettingsCommitCallback,
};
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        chat_archive::create_chat_archive_routes, chat_commands::ForkHandoffRoutes,
        shares::SharedPageOptions,
    },
    server_event_wiring::ServerEventWiring,
    terminal_controller::TerminalController,
    ws::{BrowserChatServices, BrowserSockets},
};
use garcon_interface::{
    execution_runtime::ExecutionRuntimeApi, host::AgentLogger, resources::ExecutorResult,
};
use garcon_js::{Clock, clock::performance_now_ms, json::Opaque};
use garcon_ledger::{
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions},
    store::TranscriptLedgerStore,
    view_reader::TranscriptViewReader,
};
use garcon_stores::{
    chat_boards::{service::ChatBoardService, setup::initialize_chat_board_service},
    executors::config_store::ExecutorConfigStore,
    preambles::store::PreambleStore,
    settings::SettingsStore,
};
use indexmap::IndexMap;
use tokio_util::task::TaskTracker;

use super::{
    ChatReadPorts, ChatReadStartup, ChatReadStorage, TranscriptArtifactRoutes,
    carryover::CarryoverLifecycle,
    commands::{ChatReloadOptions, chat_command_routes, chat_reload_handler},
    fork_handoff::{ForkHandoffOptions, bind_fork_handoff},
    runtime_binding::{RuntimeBindingOptions, abort_execution_on_shutdown, runtime_bindings},
};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

type BindBrowser =
    dyn FnOnce(BrowserChatServices, Rc<TerminalController>) -> ExecutorResult<Rc<BrowserSockets>>;

pub(crate) struct ChatSurfaceOptions<'a> {
    pub(crate) workspace: &'a Path,
    pub(crate) base_path: String,
    pub(crate) trust_proxy: bool,
    pub(crate) shared_page: SharedPageOptions,
    pub(crate) instance_id: String,
    pub(crate) local: Rc<dyn ExecutionRuntimeApi>,
    pub(crate) config: Rc<ExecutorConfigStore>,
    pub(crate) preambles: Rc<PreambleStore>,
    pub(crate) max_sessions: f64,
    pub(crate) providers: &'a ProviderConfiguration,
    pub(crate) logger: Rc<dyn Logger>,
    pub(crate) clock: Rc<dyn Clock>,
    pub(crate) bind_browser: Box<BindBrowser>,
}

struct OpenedChatStores {
    storage: ChatReadStorage,
    ownership: Rc<AgentOwnershipJournal>,
    carryover: Rc<CarryoverLifecycle>,
    carryover_archive: Rc<CarryOverTranscriptStore>,
    compaction: Rc<dyn CarryOverCompaction>,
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
    pub(crate) activities: Rc<ActivityTracker>,
    chats: Rc<ChatRegistry>,
    pub(crate) ownership: Rc<AgentOwnershipJournal>,
    ledger: Rc<TranscriptLedgerService>,
    carryover: Rc<CarryoverLifecycle>,
    metadata: Rc<MetadataIndex>,
    reader: Rc<TranscriptViewReader>,
    artifacts: Rc<TranscriptArtifactRoutes>,
    wiring: Rc<ServerEventWiring>,
    search: SearchSurface,
    off_permissions: Box<dyn Fn()>,
    off_archive_changes: Box<dyn FnOnce()>,
    order_tasks: TaskTracker,
    startup_tasks: TaskTracker,
    logger: Rc<dyn Logger>,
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
        clock,
        bind_browser,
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
            if let Err(dispose) = local.dispose().await {
                logger.warn(&format!(
                    "Failed to dispose Local after startup failure: {dispose}"
                ));
            }
            return Err(error);
        }
    };
    let unhandled_rejections = Rc::new(install_unhandled_rejection_policy(logger.clone()));
    let provider_access = providers.access();
    let preambles = Rc::new(StoredPreambleSelection(preambles));
    let events = Rc::new(RefCell::new(Weak::<ServerEventWiring>::new()));
    let notify_operational_notice: Rc<OperationalNotice> = Rc::new({
        let clock = clock.clone();
        let events = events.clone();
        move |chat, notice_type, message, detail| {
            if let Some(wiring) = events.borrow().upgrade() {
                let chat = parse_chat_id(&serde_json::Value::String(chat.into()))?;
                wiring.notify_operational_notice(
                    &chat,
                    notice_type,
                    message.into(),
                    Some(detail),
                    clock.as_ref(),
                )?;
            }
            Ok(())
        }
    });
    let search_index = Rc::new(RefCell::new(Weak::<TranscriptSearchController>::new()));
    let mark_search_catalog_dirty: Rc<dyn Fn(&str)> = Rc::new({
        let search_index = search_index.clone();
        move |chat| {
            if let Some(index) = search_index.borrow().upgrade() {
                index.catalog_may_have_changed(chat);
            }
        }
    });
    let on_settings_committed: Rc<SettingsCommitCallback> = Rc::new({
        let events = events.clone();
        let mark_search_catalog_dirty = mark_search_catalog_dirty.clone();
        move |chat| {
            if let Some(wiring) = events.borrow().upgrade() {
                let chat = parse_chat_id(&serde_json::Value::String(chat.into()))?;
                wiring.notify_chat_settings_updated(&chat, mark_search_catalog_dirty.clone());
            }
            Ok(())
        }
    });
    let mut opened = None;
    let execution = start_execution(
        ExecutionStartup {
            executor_config: config.clone(),
            provider_access: provider_access.clone(),
            server_instance_id: instance_id.clone(),
            local,
            resolve_credential: Rc::new(move |executor, _, request| {
                let access = provider_access.clone();
                Box::pin(async move {
                    if request.signal.is_cancelled() {
                        return Err(NamedError {
                            name: "AbortError".into(),
                            message: "The operation was aborted.".into(),
                            code: None,
                        }
                        .into());
                    }
                    Ok(Some(
                        access.resolve_credential(&executor, &request.reference)?,
                    ))
                })
            }),
            unhandled_rejections: unhandled_rejections.clone(),
        },
        {
            let opened = &mut opened;
            let (clock, logger, events) = (clock.clone(), logger.clone(), events.clone());
            let search_index = search_index.clone();
            let notify_operational_notice = notify_operational_notice.clone();
            let preambles = preambles.clone();
            let ledger_instance_id = instance_id.clone();
            move |foundation| async move {
                providers.bind_executor_retention(foundation.retain_executor_references.clone())?;
                let mut settings_options = providers.settings_options();
                let retain_executors = foundation.retain_chat_executor_references();
                let retain_providers: Option<RetainReferences> = settings_options
                    .retain_provider_references
                    .clone()
                    .map(|retain| {
                        Rc::new(move |next: &[String], current: &[String]| {
                            retain(next, current).map(ReferenceLease::new)
                        }) as RetainReferences
                    });
                settings_options.retain_executor_references = Some(Rc::new({
                    let retain = retain_executors.clone();
                    move |next, current| {
                        let lease = retain(next, current)?;
                        Ok(Box::new(move || drop(lease)))
                    }
                }));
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
                        server_instance_id: Some(ledger_instance_id),
                        on_listener_error: Some(Rc::new(move |error| {
                            logger.warn(&format!("Transcript commit listener failed: {error}"));
                        })),
                        ..Default::default()
                    },
                )
                .await?;
                let ownership = AgentOwnershipJournal::open(
                    workspace,
                    storage.registry.clone(),
                    Rc::new(OwnershipDirectory(foundation.directory.clone())),
                    Rc::new(OwnershipTranscript {
                        ledger: storage.transcript.service.clone(),
                        store: storage.transcript.store.clone(),
                    }),
                    Rc::new(move |id| id == LOCAL_EXECUTOR_ID || config.get(id).is_some()),
                    OwnershipJournalOptions {
                        retain_executor_references: Some(retain_executors),
                        retain_provider_references: retain_providers,
                        clock: clock.clone(),
                        ..Default::default()
                    },
                )
                .await?;
                let carryover_lifecycle =
                    CarryoverLifecycle::start(&storage.registry, &ownership, &carryover).await?;
                let adoption = storage.transcript_adoption(
                    foundation.directory.clone(),
                    carryover.clone(),
                    Some(Rc::new(move |chat_id| {
                        if let Some(index) = search_index.borrow().upgrade() {
                            index.catalog_may_have_changed(chat_id);
                        }
                        Ok(())
                    })),
                    Rc::new(ControllerAgentLogger(create_logger("transcript-adoption"))),
                    clock.clone(),
                );
                let (metadata, metadata_source) = storage.open_metadata(workspace, clock).await?;
                let chat_mutation_lock = Rc::new(KeyedLock::new());
                let selection_admission_lock = Rc::new(KeyedLock::new());
                let (runtime, compaction) = runtime_bindings(
                    &foundation,
                    RuntimeBindingOptions {
                        storage: &storage,
                        carryover: &carryover_lifecycle,
                        preambles,
                        chat_mutation_lock: chat_mutation_lock.clone(),
                        notify_operational_notice,
                        on_settings_committed,
                        max_sessions,
                    },
                );
                let bindings = ExecutionReadBindings {
                    chats: storage.registry.clone(),
                    ownership: ownership.clone(),
                    ledger_store: storage.transcript.store.clone(),
                    ledger: storage.transcript.service.clone(),
                    adoption,
                    get_carry_over_revision: Rc::new(|entry| {
                        carry_over_revision(
                            &entry.carry_over_segments,
                            entry.carry_over_migration_quarantine.as_ref(),
                        )
                    }),
                    selection_admission_lock,
                    publish_executor_processing: Rc::new(move |executor| {
                        let wiring = events.borrow().upgrade();
                        if let Some(wiring) = wiring {
                            wiring.executor_processing_invalidated(executor);
                        }
                    }),
                };
                *opened = Some(OpenedChatStores {
                    storage,
                    ownership,
                    carryover: carryover_lifecycle,
                    carryover_archive: carryover,
                    compaction,
                    metadata,
                    metadata_source,
                    chat_mutation_lock,
                });
                Ok(ExecutionBindings {
                    reads: bindings,
                    bind_runtime: Box::new(move |_, _, _| Ok(runtime)),
                })
            }
        },
    )
    .await;
    let mut execution = match execution {
        Ok(execution) => execution,
        Err(error) => {
            artifacts.close().await;
            if let Some(opened) = opened {
                opened.carryover.close();
                let mut cleanup_error = None;
                record_error(
                    &mut cleanup_error,
                    opened.storage.transcript.service.close(),
                    logger.as_ref(),
                );
                opened.metadata.close().await;
            }
            return Err(error);
        }
    };
    // INFALLIBLE: execution startup returns handles only after the stores binder succeeds.
    let opened = opened.expect("execution startup completed the chat stores binder");
    let chats = opened.storage.registry.clone();
    let settings = opened.storage.settings.clone();
    let ledger = opened.storage.transcript.service.clone();
    let store = opened.storage.transcript.store.clone();
    let order_tasks = TaskTracker::new();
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
    let activities = Rc::new(ActivityTracker::new(performance_now_ms));
    let bound = async {
        let surface = surface?;
        let routes = compose_routes([
            &surface.routes,
            &create_chat_archive_routes(
                &chats,
                &settings,
                &opened.chat_mutation_lock,
                &order_tasks,
            ),
        ])?;
        let sockets = bind_browser(
            BrowserChatServices {
                subscriptions: surface.subscriptions.clone(),
                session_state: surface.session_state.clone(),
                reload: Some(chat_reload_handler(
                    &execution,
                    ChatReloadOptions {
                        chats: chats.clone(),
                        ledger: ledger.clone(),
                        reader: surface.reader.clone(),
                        carryover: opened.carryover_archive.clone(),
                        chat_mutation_lock: opened.chat_mutation_lock.clone(),
                        unhandled_rejections,
                        clock: clock.clone(),
                    },
                )),
            },
            terminals.clone(),
        )?;
        let boards = initialize_chat_board_service(
            &workspace.to_string_lossy(),
            Some(Rc::new({
                let sockets = Rc::downgrade(&sockets);
                move |event| {
                    if let Some(sockets) = sockets.upgrade() {
                        sockets.publish("chat", &serde_json::to_vec(&event)?.into());
                    }
                    Ok(())
                }
            })),
        )
        .await?;
        let (wiring, off_permissions) = surface.wire_events(
            chats.clone(),
            &ledger,
            &execution,
            &sockets,
            activities.clone(),
        );
        if let Err(error) = wiring.wire_execution(
            &execution.coordinator,
            &execution.registry,
            execution.command_ledger.clone(),
            clock.clone(),
            mark_search_catalog_dirty.clone(),
        ) {
            off_permissions();
            boards.drain().await;
            return Err(error);
        }
        Ok((surface, sockets, wiring, off_permissions, boards, routes))
    }
    .await;
    let (surface, sockets, wiring, off_permissions, boards, routes) = match bound {
        Ok(bound) => bound,
        Err(error) => {
            execution.unsubscribe();
            artifacts.close().await;
            opened.carryover.close();
            let mut cleanup_error = None;
            record_error(
                &mut cleanup_error,
                execution.manager.dispose().await,
                logger.as_ref(),
            );
            record_error(&mut cleanup_error, ledger.close(), logger.as_ref());
            opened.metadata.close().await;
            return Err(error);
        }
    };
    let commands = CommandSurface {
        support: CommandSupport {
            chats: chats.clone(),
            adoption: execution.adoption.clone(),
            chat_mutation_lock: opened.chat_mutation_lock,
            now: Rc::new(performance_now_ms),
        },
        ledger: ledger.clone(),
        transcripts: store.clone(),
        settings: settings.clone(),
        metadata: surface.metadata.clone(),
        projector: Rc::new(CommandChatProjection {
            projector: surface.projector.clone(),
            capture_fanout: Rc::new({
                let wiring = wiring.clone();
                let ledger = ledger.clone();
                move |chat| wiring.capture_commit_fanout(&ledger, chat)
            }),
        }),
        preambles,
        boards: boards.clone(),
        handoffs: HandoffSurface {
            ownership: opened.ownership.clone(),
            compaction: opened.compaction,
            prepared: opened.carryover.prepared.clone(),
            on_committed: Rc::new({
                let wiring = Rc::downgrade(&wiring);
                move |chat| {
                    if let Some(wiring) = wiring.upgrade() {
                        let chat = parse_chat_id(&serde_json::Value::String(chat.into()))?;
                        wiring.notify_agent_handoff(&chat, mark_search_catalog_dirty.clone());
                    }
                    Ok(())
                }
            }),
        },
    };
    let execution = execution.bind_commands(commands);
    artifacts.bind_share_revocation(&chats, logger.clone());
    events.replace(Rc::downgrade(&wiring));
    let startup_tasks = TaskTracker::new();
    let handoffs = execution.handoffs.clone();
    startup_tasks.spawn_local(async move { handoffs.recover_pending_handoffs().await });
    let search = SearchSurface::start(SearchSurfaceOptions {
        workspace,
        registry: &chats,
        settings: settings.clone(),
        store,
        ledger: ledger.clone(),
        adoption: execution.adoption.clone(),
        executors: &execution.manager,
        sockets: &sockets,
        logger: Rc::new(ControllerAgentLogger(create_logger("transcript-search"))),
        activities: activities.clone(),
    })
    .await;
    search_index.replace(Rc::downgrade(&search.index));
    let fork_handoff = bind_fork_handoff(ForkHandoffOptions {
        execution: &execution,
        settings: settings.clone(),
        metadata: surface.metadata.clone(),
        ownership: opened.ownership.clone(),
        clock,
    });
    let off_archive_changes = super::archive_changes::wire_archive_changes(&settings, &sockets);
    Ok(StartedChatSurface {
        routes,
        fork_handoff,
        search_routes: search.routes(chats.clone(), surface.projector),
        settings,
        sockets,
        terminals,
        boards,
        execution,
        activities,
        chats,
        ownership: opened.ownership,
        ledger,
        carryover: opened.carryover,
        metadata: surface.metadata,
        reader: surface.reader,
        artifacts,
        wiring,
        search,
        off_permissions,
        off_archive_changes,
        order_tasks,
        startup_tasks,
        logger,
    })
}

impl StartedChatSurface {
    pub(crate) fn command_routes(&self) -> Result<RouteMap<Route>, DuplicateRoute> {
        chat_command_routes(
            &self.chats,
            &self.execution,
            self.fork_handoff.handoff.clone(),
        )
    }

    pub(crate) fn quiesce_execution(&self) -> Vec<String> {
        self.startup_tasks.close();
        self.carryover.quiesce();
        let reserved = self.execution.coordinator.begin_shutdown();
        self.execution.manager.quiesce();
        self.execution.handoffs.shutdown();
        reserved
    }

    pub(crate) fn registry(&self) -> Rc<ChatRegistry> {
        self.chats.clone()
    }

    pub(crate) fn repair_metadata(&self) {
        let wiring = self.wiring.clone();
        let logger = self.logger.clone();
        self.startup_tasks.spawn_local(async move {
            if let Err(error) = wiring.repair_chat_metadata().await {
                logger.warn(&format!("Metadata repair failed: {error}"));
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn startup_tasks(&self) -> &TaskTracker {
        &self.startup_tasks
    }

    pub(crate) async fn dispose(mut self, reserved: Vec<String>) -> ExecutorResult<()> {
        self.order_tasks.close();
        self.order_tasks.wait().await;
        (self.off_archive_changes)();
        let metadata = self.metadata.clone();
        let metadata_closed = tokio::task::spawn_local(async move { metadata.close().await });
        self.reader.close();
        let mut error = None;
        record_error(
            &mut error,
            abort_execution_on_shutdown(&self.execution, reserved, SHUTDOWN_TIMEOUT, &self.logger)
                .await,
            self.logger.as_ref(),
        );
        self.artifacts.close().await;
        self.startup_tasks.wait().await;
        self.execution.handoffs.wait_for_recovery().await;
        let drained = tokio::time::timeout(SHUTDOWN_TIMEOUT, async {
            record_error(
                &mut error,
                self.execution.coordinator.wait_for_dispatches().await,
                self.logger.as_ref(),
            );
            self.execution.coordinator.wait_for_execution_owners().await;
            self.wiring.wait_for_idle().await
        })
        .await;
        record_error(
            &mut error,
            drained.unwrap_or_else(|_| Err("server: shutdown background phases timed out".into())),
            self.logger.as_ref(),
        );
        (self.off_permissions)();
        self.execution.unsubscribe();
        self.search.close().await;
        self.carryover.close();
        record_error(
            &mut error,
            self.execution.manager.dispose().await,
            self.logger.as_ref(),
        );
        record_error(&mut error, self.ledger.close(), self.logger.as_ref());
        record_error(
            &mut error,
            metadata_closed.await.map_err(Into::into),
            self.logger.as_ref(),
        );
        record_error(
            &mut error,
            self.metadata.flush().await,
            self.logger.as_ref(),
        );
        record_error(
            &mut error,
            self.chats.flush().await.map_err(Into::into),
            self.logger.as_ref(),
        );
        error.map_or(Ok(()), Err)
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

struct ControllerAgentLogger(garcon_base::log::ScopedLogger);

type AgentLogFields = IndexMap<String, Opaque>;

impl AgentLogger for ControllerAgentLogger {
    fn debug(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.0.debug(&format_agent_log(message, fields));
    }

    fn info(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.0.info(&format_agent_log(message, fields));
    }

    fn warn(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.0.warn(&format_agent_log(message, fields));
    }

    fn error(&self, message: &str, fields: Option<&AgentLogFields>) {
        self.0.error(&format_agent_log(message, fields));
    }
}

fn format_agent_log(message: &str, fields: Option<&AgentLogFields>) -> String {
    match fields.and_then(|fields| serde_json::to_string(fields).ok()) {
        Some(fields) => format!("{message} {fields}"),
        None => message.into(),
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
}

#[async_trait(?Send)]
impl OwnershipLedger for OwnershipTranscript {
    async fn delete_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        self.ledger.close_chat(chat_id)?;
        self.store.delete_chat(chat_id)
    }
}
