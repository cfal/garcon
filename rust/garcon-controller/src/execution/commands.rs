use std::rc::Rc;

use async_trait::async_trait;
use garcon_base::reference_retention::RetainReferences;
use garcon_base::{log::create_logger, subscription::Subscription};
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
    catalog_service::AgentCatalogService,
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_chat_projection::CommandChatProjection,
    command_ledger::CommandLedger,
    command_support::CommandSupport,
    directory::AgentDirectory,
    executor_manager::ExecutorManager,
    preamble_selection::StoredPreambleSelection,
    queue_commands::QueueCommands,
    runtime_router::RegisteredTurnRunner,
    session_commands::SessionCommands,
    session_settings_service::AgentSessionSettingsService,
    start_commands::StartCommands,
    steer_commands::{SteerCommandOptions, SteerCommands},
    title_generator::TitleGenerator,
    types::{ChatExecutionQueries, ExecutionOperationResult},
};
use garcon_ledger::{service::TranscriptLedgerService, store::TranscriptLedgerStore};
use garcon_stores::{
    api_providers::endpoint_resolver::ApiProviderEndpointResolver,
    chat_boards::{service::ChatBoardService, store::CatalogRevisionLease},
    settings::SettingsStore,
};

use super::{ExecutionAdoption, ExecutionRuntimeHandles};

/// The one set of live command services used by the controller routes.
pub struct ExecutionHandles {
    pub manager: Rc<ExecutorManager>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub registry: Rc<AgentRegistry>,
    pub queries: Rc<dyn ChatExecutionQueries>,
    pub adoption: Rc<ExecutionAdoption>,
    pub retain_executor_references: RetainReferences,
    pub coordinator: Rc<ChatExecutionCoordinator>,
    pub command_ledger: Rc<CommandLedger>,
    pub turn_runner: Rc<RegisteredTurnRunner>,
    pub title_generator: Rc<TitleGenerator>,
    pub session_settings: Rc<AgentSessionSettingsService>,
    subscriptions: Vec<Subscription>,
    pub session_commands: Rc<SessionCommands>,
    pub queue_commands: Rc<QueueCommands>,
    pub steer_commands: Rc<SteerCommands>,
    pub start_commands: Rc<StartCommands>,
    pub chat_tags: Rc<ChatTagMutationService>,
    pub handoffs: Rc<AgentHandoffService>,
    pub command_chat_projection: Rc<CommandChatProjection>,
}

impl ExecutionHandles {
    pub fn unsubscribe(&mut self) {
        super::unsubscribe_all(&mut self.subscriptions);
    }
}

pub(crate) struct CommandSurface {
    pub support: CommandSupport,
    pub ledger: Rc<TranscriptLedgerService>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub projector: Rc<CommandChatProjection>,
    pub preambles: Rc<StoredPreambleSelection>,
    pub boards: Rc<ChatBoardService>,
    pub handoffs: HandoffSurface,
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
            ownership: surface.handoffs.ownership,
            ledger: surface.ledger.clone(),
            store: surface.transcripts.clone(),
            carryover: surface.handoffs.compaction,
            prepared: surface.handoffs.prepared,
            runtime: Rc::new(HandoffRuntime {
                registry: self.registry.clone(),
                on_committed: surface.handoffs.on_committed,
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
            transcripts: surface.transcripts.clone(),
            tags: chat_tags.clone(),
            new_id: new_id.clone(),
        });
        let queue_commands = Rc::new(QueueCommands {
            support: surface.support.clone(),
            queue: self.coordinator.clone(),
            ledger: self.command_ledger.clone(),
            directory: self.directory.clone(),
            new_id: new_id.clone(),
        });
        let steer_commands = SteerCommands::new(SteerCommandOptions {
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
            transcript_store: surface.transcripts,
            transcript_service: surface.ledger,
            settings: surface.settings,
            metadata: surface.metadata,
            projector: surface.projector.clone(),
            manager: self.manager.clone(),
            directory: self.directory.clone(),
            catalog: self.catalog.clone(),
            session_settings: self.session_settings.clone(),
            runner: self.turn_runner.clone(),
            preambles: surface.preambles,
            title_generator: self.title_generator.clone(),
            logger: Rc::new(create_logger("commands:start")),
            new_id,
        });
        let Self {
            manager,
            directory,
            catalog,
            endpoints,
            registry,
            queries,
            adoption,
            retain_executor_references,
            coordinator,
            command_ledger,
            turn_runner,
            title_generator,
            session_settings,
            subscriptions,
        } = self;
        ExecutionHandles {
            manager,
            directory,
            catalog,
            endpoints,
            registry,
            queries,
            adoption,
            retain_executor_references,
            coordinator,
            command_ledger,
            turn_runner,
            title_generator,
            session_settings,
            subscriptions,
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
}

#[async_trait(?Send)]
impl HandoffRuntimePorts for HandoffRuntime {
    async fn reopen_producer(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.registry.runtime_sessions().reopen_producer(chat_id)
    }

    async fn on_committed(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        (self.on_committed)(chat_id)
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
        self.0.confirm_archive_state(chat).await
    }
}
