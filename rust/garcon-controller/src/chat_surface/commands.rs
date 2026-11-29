use std::rc::Rc;

use garcon_base::{KeyedLock, unhandled_rejection_policy::UnhandledRejectionPolicy};
use garcon_chats::{
    carryover::transcript_store::CarryOverTranscriptStore, registry_contracts::CarryOverSegmentRef,
    store::ChatRegistry,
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
            create_chat_queue_routes, create_chat_run_routes, create_chat_start_routes,
            create_chat_steer_routes,
        },
    },
    ws::ChatReloadHandler,
};
use garcon_js::Clock;
use garcon_ledger::{
    adoption::TranscriptFrozenHistory,
    reload::{TranscriptReloadService, TranscriptReloadServiceOptions},
    service::TranscriptLedgerService,
    view_reader::{TranscriptViewAdoption, TranscriptViewReader},
};

use crate::execution::ExecutionHandles;

pub(super) fn chat_command_routes(
    chats: &Rc<ChatRegistry>,
    execution: &ExecutionHandles,
    handoffs: Rc<HandoffCommands>,
) -> Result<RouteMap<Route>, DuplicateRoute> {
    compose_routes([
        &create_chat_queue_routes(
            chats.clone(),
            execution.queries.clone(),
            execution.queue_commands.clone(),
        ),
        &create_chat_run_routes(chats.clone(), execution.session_commands.clone(), handoffs),
        &create_agent_turn_receipt_routes(execution.command_ledger.clone()),
        &create_chat_steer_routes(
            chats.clone(),
            execution.steer_commands.clone(),
            execution.queries.clone(),
        ),
        &create_chat_start_routes(execution.start_commands.clone()),
    ])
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
