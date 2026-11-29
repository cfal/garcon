use std::{ops::Deref, rc::Rc};

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_chats::{
    chat_list_projector::ChatListProjector,
    chat_tag_mutation_service::{
        ChatTagMutationService, TagArchiveState, TagBoardCatalog, TagCatalogLease,
    },
    metadata_store::MetadataIndex,
};
use garcon_contract::chat_boards::ChatBoardCatalog;
use garcon_execution::{
    command_support::CommandSupport,
    preamble_selection::StoredPreambleSelection,
    queue_commands::QueueCommands,
    session_commands::SessionCommands,
    start_commands::StartCommands,
    steer_commands::{SteerCommandOptions, SteerCommands},
    types::ExecutionOperationResult,
};
use garcon_ledger::{service::TranscriptLedgerService, store::TranscriptLedgerStore};
use garcon_stores::{
    chat_boards::{service::ChatBoardService, store::CatalogRevisionLease},
    settings::SettingsStore,
};

use super::ExecutionRuntimeHandles;

/// The one set of live command services used by the controller routes.
pub struct ExecutionHandles {
    runtime: ExecutionRuntimeHandles,
    pub session_commands: Rc<SessionCommands>,
    pub queue_commands: Rc<QueueCommands>,
    pub steer_commands: Rc<SteerCommands>,
    pub start_commands: Rc<StartCommands>,
    pub chat_tags: Rc<ChatTagMutationService>,
}

impl Deref for ExecutionHandles {
    type Target = ExecutionRuntimeHandles;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

impl ExecutionHandles {
    pub fn unsubscribe(&mut self) {
        self.runtime.unsubscribe();
    }
}

pub(crate) struct CommandSurface {
    pub support: CommandSupport,
    pub ledger: Rc<TranscriptLedgerService>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub projector: Rc<ChatListProjector>,
    pub preambles: Rc<StoredPreambleSelection>,
    pub boards: Rc<ChatBoardService>,
}

impl ExecutionRuntimeHandles {
    pub(crate) fn bind_commands(self, surface: CommandSurface) -> ExecutionHandles {
        let new_id: Rc<dyn Fn() -> String> = Rc::new(|| uuid::Uuid::new_v4().to_string());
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
            projector: surface.projector,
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
        ExecutionHandles {
            runtime: self,
            session_commands,
            queue_commands,
            steer_commands,
            start_commands,
            chat_tags,
        }
    }
}

struct BoardCatalog(Rc<ChatBoardService>);
struct BoardLease<'a>(CatalogRevisionLease<'a>);
struct ArchiveState(Rc<SettingsStore>);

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
