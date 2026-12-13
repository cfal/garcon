use garcon_base::reference_retention::ReferenceLease;
use std::rc::Rc;

use garcon_base::domain_error::DomainError;
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    agent_integration::AgentDescriptor,
    agents::AgentExecutionPolicy,
    error_codes::ErrorCode,
    execution_defaults::{is_permission_mode_supported, is_thinking_mode_supported},
    scheduled_prompts::NewChatScheduledPromptTarget,
};
use garcon_execution::session_settings_service::validate_selection_effort;
use garcon_interface::resources::ExecutorResult;
use garcon_remote_client::directory::AgentDirectory;
use garcon_stores::{
    api_providers::{
        endpoint_resolver::{ApiProviderEndpointResolver, ModelSelectionInput},
        store::ApiProviderStore,
    },
    pull_request_reviews::errors::review_invalid,
};

pub trait ReviewRepositoryHost {
    fn validate_target(&self, target: &NewChatScheduledPromptTarget) -> ExecutorResult<()>;
    fn execution_policy(
        &self,
        target: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<AgentExecutionPolicy>;
    fn has_chat(&self, chat_id: &str) -> bool;
    fn retain_provider_references(
        &self,
        next: &[String],
        current: &[String],
    ) -> ExecutorResult<Option<ReferenceLease>>;
}

pub struct WorkspaceReviewHost {
    pub directory: Rc<AgentDirectory>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub chats: Rc<ChatRegistry>,
    pub providers: Option<Rc<ApiProviderStore>>,
}

impl ReviewRepositoryHost for WorkspaceReviewHost {
    fn validate_target(&self, target: &NewChatScheduledPromptTarget) -> ExecutorResult<()> {
        let executor = target.executor_id.as_deref();
        self.directory.require_ready(executor)?;
        let integration = self
            .directory
            .get(&target.agent_id, executor)
            .ok_or_else(|| review_invalid(format!("Unsupported agent: {}", target.agent_id)))?;
        assert_mode_selection_supported(&target.agent_id, target, &integration.descriptor)?;
        validate_selection_effort(
            &self.endpoints,
            ModelSelectionInput {
                executor_id: executor,
                agent_id: Some(&target.agent_id),
                model: &target.model,
                api_provider_id: target.api_provider_id.as_deref(),
                model_endpoint_id: target.model_endpoint_id.as_deref(),
            },
            target.thinking_mode,
        )
    }

    fn execution_policy(
        &self,
        target: &NewChatScheduledPromptTarget,
    ) -> ExecutorResult<AgentExecutionPolicy> {
        let executor = target.executor_id.as_deref();
        let integration = match self.directory.get(&target.agent_id, executor) {
            Some(integration) => integration,
            None => self.directory.require(&target.agent_id, executor)?,
        };
        Ok(if integration.literal_execution.is_some() {
            AgentExecutionPolicy::Literal
        } else {
            AgentExecutionPolicy::Conversation
        })
    }

    fn has_chat(&self, chat_id: &str) -> bool {
        self.chats.has_chat(chat_id)
    }

    fn retain_provider_references(
        &self,
        next: &[String],
        current: &[String],
    ) -> ExecutorResult<Option<ReferenceLease>> {
        self.providers.as_ref().map_or(Ok(None), |profiles| {
            Ok(profiles.retain_references(next, current).map(Some)?)
        })
    }
}

fn assert_mode_selection_supported(
    agent_id: &str,
    target: &NewChatScheduledPromptTarget,
    descriptor: &AgentDescriptor,
) -> Result<(), DomainError> {
    if !is_permission_mode_supported(
        target.permission_mode,
        &descriptor.supported_permission_modes,
    ) {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            format!(
                "Permission mode {} is not supported by {agent_id}",
                target.permission_mode.as_str()
            ),
            422,
            false,
        ));
    }
    if !is_thinking_mode_supported(target.thinking_mode, &descriptor.supported_thinking_modes) {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            format!(
                "Thinking mode {} is not supported by {agent_id}",
                target.thinking_mode.as_str()
            ),
            422,
            false,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
