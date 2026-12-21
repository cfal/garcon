use garcon_stores::api_providers::access::ApiProviderAccess;

use super::super::ChatReadSurface;
use super::*;
use crate::execution::ExecutionRuntimeHandles;
use crate::fault_points::START_FOUNDATION;

pub(super) async fn start_foundation(
    config: Rc<ExecutorConfigStore>,
    provider_access: Rc<ApiProviderAccess>,
    local: Option<LocalExecutor>,
    workspace: &Path,
) -> ExecutorResult<ExecutionFoundation> {
    if test_fault::reach(START_FOUNDATION, workspace).await == test_fault::Reached::Fail {
        return Err("Injected execution foundation failure".into());
    }
    ExecutionFoundation::start(ExecutionStartup {
        executor_config: config,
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
    .await
}

pub(super) async fn unwind_failed_execution(
    foundation: &ExecutionFoundation,
    artifacts: &TranscriptArtifactRoutes,
    opened: &OpenedChatStores,
    workspace: &Path,
    logger: &dyn Logger,
) {
    drain_startup_ownership(&opened.ownership, logger).await;
    foundation.dispose_after_failed_start().await;
    artifacts.close().await;
    opened.carryover.close();
    close_startup_metadata(&opened.metadata, workspace).await;
}

pub(super) struct ReadSurfaceBinding<'a> {
    pub workspace: &'a Path,
    pub chats: &'a Rc<ChatRegistry>,
    pub settings: &'a Rc<SettingsStore>,
    pub ledger: &'a Rc<TranscriptLedgerService>,
    pub metadata: &'a Rc<MetadataIndex>,
    pub adoption: &'a Rc<ExecutionAdoption>,
    pub chat_mutation_lock: &'a Rc<KeyedLock>,
    pub execution: &'a ExecutionRuntimeHandles,
    pub order_tasks: &'a TaskTracker,
    pub cancel_order_lock_waits: &'a CancellationToken,
    pub detached_failures: &'a Rc<DetachedFailures>,
    pub terminals: &'a Rc<TerminalController>,
    pub browser: &'a Rc<BrowserHub>,
    pub mark_search_catalog_dirty: &'a Rc<dyn Fn(&str)>,
    pub clock: &'a Rc<dyn Clock>,
    pub activities: &'a Rc<ActivityTracker>,
    pub ownership: &'a Rc<AgentOwnershipJournal>,
}

pub(super) struct BoundReadSurface {
    pub surface: ChatReadSurface,
    pub sockets: Rc<BrowserSockets>,
    pub wiring: Rc<ServerEventWiring>,
    pub event_subscriptions: [Subscription; 2],
    pub boards: Rc<ChatBoardService>,
    pub routes: RouteMap<Route>,
    pub reload: Rc<garcon_http::ws::ChatReloadHandler>,
}

pub(super) async fn bind_read_surface(
    surface: ExecutorResult<ChatReadSurface>,
    bind_browser: Box<BindBrowser>,
    binding: ReadSurfaceBinding<'_>,
) -> ExecutorResult<BoundReadSurface> {
    let ReadSurfaceBinding {
        workspace,
        chats,
        settings,
        ledger,
        metadata,
        adoption,
        chat_mutation_lock,
        execution,
        order_tasks,
        cancel_order_lock_waits,
        detached_failures,
        terminals,
        browser,
        mark_search_catalog_dirty,
        clock,
        activities,
        ownership,
    } = binding;
    let surface = surface?;
    let routes = compose_routes([
        &surface.routes,
        &Rc::new(ChatOrderRoutes {
            registry: chats.clone(),
            settings: settings.clone(),
            metadata: metadata.clone(),
            chat_mutation_lock: chat_mutation_lock.clone(),
            pending: order_tasks.clone(),
            cancel_lock_waits: cancel_order_lock_waits.clone(),
        })
        .routes(),
        &create_chat_read_routes(chats, clock.clone()),
    ])?;
    let reload = chat_reload_handler(ChatReloadOptions {
        chats: chats.clone(),
        ledger: ledger.clone(),
        reader: surface.reader.clone(),
        adoption: adoption.clone(),
        directory: execution.directory.clone(),
        registry: execution.registry.clone(),
        coordinator: execution.coordinator.clone(),
        chat_mutation_lock: chat_mutation_lock.clone(),
        detached_failures: detached_failures.clone(),
        clock: clock.clone(),
        ownership: ownership.clone(),
    });
    let sockets = bind_browser(
        BrowserChatServices {
            subscriptions: surface.subscriptions.clone(),
            session_state: surface.session_state.clone(),
            reload: Some(reload.clone()),
        },
        terminals.clone(),
        browser.clone(),
    )?;
    browser.bind_broadcast(Rc::new({
        let sockets = Rc::downgrade(&sockets);
        move |payload| {
            if let Some(sockets) = sockets.upgrade() {
                sockets.publish(BROWSER_TOPIC, payload);
            }
        }
    }));
    let boards = initialize_chat_board_service(
        workspace,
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
        ledger,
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
    Ok(BoundReadSurface {
        surface,
        sockets,
        wiring,
        event_subscriptions: [execution_events, transcript_events],
        boards,
        routes,
        reload,
    })
}

pub(super) struct FailedBindingCleanup<'a> {
    pub ownership: &'a AgentOwnershipJournal,
    pub artifacts: &'a TranscriptArtifactRoutes,
    pub carryover: &'a CarryoverLifecycle,
    pub metadata: &'a MetadataIndex,
    pub workspace: &'a Path,
    pub logger: &'a dyn Logger,
}

pub(super) async fn unwind_failed_binding(
    execution: &mut ExecutionRuntimeHandles,
    cleanup: FailedBindingCleanup<'_>,
) {
    let FailedBindingCleanup {
        ownership,
        artifacts,
        carryover,
        metadata,
        workspace,
        logger,
    } = cleanup;
    execution.unsubscribe();
    if tokio::time::timeout(SHUTDOWN_TIMEOUT, execution.drain_availability())
        .await
        .is_err()
    {
        logger.warn("server: startup executor availability cleanup timed out");
    }
    drain_startup_ownership(ownership, logger).await;
    artifacts.close().await;
    carryover.close();
    let mut cleanup_error = None;
    record_error(
        &mut cleanup_error,
        execution.manager.dispose().await,
        logger,
    );
    close_startup_metadata(metadata, workspace).await;
}

pub(super) fn observe_surface_events(
    events: &Rc<ChatSurfaceEvents>,
    wiring: &Rc<ServerEventWiring>,
    clock: Rc<dyn Clock>,
    mark_search_catalog_dirty: Rc<dyn Fn(&str)>,
) -> Subscription {
    events.observe({
        let wiring = Rc::downgrade(wiring);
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
    })
}
