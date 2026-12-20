use super::*;
use crate::permission_review::{from_chat, from_owner, from_resolved, require_review};
use garcon_contract::{
    chat_command_contracts::AgentHandoffTarget,
    chat_modes::PermissionMode,
    permission_review::{PermissionConfirmation, PermissionDestination, PermissionOperation},
};
use garcon_interface::domain_error::AssertAuthority;

fn stale() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "The handoff permissions or destination changed.",
        409,
        false,
    )
}

pub(crate) struct ReviewedHandoff {
    pub authority: AssertAuthority,
    pub confirmation: PermissionConfirmation,
}

impl AgentHandoffService {
    pub(crate) fn permission_destination(
        &self,
        chat: &ChatRegistryEntry,
        owner: &AgentHandoffTarget,
    ) -> ExecutionOperationResult<PermissionDestination> {
        self.with_revision(from_owner(chat, owner, None))
    }

    pub(crate) fn permission_source(
        &self,
        chat: &ChatRegistryEntry,
        predecessor: Option<&AgentHandoffTarget>,
    ) -> PermissionDestination {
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
        mut destination: PermissionDestination,
    ) -> ExecutionOperationResult<PermissionDestination> {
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

    pub(crate) fn review_handoff(
        self: &Rc<Self>,
        chat: &ChatId,
        source: &ChatRegistryEntry,
        target: &ResolvedAgentHandoffTarget,
        operation: PermissionOperation,
        request: &str,
        supplied: Option<&PermissionConfirmation>,
    ) -> ExecutionOperationResult<ReviewedHandoff> {
        let expected = PermissionConfirmation {
            operation,
            chat_id: chat.to_string(),
            request_id: Some(request.to_owned()),
            agent_ownership_epoch: source.agent_ownership_epoch.clone(),
            source: self.permission_source(source, None),
            target: self.with_revision(from_resolved(source, target, None))?,
        };
        let current = self.deps.registry.get_chat(chat).ok_or_else(stale)?;
        if current.agent_ownership_epoch != expected.agent_ownership_epoch
            || self.permission_source(&current, None) != expected.source
        {
            return Err(stale().into());
        }
        let integration = self
            .deps
            .resolver
            .integrations
            .require(&target.agent_id, target.executor_id.as_deref())?;
        authorize(
            &expected,
            &integration.descriptor.supported_permission_modes,
            supplied,
        )?;
        let service = self.clone();
        Ok(ReviewedHandoff {
            confirmation: expected.clone(),
            authority: Rc::new(move || service.check_handoff(&expected)),
        })
    }

    fn check_handoff(&self, expected: &PermissionConfirmation) -> Result<(), DomainError> {
        let current = self
            .deps
            .registry
            .get_chat(&expected.chat_id)
            .ok_or_else(stale)?;
        let target = &expected.target;
        let integration = self
            .deps
            .resolver
            .integrations
            .require(&target.agent_id, Some(&target.executor_id))
            .map_err(|_| stale())?;
        if current.agent_ownership_epoch != expected.agent_ownership_epoch
            || self.permission_source(&current, None) != expected.source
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

fn authorize(
    expected: &PermissionConfirmation,
    modes: &[PermissionMode],
    supplied: Option<&PermissionConfirmation>,
) -> ExecutionOperationResult<()> {
    if expected.operation == PermissionOperation::Queue && supplied.is_none() {
        return Err(stale().into());
    }
    require_review(expected.clone(), modes, supplied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission_review::PermissionReviewRequired;

    #[test]
    fn a_switch_choice_is_bound_to_its_request_and_cannot_authorize_a_run_or_queue() {
        let source = PermissionDestination {
            agent_id: "source".into(),
            executor_id: "local".into(),
            project_path: "/project".into(),
            model: "fixture".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            provider_revision: None,
            permission_mode: PermissionMode::Default,
        };
        let modes = [PermissionMode::BypassPermissions];
        let mut expected = PermissionConfirmation {
            operation: PermissionOperation::Switch,
            chat_id: "1783725900000000".into(),
            request_id: Some("request".into()),
            agent_ownership_epoch: "epoch".into(),
            target: PermissionDestination {
                agent_id: "target".into(),
                permission_mode: modes[0],
                ..source.clone()
            },
            source,
        };
        let error = authorize(&expected, &modes, None).unwrap_err();
        let choice = &error
            .downcast_ref::<PermissionReviewRequired>()
            .unwrap()
            .0
            .confirmation;
        assert_eq!(choice, &expected);
        assert!(authorize(&expected, &modes, Some(choice)).is_ok());
        expected.request_id = Some("other".into());
        assert!(authorize(&expected, &modes, Some(choice)).is_err());
        expected.request_id.clone_from(&choice.request_id);
        expected.operation = PermissionOperation::Run;
        assert!(authorize(&expected, &modes, Some(choice)).is_err());
        assert!(authorize(&expected, &modes, Some(&expected)).is_ok());
        expected.operation = PermissionOperation::Queue;
        assert!(authorize(&expected, &modes, Some(choice)).is_err());
        let missing = authorize(&expected, &modes, None).unwrap_err();
        assert_eq!(
            as_domain_error(&*missing).unwrap().code,
            ErrorCode::STALE_CHAT_OWNERSHIP
        );
    }
}
