use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    carryover::{compaction::CarryOverCompaction, prepared_store::PreparedCarryoverStore},
    chat_tag_mutation_service::{
        ChatTagMutationService, TagArchiveState, TagBoardCatalog, TagCatalogLease,
    },
    metadata_store::MetadataIndex,
};
use garcon_contract::chat_boards::ChatBoardCatalog;
use garcon_execution::{
    agent_handoff_service::{AgentHandoffOptions, AgentHandoffService, HandoffRuntimePorts},
    agent_handoff_target::AgentHandoffTargetResolver,
    agent_registry::AgentRegistry,
    command_chat_projection::CommandChatProjection,
    command_support::CommandSupport,
    preamble_selection::StoredPreambleSelection,
    queue_commands::QueueCommands,
    queued_handoffs::QueuedHandoffs,
    session_commands::ChatDeletionGuard,
    session_commands::SessionCommands,
    start_commands::{RemoveFailedStart, StartCommands},
    steer_commands::{SteerCommandOptions, SteerCommands},
    types::ExecutionOperationResult,
};
use garcon_ledger::{service::TranscriptLedgerService, store::TranscriptLedgerStore};
use garcon_stores::{
    chat_boards::{service::ChatBoardService, store::CatalogRevisionLease},
    settings::SettingsStore,
};
use tokio_util::sync::CancellationToken;

use super::ExecutionRuntimeHandles;

pub struct ExecutionHandles {
    pub runtime: ExecutionRuntimeHandles,
    pub session_commands: Rc<SessionCommands>,
    pub queue_commands: Rc<QueueCommands>,
    pub steer_commands: Rc<SteerCommands>,
    pub start_commands: Rc<StartCommands>,
    pub chat_tags: Rc<ChatTagMutationService>,
    pub handoffs: Rc<AgentHandoffService>,
    pub command_chat_projection: Rc<CommandChatProjection>,
}

pub(crate) struct CommandSurface {
    pub support: CommandSupport,
    pub ledger: Rc<TranscriptLedgerService>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub projector: Rc<CommandChatProjection>,
    pub remove_failed_start: Rc<RemoveFailedStart>,
    pub preambles: Rc<StoredPreambleSelection>,
    pub boards: Rc<ChatBoardService>,
    pub handoffs: HandoffSurface,
    pub deletion_guard: Rc<ChatDeletionGuard>,
}

type NotifyHandoff = dyn Fn(&str) -> ExecutionOperationResult<()>;

pub(crate) struct HandoffSurface {
    pub ownership: Rc<AgentOwnershipJournal>,
    pub compaction: Rc<dyn CarryOverCompaction>,
    pub prepared: Rc<PreparedCarryoverStore>,
    pub on_committed: Rc<NotifyHandoff>,
}

impl ExecutionRuntimeHandles {
    pub(crate) fn bind_commands(self, surface: CommandSurface) -> ExecutionHandles {
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
        let handoffs = AgentHandoffService::new(AgentHandoffOptions {
            chat_mutation_lock: surface.support.chat_mutation_lock.clone(),
            registry: surface.support.chats.clone(),
            resolver: AgentHandoffTargetResolver::new(
                self.directory.clone(),
                Rc::new({
                    let manager = self.manager.clone();
                    move |project, executor, options| {
                        let manager = manager.clone();
                        Box::pin(async move {
                            manager
                                .inspect_project(project, Some(&executor), Some(options))
                                .await
                        })
                    }
                }),
                self.endpoints.clone(),
                self.catalog.clone(),
            ),
            ownership: surface.handoffs.ownership.clone(),
            ledger: surface.ledger.clone(),
            store: surface.transcripts.clone(),
            carryover: surface.handoffs.compaction,
            prepared: surface.handoffs.prepared,
            runtime: Rc::new(HandoffRuntime {
                registry: self.registry.clone(),
                on_committed: surface.handoffs.on_committed,
                coordinator: Rc::downgrade(&self.coordinator),
            }),
            new_ownership_epoch: None,
        });
        let chat_tags = ChatTagMutationService::new(
            surface.support.chats.clone(),
            surface.support.chat_mutation_lock.clone(),
            Rc::new(BoardCatalog(surface.boards)),
            Rc::new(ArchiveState(surface.settings.clone())),
        );
        let session_commands = Rc::new(SessionCommands {
            support: surface.support.clone(),
            queue: self.coordinator.clone(),
            ledger: self.command_ledger.clone(),
            directory: self.directory.clone(),
            catalog: self.catalog.clone(),
            endpoints: self.endpoints.clone(),
            transcripts: surface.transcripts.clone(),
            tags: chat_tags.clone(),
            new_id: new_id.clone(),
            ownership_transfer_pending: Rc::new({
                let ownership = surface.handoffs.ownership.clone();
                move |chat_id| ownership.has_pending(chat_id)
            }),
            deletion_guard: surface.deletion_guard.clone(),
        });
        let queued_handoffs = Rc::new(QueuedHandoffs::new(
            surface.support.clone(),
            handoffs.clone(),
            self.manager.clone(),
            self.directory.clone(),
            self.catalog.clone(),
        ));
        self.coordinator
            .bind_queued_handoffs(queued_handoffs.clone());
        let queue_commands = Rc::new(QueueCommands {
            handoffs: Some(queued_handoffs),
            support: surface.support.clone(),
            queue: self.coordinator.clone(),
            ledger: self.command_ledger.clone(),
            directory: self.directory.clone(),
            new_id: new_id.clone(),
        });
        let steer_commands = SteerCommands::new(SteerCommandOptions {
            ownership_transfer_pending: session_commands.ownership_transfer_pending.clone(),
            support: surface.support.clone(),
            queue: self.coordinator.clone(),
            ledger: self.command_ledger.clone(),
            directory: self.directory.clone(),
            transcripts: surface.transcripts.clone(),
            file_mentions: self.manager.clone(),
            logger: Rc::new(create_logger("commands:steer")),
            new_id: new_id.clone(),
        });
        let start_commands = Rc::new(StartCommands {
            support: surface.support,
            queue: self.coordinator.clone(),
            ledger: self.command_ledger.clone(),
            ownership: surface.handoffs.ownership,
            transcript_store: surface.transcripts,
            transcript_service: surface.ledger,
            settings: surface.settings,
            metadata: surface.metadata,
            projector: surface.projector.clone(),
            remove_failed_start: surface.remove_failed_start,
            manager: self.manager.clone(),
            directory: self.directory.clone(),
            catalog: self.catalog.clone(),
            session_settings: self.session_settings.clone(),
            runner: self.turn_runner.clone(),
            preambles: surface.preambles,
            title_generator: self.title_generator.clone(),
            title_shutdown: CancellationToken::new(),
            logger: Rc::new(create_logger("commands:start")),
            new_id,
        });
        ExecutionHandles {
            runtime: self,
            session_commands,
            queue_commands,
            steer_commands,
            start_commands,
            chat_tags,
            handoffs,
            command_chat_projection: surface.projector,
        }
    }
}

struct BoardCatalog(Rc<ChatBoardService>);
struct BoardLease<'a>(CatalogRevisionLease<'a>);
struct ArchiveState(Rc<SettingsStore>);

struct HandoffRuntime {
    registry: Rc<AgentRegistry>,
    on_committed: Rc<NotifyHandoff>,
    coordinator:
        std::rc::Weak<garcon_execution::chat_execution_coordinator::ChatExecutionCoordinator>,
}

#[async_trait(?Send)]
impl HandoffRuntimePorts for HandoffRuntime {
    async fn reopen_producer(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.registry.runtime_sessions().producer(chat_id)?;
        Ok(())
    }

    async fn on_committed(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        let notified = (self.on_committed)(chat_id);
        if let Some(coordinator) = self.coordinator.upgrade() {
            coordinator.resume_queued_handoff_after_recovery(chat_id)?;
        }
        notified
    }
}

impl TagCatalogLease for BoardLease<'_> {
    fn catalog(&self) -> &ChatBoardCatalog {
        self.0.catalog()
    }
}

#[async_trait(?Send)]
impl TagBoardCatalog for BoardCatalog {
    async fn acquire_revision(
        &self,
        expected: u64,
    ) -> ExecutionOperationResult<Box<dyn TagCatalogLease + '_>> {
        Ok(Box::new(BoardLease(
            self.0.acquire_revision(expected).await?,
        )))
    }
}

#[async_trait(?Send)]
impl TagArchiveState for ArchiveState {
    async fn confirm_archive_state(&self, chat: &str) -> ExecutionOperationResult<bool> {
        Ok(self.0.confirm_archive_state(chat).await?)
    }
}
