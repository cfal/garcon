use std::rc::Rc;

use garcon_base::reference_retention::ReferenceWrites;
use garcon_chats::{agent_ownership_journal::AgentOwnershipJournal, metadata_store::MetadataIndex};
use garcon_execution::{
    fork_chat::ForkChatService, fork_commands::ForkCommands, handoff_commands::HandoffCommands,
    runtime_router::ScopedForkSessions, self_handoff_commands::SelfHandoffCommands,
};
use garcon_http::routes::chat_commands::ForkHandoffRoutes;
use garcon_js::Clock;
use garcon_stores::settings::SettingsStore;

use crate::execution::ExecutionHandles;

pub(super) struct ForkHandoffOptions<'a> {
    pub execution: &'a ExecutionHandles,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub clock: Rc<dyn Clock>,
    pub checkpoint_chats: Rc<ReferenceWrites>,
}

pub(super) fn bind_fork_handoff(opts: ForkHandoffOptions<'_>) -> ForkHandoffRoutes {
    let session = opts.execution.session_commands.clone();
    let handoffs = opts.execution.handoffs.clone();
    let projector = opts.execution.command_chat_projection.clone();
    let fork = Rc::new(ForkCommands {
        session: session.clone(),
        projector: projector.clone(),
        project_inspector: opts.execution.runtime.manager.clone(),
        checkpoint_chats: opts.checkpoint_chats,
        retain_executor_references: opts.execution.runtime.retain_executor_references.clone(),
        current_native_point: Rc::new({
            let registry = opts.execution.runtime.registry.clone();
            move |chat| registry.runtime_sessions().native_checkpoint(chat)
        }),
        fork: Rc::new(ForkChatService {
            registry: session.support.chats.clone(),
            settings: opts.settings.clone(),
            metadata: opts.metadata.clone(),
            ledger: session.transcripts.clone(),
            ownership: opts.ownership.clone(),
            sessions: Rc::new(ScopedForkSessions {
                directory: opts.execution.runtime.directory.clone(),
                endpoints: opts.execution.runtime.endpoints.clone(),
                clock: opts.clock.clone(),
            }),
            clock: opts.clock,
            new_ownership_epoch: None,
        }),
    });
    let continuation = Rc::new(SelfHandoffCommands {
        session: session.clone(),
        handoffs: handoffs.clone(),
        ownership: opts.ownership,
        settings: opts.settings,
        metadata: opts.metadata,
        projector: projector.clone(),
        new_ownership_epoch: None,
    });
    let handoff = Rc::new(HandoffCommands {
        session,
        coordinator: opts.execution.runtime.coordinator.clone(),
        service: handoffs,
        projector,
    });
    ForkHandoffRoutes {
        fork,
        continuation,
        handoff,
    }
}
