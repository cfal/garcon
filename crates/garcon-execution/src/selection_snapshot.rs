use garcon_chats::{
    agent_ownership_journal_format::ResolvedAgentHandoffTarget,
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    api_providers::ApiProtocol, chat_command_contracts::AgentHandoffTarget,
    chat_modes::PermissionMode, error_codes::ErrorCode,
    execution_defaults::is_permission_mode_supported, executors::effective_executor_id,
};
use garcon_interface::domain_error::DomainError;

use crate::types::ExecutionOperationResult;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectionSnapshot {
    pub chat_id: String,
    pub request_id: Option<String>,
    pub agent_ownership_epoch: String,
    pub source: SelectionDestination,
    pub target: SelectionDestination,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectionDestination {
    pub agent_id: String,
    pub executor_id: String,
    pub project_path: String,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub model_protocol: Option<ApiProtocol>,
    pub provider_revision: Option<i64>,
    pub permission_mode: PermissionMode,
}

pub(crate) fn from_chat(
    chat: &ChatRegistryEntry,
    provider_revision: Option<i64>,
) -> SelectionDestination {
    SelectionDestination {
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

pub(crate) fn from_resolved(
    chat: &ChatRegistryEntry,
    target: &ResolvedAgentHandoffTarget,
    provider_revision: Option<i64>,
) -> SelectionDestination {
    SelectionDestination {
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

pub(crate) fn from_owner(
    chat: &ChatRegistryEntry,
    target: &AgentHandoffTarget,
    provider_revision: Option<i64>,
) -> SelectionDestination {
    SelectionDestination {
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

pub(crate) fn validate_mode(
    mode: PermissionMode,
    supported_modes: &[PermissionMode],
) -> ExecutionOperationResult<()> {
    if !is_permission_mode_supported(mode, supported_modes) {
        return Err(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            format!(
                "Permission mode {} is not supported by the target agent",
                mode.as_str()
            ),
            422,
            false,
        )
        .into());
    }
    Ok(())
}

pub(crate) fn widens(source: &SelectionDestination, target: &SelectionDestination) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        agent_integration::AgentSettingsEnvelope,
        chat_id::parse_chat_id,
        chat_modes::{PermissionMode::*, ThinkingMode},
        preambles::ChatPreambleSelection,
        trimmed_string::NonEmptyTrimmedString,
    };
    use garcon_interface::domain_error::as_domain_error;
    use garcon_js::OptionalNullable;
    use serde_json::json;

    fn chat() -> ChatRegistryEntry {
        let mut entry = NewChatRegistryEntry::new(
            parse_chat_id(&json!("1783725900000000")).unwrap(),
            "source".into(),
            "source-model".into(),
            "/project".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        )
        .entry;
        entry.permission_mode = Plan;
        entry
    }

    fn requested() -> AgentHandoffTarget {
        AgentHandoffTarget {
            executor_id: None,
            project_path: None,
            agent_id: "target".into(),
            model: "target-model".into(),
            api_provider_id: OptionalNullable::NULL,
            model_endpoint_id: OptionalNullable::NULL,
            model_protocol: OptionalNullable::ABSENT,
            permission_mode: None,
            thinking_mode: None,
            agent_settings: None,
        }
    }

    #[test]
    fn a_mode_the_target_does_not_support_is_refused() {
        assert!(validate_mode(Default, &[]).is_ok());
        assert!(validate_mode(BypassPermissions, &[Plan, BypassPermissions]).is_ok());
        for (mode, supported) in [
            (Plan, vec![]),
            (AcceptEdits, vec![Default, Plan]),
            (ManualBypass, vec![Default, AcceptEdits]),
        ] {
            let error = validate_mode(mode, &supported).unwrap_err();
            let refusal = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(refusal.code, ErrorCode::VALIDATION_FAILED);
            assert_eq!(refusal.status, 422);
            assert!(!refusal.retryable);
            assert_eq!(
                refusal.message,
                format!(
                    "Permission mode {} is not supported by the target agent",
                    mode.as_str()
                )
            );
        }
    }

    #[test]
    fn destinations_keep_the_route_and_borrow_unrequested_values_from_the_chat() {
        let chat = chat();
        let saved = from_chat(&chat, Some(3));
        assert_eq!(saved.agent_id, "source");
        assert_eq!(saved.executor_id, "local");
        assert_eq!(saved.project_path, "/project");
        assert_eq!(saved.model, "source-model");
        assert_eq!(saved.provider_revision, Some(3));
        assert_eq!(saved.permission_mode, Plan);
        assert_eq!(saved.api_provider_id, None);

        let borrowed = from_owner(&chat, &requested(), None);
        assert_eq!(borrowed.executor_id, saved.executor_id);
        assert_eq!(borrowed.project_path, saved.project_path);
        assert_eq!(borrowed.permission_mode, Plan);
        assert_eq!(
            (borrowed.agent_id.as_str(), borrowed.model.as_str()),
            ("target", "target-model")
        );
        assert_eq!(
            (
                borrowed.api_provider_id,
                borrowed.model_endpoint_id,
                borrowed.model_protocol,
                borrowed.provider_revision,
            ),
            (None, None, None, None)
        );

        let mut explicit = requested();
        explicit.executor_id = Some("remote".into());
        explicit.project_path = Some("/resolved".into());
        explicit.api_provider_id = OptionalNullable::some("profile".into());
        explicit.model_endpoint_id = OptionalNullable::some("endpoint".into());
        explicit.model_protocol = OptionalNullable::some(ApiProtocol::OpenAiCompatible);
        explicit.permission_mode = Some(BypassPermissions);
        let pinned = from_owner(&chat, &explicit, Some(5));
        assert_eq!(pinned.executor_id, "remote");
        assert_eq!(pinned.project_path, "/resolved");
        assert_eq!(pinned.permission_mode, BypassPermissions);
        assert_eq!(pinned.api_provider_id.as_deref(), Some("profile"));
        assert_eq!(pinned.model_endpoint_id.as_deref(), Some("endpoint"));
        assert_eq!(pinned.model_protocol, Some(ApiProtocol::OpenAiCompatible));
        assert_eq!(pinned.provider_revision, Some(5));

        let mut resolved = ResolvedAgentHandoffTarget {
            executor_id: OptionalNullable::NULL,
            project_path: None,
            agent_id: "target".into(),
            model: "target-model".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            permission_mode: Default,
            thinking_mode: ThinkingMode::None,
            agent_settings: AgentSettingsEnvelope {
                owner_id: "target".into(),
                schema_version: 1,
                values: json!({}).into(),
            },
        };
        let settled = from_resolved(&chat, &resolved, Some(7));
        assert_eq!(settled.executor_id, "local");
        assert_eq!(settled.project_path, "/project");
        assert_eq!(settled.permission_mode, Default);
        assert_eq!(settled.provider_revision, Some(7));
        resolved.project_path = Some("/target".into());
        resolved.api_provider_id = NonEmptyTrimmedString::new(" profile ");
        resolved.model_endpoint_id = NonEmptyTrimmedString::new("endpoint");
        resolved.model_protocol = Some(ApiProtocol::AnthropicMessages);
        let routed = from_resolved(&chat, &resolved, None);
        assert_eq!(routed.project_path, "/target");
        assert_eq!(routed.api_provider_id.as_deref(), Some("profile"));
        assert_eq!(routed.model_endpoint_id.as_deref(), Some("endpoint"));
        assert_eq!(routed.model_protocol, Some(ApiProtocol::AnthropicMessages));
        assert_eq!(routed.provider_revision, None);
    }

    fn transition(
        before: PermissionMode,
        after: PermissionMode,
    ) -> (SelectionDestination, SelectionDestination) {
        let source = SelectionDestination {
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
        (
            source.clone(),
            SelectionDestination {
                permission_mode: after,
                ..source
            },
        )
    }

    #[test]
    fn widening_and_leaving_plan_mode_widen() {
        for (before, after) in [
            (Plan, Default),
            (Plan, AcceptEdits),
            (Plan, ManualBypass),
            (Plan, BypassPermissions),
            (Default, AcceptEdits),
            (Default, ManualBypass),
            (Default, BypassPermissions),
            (AcceptEdits, ManualBypass),
            (AcceptEdits, BypassPermissions),
            (ManualBypass, BypassPermissions),
        ] {
            let (source, target) = transition(before, after);
            assert!(widens(&source, &target), "{before:?} to {after:?}");
        }
    }

    #[test]
    fn continuation_narrowing_and_model_or_revision_changes_do_not_widen() {
        for (before, after) in [
            (Default, Default),
            (AcceptEdits, AcceptEdits),
            (ManualBypass, ManualBypass),
            (BypassPermissions, BypassPermissions),
            (BypassPermissions, ManualBypass),
            (ManualBypass, AcceptEdits),
            (BypassPermissions, Default),
            (AcceptEdits, Default),
            (Default, Plan),
            (AcceptEdits, Plan),
            (ManualBypass, Plan),
            (BypassPermissions, Plan),
        ] {
            let (mut source, mut target) = transition(before, after);
            target.model = "other".into();
            assert!(!widens(&source, &target), "{before:?} to {after:?}");
            source.provider_revision = Some(1);
            target.provider_revision = Some(2);
            assert!(!widens(&source, &target), "{before:?} to {after:?}");
        }
    }

    #[test]
    fn bypass_widens_when_it_crosses_a_destination() {
        for mode in [ManualBypass, BypassPermissions] {
            let (source, target) = transition(mode, mode);
            assert!(!widens(&source, &target));
            for crossed in [
                SelectionDestination {
                    agent_id: "other".into(),
                    ..target.clone()
                },
                SelectionDestination {
                    executor_id: "remote".into(),
                    ..target.clone()
                },
                SelectionDestination {
                    project_path: "/other".into(),
                    ..target.clone()
                },
                SelectionDestination {
                    api_provider_id: Some("profile".into()),
                    ..target.clone()
                },
                SelectionDestination {
                    model_endpoint_id: Some("endpoint".into()),
                    ..target.clone()
                },
                SelectionDestination {
                    model_protocol: Some(ApiProtocol::OpenAiCompatible),
                    ..target.clone()
                },
            ] {
                assert!(widens(&source, &crossed));
            }
        }
    }
}
