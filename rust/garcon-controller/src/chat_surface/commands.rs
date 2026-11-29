use std::rc::Rc;

use garcon_base::{KeyedLock, unhandled_rejection_policy::UnhandledRejectionPolicy};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    carryover::transcript_store::CarryOverTranscriptStore,
    chat_transient_feed::ChatTransientFeedStore,
    last_selected_chat_state::InMemoryLastSelectedChatState,
    registry_contracts::CarryOverSegmentRef, store::ChatRegistry,
};
use garcon_execution::{
    agent_registry::AgentRegistry,
    chat_execution_coordinator::ChatExecutionCoordinator,
    directory::AgentDirectory,
    handoff_commands::HandoffCommands,
    transcript_mutation::{TranscriptMutationCoordinator, TranscriptMutationRegistry},
};
use garcon_http::{
    compose_routes::{DuplicateRoute, RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        agent_turn_receipt::create_agent_turn_receipt_routes,
        chat_commands::{
            create_chat_clear_routes, create_chat_command_read_routes, create_chat_compact_routes,
            create_chat_delete_routes, create_chat_permission_routes, create_chat_queue_routes,
            create_chat_run_routes, create_chat_settings_routes, create_chat_start_routes,
            create_chat_steer_routes, create_chat_stop_routes,
        },
    },
    ws::ChatReloadHandler,
};
use garcon_js::Clock;
use garcon_ledger::{
    adoption::TranscriptFrozenHistory,
    clear::{TranscriptClearOptions, TranscriptClearService},
    reload::{TranscriptReloadService, TranscriptReloadServiceOptions},
    service::TranscriptLedgerService,
    view_reader::{TranscriptViewAdoption, TranscriptViewReader},
};
use garcon_stores::settings::SettingsStore;

use crate::execution::ExecutionHandles;

pub(super) struct ChatControlServices<'a> {
    pub ownership: &'a Rc<AgentOwnershipJournal>,
    pub settings: &'a Rc<SettingsStore>,
    pub feeds: &'a Rc<ChatTransientFeedStore>,
    pub last_selected: &'a Rc<InMemoryLastSelectedChatState>,
    pub clear: &'a Rc<TranscriptClearService>,
}

pub(super) fn chat_command_routes(
    chats: &Rc<ChatRegistry>,
    execution: &ExecutionHandles,
    handoffs: Rc<HandoffCommands>,
    controls: ChatControlServices<'_>,
) -> Result<RouteMap<Route>, DuplicateRoute> {
    let cancel_handoff: Rc<dyn Fn(&str)> = Rc::new({
        let handoffs = execution.handoffs.clone();
        move |chat| handoffs.cancel_preparation(chat)
    });
    compose_routes([
        &create_chat_queue_routes(
            chats.clone(),
            execution.runtime.queries.clone(),
            execution.queue_commands.clone(),
        ),
        &create_chat_run_routes(chats.clone(), execution.session_commands.clone(), handoffs),
        &create_agent_turn_receipt_routes(execution.runtime.command_ledger.clone()),
        &create_chat_steer_routes(
            chats.clone(),
            execution.steer_commands.clone(),
            execution.runtime.queries.clone(),
        ),
        &create_chat_start_routes(execution.start_commands.clone()),
        &create_chat_command_read_routes(
            chats.clone(),
            execution.runtime.registry.clone(),
            execution.runtime.directory.clone(),
            execution.runtime.manager.clone(),
        ),
        &create_chat_stop_routes(
            chats.clone(),
            execution.session_commands.clone(),
            cancel_handoff.clone(),
        ),
        &create_chat_permission_routes(
            execution.session_commands.clone(),
            execution.runtime.registry.clone(),
            controls.feeds.clone(),
        ),
        &create_chat_compact_routes(
            execution.session_commands.clone(),
            execution.runtime.registry.clone(),
            execution.runtime.turn_runner.clone(),
        ),
        &create_chat_delete_routes(
            execution.session_commands.clone(),
            controls.ownership.clone(),
            controls.settings.clone(),
            controls.last_selected.clone(),
            cancel_handoff,
        ),
        &create_chat_settings_routes(
            chats.clone(),
            execution.runtime.session_settings.clone(),
            execution.session_commands.clone(),
            execution.runtime.registry.clone(),
            execution.runtime.manager.clone(),
        ),
        &create_chat_clear_routes(controls.clear.clone()),
    ])
}

pub(super) fn chat_clear_service(
    execution: &ExecutionHandles,
    ledger: Rc<TranscriptLedgerService>,
    ownership: Rc<AgentOwnershipJournal>,
    unhandled_rejections: Rc<UnhandledRejectionPolicy>,
) -> Rc<TranscriptClearService> {
    let support = &execution.session_commands.support;
    Rc::new(TranscriptClearService::new(TranscriptClearOptions {
        ledger,
        adoption: execution.runtime.adoption.clone(),
        registry: Rc::new(TranscriptMutationRegistry::new(support.chats.clone())),
        ownership_transfer_pending: Rc::new(move |chat| ownership.has_pending(chat)),
        supports_literal_execution: Rc::new({
            let directory = execution.runtime.directory.clone();
            move |agent, executor| {
                directory
                    .get(agent, executor)
                    .is_some_and(|integration| integration.literal_execution.is_some())
            }
        }),
        execution: Rc::new(TranscriptMutationCoordinator::new(
            execution.runtime.coordinator.clone(),
        )),
        reopen_producer: Rc::new({
            let registry = execution.runtime.registry.clone();
            move |chat| registry.reopen_transcript_producer(chat)
        }),
        chat_mutation_lock: support.chat_mutation_lock.clone(),
        unhandled_rejections,
    }))
}

pub(super) struct ChatReloadOptions {
    pub chats: Rc<ChatRegistry>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub reader: Rc<TranscriptViewReader>,
    pub carryover: Rc<CarryOverTranscriptStore>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub directory: Rc<AgentDirectory>,
    pub registry: Rc<AgentRegistry>,
    pub coordinator: Rc<ChatExecutionCoordinator>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub unhandled_rejections: Rc<UnhandledRejectionPolicy>,
    pub clock: Rc<dyn Clock>,
}

pub(super) fn chat_reload_handler(options: ChatReloadOptions) -> Rc<ChatReloadHandler> {
    let reload =
        TranscriptReloadService::<Vec<CarryOverSegmentRef>>::new(TranscriptReloadServiceOptions {
            ledger: options.ledger,
            adoption: options.adoption,
            registry: Rc::new(TranscriptMutationRegistry::new(options.chats.clone())),
            integrations: options.directory,
            execution: Rc::new(TranscriptMutationCoordinator::new(options.coordinator)),
            reopen_producer: Rc::new(move |chat| options.registry.reopen_transcript_producer(chat)),
            carryover_revision: Rc::new(move |segments, quarantine| {
                TranscriptFrozenHistory::revision(options.carryover.as_ref(), segments, quarantine)
            }),
            chat_mutation_lock: options.chat_mutation_lock,
            unhandled_rejections: options.unhandled_rejections,
            clock: Some(options.clock),
        });
    Rc::new(ChatReloadHandler::new(
        options.chats,
        Rc::new(reload),
        options.reader,
    ))
}
