use std::{error::Error, fmt};

use garcon_chats::{
    agent_ownership_journal_format::ResolvedAgentHandoffTarget,
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::AgentHandoffTarget,
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
    execution_defaults::is_permission_mode_supported,
    executors::effective_executor_id,
    permission_review::{PermissionConfirmation, PermissionDestination, PermissionReview},
};
use garcon_interface::domain_error::DomainError;

use crate::types::ExecutionOperationResult;

#[derive(Debug)]
pub struct PermissionReviewRequired(pub PermissionReview);

impl fmt::Display for PermissionReviewRequired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Review the destination and permission mode before continuing")
    }
}

impl Error for PermissionReviewRequired {}

pub fn from_chat(
    chat: &ChatRegistryEntry,
    provider_revision: Option<i64>,
) -> PermissionDestination {
    PermissionDestination {
        agent_id: chat.agent_id.clone(),
        executor_id: effective_executor_id(chat.executor_id.as_deref()),
        project_path: chat.project_path.clone(),
        model: chat.model.clone(),
        api_provider_id: chat.api_provider_id.as_deref().map(str::to_owned),
        model_endpoint_id: chat.model_endpoint_id.as_deref().map(str::to_owned),
        model_protocol: chat.model_protocol,
        provider_revision,
        permission_mode: chat.permission_mode,
    }
}

pub fn from_resolved(
    chat: &ChatRegistryEntry,
    target: &ResolvedAgentHandoffTarget,
    provider_revision: Option<i64>,
) -> PermissionDestination {
    PermissionDestination {
        agent_id: target.agent_id.clone(),
        executor_id: effective_executor_id(target.executor_id.as_deref()),
        project_path: target
            .project_path
            .as_ref()
            .unwrap_or(&chat.project_path)
            .clone(),
        model: target.model.clone(),
        api_provider_id: target.api_provider_id.as_deref().map(str::to_owned),
        model_endpoint_id: target.model_endpoint_id.as_deref().map(str::to_owned),
        model_protocol: target.model_protocol,
        provider_revision,
        permission_mode: target.permission_mode,
    }
}

pub fn from_owner(
    chat: &ChatRegistryEntry,
    target: &AgentHandoffTarget,
    provider_revision: Option<i64>,
) -> PermissionDestination {
    PermissionDestination {
        agent_id: target.agent_id.clone(),
        executor_id: effective_executor_id(
            target
                .executor_id
                .as_deref()
                .or(chat.executor_id.as_deref()),
        ),
        project_path: target
            .project_path
            .as_ref()
            .unwrap_or(&chat.project_path)
            .clone(),
        model: target.model.clone(),
        api_provider_id: target.api_provider_id.as_option().cloned(),
        model_endpoint_id: target.model_endpoint_id.as_option().cloned(),
        model_protocol: target.model_protocol.as_option().copied(),
        provider_revision,
        permission_mode: target.permission_mode.unwrap_or(chat.permission_mode),
    }
}

pub(crate) fn needs_review(source: &PermissionDestination, target: &PermissionDestination) -> bool {
    use PermissionMode::{AcceptEdits, BypassPermissions, Default, ManualBypass, Plan};

    match target.permission_mode {
        Plan => false,
        Default => source.permission_mode == Plan,
        AcceptEdits => matches!(source.permission_mode, Plan | Default),
        ManualBypass | BypassPermissions => {
            !source.permission_mode.is_bypass()
                || (source.permission_mode == ManualBypass
                    && target.permission_mode == BypassPermissions)
                || source.agent_id != target.agent_id
                || source.executor_id != target.executor_id
                || source.project_path != target.project_path
                || source.api_provider_id != target.api_provider_id
                || source.model_endpoint_id != target.model_endpoint_id
                || source.model_protocol != target.model_protocol
        }
    }
}

pub fn require_review(
    confirmation: PermissionConfirmation,
    supported_modes: &[PermissionMode],
    supplied: Option<&PermissionConfirmation>,
) -> ExecutionOperationResult<()> {
    let target = &confirmation.target;
    if !is_permission_mode_supported(target.permission_mode, supported_modes) {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            format!(
                "Permission mode {} is not supported by {}",
                target.permission_mode.as_str(),
                target.agent_id
            ),
            422,
            false,
        )
        .into());
    }
    if let Some(evidence) = supplied {
        if evidence != &confirmation {
            return Err(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Chat permissions or destination changed. Refresh before continuing.",
                409,
                false,
            )
            .into());
        }
        return Ok(());
    }
    if needs_review(&confirmation.source, target) {
        return Err(PermissionReviewRequired(PermissionReview {
            confirmation,
            supported_modes: supported_modes.to_vec(),
        })
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        api_providers::ApiProtocol, chat_modes::PermissionMode::*,
        permission_review::PermissionOperation,
    };

    fn transition(before: PermissionMode, after: PermissionMode) -> PermissionConfirmation {
        let source = PermissionDestination {
            agent_id: "agent".into(),
            executor_id: "local".into(),
            project_path: "/project".into(),
            model: "model".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            provider_revision: None,
            permission_mode: before,
        };
        PermissionConfirmation {
            operation: PermissionOperation::Queue,
            chat_id: "chat".into(),
            request_id: Some("message".into()),
            agent_ownership_epoch: "epoch".into(),
            target: PermissionDestination {
                permission_mode: after,
                ..source.clone()
            },
            source,
        }
    }

    #[test]
    fn widening_requires_exact_confirmation() {
        for (before, after) in [
            (Plan, Default),
            (Plan, AcceptEdits),
            (Default, AcceptEdits),
            (Default, ManualBypass),
            (AcceptEdits, BypassPermissions),
            (ManualBypass, BypassPermissions),
        ] {
            let change = transition(before, after);
            let error = require_review(change.clone(), &[after], None).unwrap_err();
            let review = &error.downcast_ref::<PermissionReviewRequired>().unwrap().0;
            assert_eq!(review.confirmation, change);
            assert_eq!(review.supported_modes, [after]);
            assert!(require_review(change, &[after], Some(&review.confirmation)).is_ok());
        }
    }

    #[test]
    fn continuation_and_narrowing_need_no_review() {
        for (before, after) in [
            (ManualBypass, ManualBypass),
            (BypassPermissions, BypassPermissions),
            (BypassPermissions, ManualBypass),
            (ManualBypass, AcceptEdits),
            (AcceptEdits, Default),
            (Default, Plan),
        ] {
            let mut change = transition(before, after);
            change.target.model = "other".into();
            assert!(require_review(change, &[after], None).is_ok());
        }
    }

    #[test]
    fn bypass_cannot_cross_destinations_without_review() {
        for mode in [ManualBypass, BypassPermissions] {
            let mut change = transition(mode, mode);
            let base = &change.source;
            for target in [
                PermissionDestination {
                    agent_id: "other".into(),
                    ..base.clone()
                },
                PermissionDestination {
                    executor_id: "remote".into(),
                    ..base.clone()
                },
                PermissionDestination {
                    project_path: "/other".into(),
                    ..base.clone()
                },
                PermissionDestination {
                    api_provider_id: Some("provider".into()),
                    ..base.clone()
                },
                PermissionDestination {
                    model_endpoint_id: Some("endpoint".into()),
                    ..base.clone()
                },
                PermissionDestination {
                    model_protocol: Some(ApiProtocol::OpenAiCompatible),
                    ..base.clone()
                },
            ] {
                change.target = target;
                assert!(
                    require_review(change.clone(), &[mode], None)
                        .unwrap_err()
                        .is::<PermissionReviewRequired>()
                );
            }
        }
    }

    #[test]
    fn stale_evidence_never_challenges_or_silently_proceeds() {
        let original = transition(Default, ManualBypass);
        let mutations: &[fn(&mut PermissionConfirmation)] = &[
            |c| c.operation = PermissionOperation::Run,
            |c| c.chat_id = "other".into(),
            |c| c.request_id = None,
            |c| c.agent_ownership_epoch = "next".into(),
            |c| c.source.agent_id = "predecessor".into(),
            |c| c.source.permission_mode = ManualBypass,
            |c| c.source.provider_revision = Some(1),
            |c| c.target.provider_revision = Some(2),
            |c| c.target.model = "other".into(),
            |c| c.target.permission_mode = Default,
        ];
        for mutate in mutations {
            let mut current = original.clone();
            mutate(&mut current);
            let error =
                require_review(current, &[Default, ManualBypass], Some(&original)).unwrap_err();
            let refusal = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(refusal.code, ErrorCode::STALE_CHAT_OWNERSHIP);
            assert_eq!(refusal.status, 409);
            assert!(!refusal.retryable);
        }
    }

    #[test]
    fn exact_evidence_cannot_override_support() {
        let change = transition(Default, BypassPermissions);
        let error = require_review(change.clone(), &[Default], Some(&change)).unwrap_err();
        let refusal = error.downcast_ref::<DomainError>().unwrap();
        assert_eq!(refusal.code, ErrorCode::VALIDATION_FAILED);
        assert_eq!(refusal.status, 422);
    }
}
