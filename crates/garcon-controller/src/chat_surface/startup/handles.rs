use garcon_base::reference_retention::RetainReferences;
use garcon_chats::chat_tag_mutation_service::ChatTagMutationService;
use garcon_execution::{
    agent_registry::AgentRegistry, catalog_service::AgentCatalogService,
    scheduled_prompts::registered_commands::RegisteredScheduledPromptCommands,
    title_generator::TitleGenerator,
};
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};
use garcon_stores::api_providers::endpoint_resolver::ApiProviderEndpointResolver;

use super::*;

impl StartedChatSurface {
    pub(crate) fn executors(&self) -> &Rc<ExecutorManager> {
        &self.execution.runtime.manager
    }

    pub(crate) fn agent_directory(&self) -> &Rc<AgentDirectory> {
        &self.execution.runtime.directory
    }

    pub(crate) fn agent_catalog(&self) -> &Rc<AgentCatalogService> {
        &self.execution.runtime.catalog
    }

    pub(crate) fn agent_registry(&self) -> &Rc<AgentRegistry> {
        &self.execution.runtime.registry
    }

    pub(crate) fn model_endpoints(&self) -> &Rc<ApiProviderEndpointResolver> {
        &self.execution.runtime.endpoints
    }

    pub(crate) fn title_generator(&self) -> &Rc<TitleGenerator> {
        &self.execution.runtime.title_generator
    }

    pub(crate) fn transcript_ledger(&self) -> &Rc<TranscriptLedgerService> {
        &self.ledger
    }

    pub(crate) fn retain_executor_references(&self) -> &RetainReferences {
        &self.execution.runtime.retain_executor_references
    }

    pub(crate) fn chat_metadata(&self) -> &Rc<MetadataIndex> {
        &self.execution.start_commands.metadata
    }

    pub(crate) fn chat_tags(&self) -> &Rc<ChatTagMutationService> {
        &self.execution.chat_tags
    }

    pub(crate) fn scheduled_prompt_commands(&self) -> Rc<RegisteredScheduledPromptCommands> {
        RegisteredScheduledPromptCommands::new(
            self.execution.start_commands.clone(),
            self.execution.queue_commands.clone(),
            self.execution.session_commands.clone(),
        )
    }

    pub(crate) fn quiesce_on_drop(&self) {
        self.script_permissions.close();
        self.http_workspace_writes.close();
        self.execution.runtime.manager.quiesce();
        self.execution.handoffs.shutdown();
        self.artifacts.close_without_draining();
    }
}
