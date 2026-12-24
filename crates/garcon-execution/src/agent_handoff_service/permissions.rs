use super::*;
use crate::selection_snapshot::{
    SelectionDestination, SelectionSnapshot, from_chat, from_owner, from_resolved, validate_mode,
};
use garcon_contract::chat_command_contracts::AgentHandoffTarget;
use garcon_interface::domain_error::AssertAuthority;

fn stale() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "The handoff permissions or destination changed.",
        409,
        false,
    )
}

pub(crate) struct GuardedHandoff {
    pub authority: AssertAuthority,
    pub selection: SelectionSnapshot,
}

impl AgentHandoffService {
    pub(crate) fn selection_destination(
        &self,
        chat: &ChatRegistryEntry,
        owner: &AgentHandoffTarget,
    ) -> ExecutionOperationResult<SelectionDestination> {
        self.with_revision(from_owner(chat, owner, None))
    }

    pub(crate) fn selection_source(
        &self,
        chat: &ChatRegistryEntry,
        predecessor: Option<&AgentHandoffTarget>,
    ) -> SelectionDestination {
        let mut source = match predecessor {
            Some(owner) => from_owner(chat, owner, None),
            None => from_chat(chat, None),
        };
        source.provider_revision = source.api_provider_id.as_deref().and_then(|id| {
            self.deps
                .resolver
                .endpoint_resolver
                .stored_provider_revision(id)
        });
        source
    }

    fn with_revision(
        &self,
        mut destination: SelectionDestination,
    ) -> ExecutionOperationResult<SelectionDestination> {
        let selection =
            self.deps
                .resolver
                .endpoint_resolver
                .resolve_selection(ModelSelectionInput {
                    executor_id: Some(&destination.executor_id),
                    agent_id: Some(&destination.agent_id),
                    model: &destination.model,
                    api_provider_id: destination.api_provider_id.as_deref(),
                    model_endpoint_id: destination.model_endpoint_id.as_deref(),
                })?;
        if selection.protocol != destination.model_protocol
            || selection.model != destination.model
            || selection.api_provider_id != destination.api_provider_id
            || selection.endpoint_id != destination.model_endpoint_id
        {
            return Err(stale().into());
        }
        destination.provider_revision = selection
            .endpoint
            .and_then(|endpoint| endpoint.credential)
            .map(|credential| credential.revision);
        Ok(destination)
    }

    pub(crate) fn snapshot_handoff(
        self: &Rc<Self>,
        chat: &ChatId,
        source: &ChatRegistryEntry,
        target: &ResolvedAgentHandoffTarget,
        request: &str,
    ) -> ExecutionOperationResult<GuardedHandoff> {
        let selection = SelectionSnapshot {
            chat_id: chat.to_string(),
            request_id: Some(request.to_owned()),
            agent_ownership_epoch: source.agent_ownership_epoch.clone(),
            source: self.selection_source(source, None),
            target: self.with_revision(from_resolved(source, target, None))?,
        };
        let current = self.deps.registry.get_chat(chat).ok_or_else(stale)?;
        if current.agent_ownership_epoch != selection.agent_ownership_epoch
            || self.selection_source(&current, None) != selection.source
        {
            return Err(stale().into());
        }
        let integration = self
            .deps
            .resolver
            .integrations
            .require(&target.agent_id, target.executor_id.as_deref())?;
        validate_mode(
            selection.target.permission_mode,
            &integration.descriptor.supported_permission_modes,
        )?;
        let service = self.clone();
        Ok(GuardedHandoff {
            selection: selection.clone(),
            authority: Rc::new(move || service.check_handoff(&selection)),
        })
    }

    fn check_handoff(&self, selection: &SelectionSnapshot) -> Result<(), DomainError> {
        let current = self
            .deps
            .registry
            .get_chat(&selection.chat_id)
            .ok_or_else(stale)?;
        let target = &selection.target;
        let integration = self
            .deps
            .resolver
            .integrations
            .require(&target.agent_id, Some(&target.executor_id))
            .map_err(|_| stale())?;
        if current.agent_ownership_epoch != selection.agent_ownership_epoch
            || self.selection_source(&current, None) != selection.source
            || self.with_revision(target.clone()).map_err(|_| stale())? != *target
            || !garcon_contract::execution_defaults::is_permission_mode_supported(
                target.permission_mode,
                &integration.descriptor.supported_permission_modes,
            )
        {
            return Err(stale());
        }
        Ok(())
    }
}
