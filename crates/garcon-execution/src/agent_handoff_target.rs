use std::rc::Rc;

use futures::future::LocalBoxFuture;
use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_ownership_journal_format::ResolvedAgentHandoffTarget,
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::AgentHandoffRequest,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    execution_defaults::{is_permission_mode_supported, is_thinking_mode_supported},
    executors::effective_executor_id,
    project_resolution::ProjectResolution,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::{
    domain_error::DomainError, execution::AgentSessionConfiguration, integration::AgentIntegration,
    resources::ExecutorCallOptions,
};
use garcon_js::OptionalNullable;
use garcon_stores::api_providers::endpoint_resolver::{
    ApiProviderEndpointResolver, ModelSelectionInput,
};
use tokio_util::sync::CancellationToken;

use crate::{
    catalog_service::{AgentCatalogService, AgentModelQuery, CatalogQuerySignal},
    command_project_path::resolve_start_project_path,
    execution_planning::to_agent_endpoint_selection,
    interactive_read::read_before,
    types::ExecutionOperationResult,
};
use garcon_remote_client::directory::AgentDirectory;

pub(crate) type InspectHandoffProject =
    dyn Fn(
        String,
        String,
        ExecutorCallOptions,
    ) -> LocalBoxFuture<'static, ExecutionOperationResult<ProjectResolution>>;

#[derive(Clone, Copy)]
pub(crate) enum HandoffKind {
    Switch,
    FreshSession,
    QueueSelection,
}

pub struct AgentHandoffTargetResolver {
    pub(crate) integrations: Rc<AgentDirectory>,
    inspect_project: Rc<InspectHandoffProject>,
    pub(crate) endpoint_resolver: Rc<ApiProviderEndpointResolver>,
    pub(crate) catalog: Rc<AgentCatalogService>,
}

pub struct ResolveHandoffTarget<'a> {
    pub chat: &'a ChatRegistryEntry,
    pub handoff: &'a AgentHandoffRequest,
    pub require_explicit_bypass: bool,
    pub deadline: f64,
    pub signal: Option<&'a CancellationToken>,
}

impl AgentHandoffTargetResolver {
    pub fn new(
        integrations: Rc<AgentDirectory>,
        inspect_project: Rc<InspectHandoffProject>,
        endpoint_resolver: Rc<ApiProviderEndpointResolver>,
        catalog: Rc<AgentCatalogService>,
    ) -> Self {
        Self {
            integrations,
            inspect_project,
            endpoint_resolver,
            catalog,
        }
    }

    pub async fn resolve(
        &self,
        input: ResolveHandoffTarget<'_>,
    ) -> ExecutionOperationResult<ResolvedAgentHandoffTarget> {
        self.resolve_selection(input, HandoffKind::Switch).await
    }

    pub(crate) async fn resolve_selection(
        &self,
        input: ResolveHandoffTarget<'_>,
        kind: HandoffKind,
    ) -> ExecutionOperationResult<ResolvedAgentHandoffTarget> {
        if input.handoff.expected_agent_ownership_epoch != input.chat.agent_ownership_epoch {
            return Err(domain(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The chat owner changed before this handoff was submitted.",
                409,
            ));
        }
        let requested = &input.handoff.target;
        let executor_id = effective_executor_id(
            requested
                .executor_id
                .as_deref()
                .or(input.chat.executor_id.as_deref()),
        );
        let same_integration = matches!(kind, HandoffKind::Switch)
            && requested.agent_id == input.chat.agent_id
            && executor_id == effective_executor_id(input.chat.executor_id.as_deref());
        let unchanged = || {
            domain(
                ErrorCode::VALIDATION_FAILED,
                "A handoff target must differ from the current chat owner.",
                400,
            )
        };
        let current_path = input.chat.project_path.as_str();
        if same_integration
            && requested.project_path.as_deref().unwrap_or(current_path) == current_path
        {
            return Err(unchanged());
        }
        let target = self.resolve_destination(input, executor_id, kind).await?;
        if same_integration && target.project_path.as_deref() == Some(current_path) {
            return Err(unchanged());
        }
        Ok(target)
    }

    async fn resolve_destination(
        &self,
        input: ResolveHandoffTarget<'_>,
        executor_id: String,
        kind: HandoffKind,
    ) -> ExecutionOperationResult<ResolvedAgentHandoffTarget> {
        let requested = &input.handoff.target;
        let read = || read_before(Some(input.deadline), input.signal.cloned());
        let project = requested
            .project_path
            .as_deref()
            .unwrap_or(&input.chat.project_path);
        let project_path = resolve_start_project_path(project, |path| {
            (self.inspect_project)(path, executor_id.clone(), read())
        })
        .await?;
        let integration = self
            .integrations
            .get(&requested.agent_id, Some(&executor_id));
        let options = read();
        let catalog = self
            .catalog
            .get_agent_catalog_entry(
                &requested.agent_id,
                AgentModelQuery {
                    executor_id: Some(&executor_id),
                    signal: input.signal.map(|token| CatalogQuerySignal {
                        token,
                        reason: &|| LockAborted.into(),
                    }),
                    timeout_ms: options.timeout_ms,
                    dispatch_deadline: options.dispatch_deadline,
                    ..Default::default()
                },
            )
            .await?;
        let (Some(integration), Some(catalog)) = (integration, catalog) else {
            return Err(domain(
                ErrorCode::UNSUPPORTED_AGENT,
                format!("Unsupported agent: {}", requested.agent_id),
                422,
            ));
        };
        assert_handoff_destination(&integration)?;
        let selection = self
            .endpoint_resolver
            .resolve_selection(ModelSelectionInput {
                executor_id: Some(&executor_id),
                agent_id: Some(&requested.agent_id),
                model: &requested.model,
                api_provider_id: requested.api_provider_id.as_deref(),
                model_endpoint_id: requested.model_endpoint_id.as_deref(),
            })?;
        if !requested.model_protocol.is_absent()
            && requested.model_protocol.as_option() != selection.protocol.as_ref()
        {
            return Err(domain(
                ErrorCode::VALIDATION_FAILED,
                "The handoff model protocol does not match its resolved endpoint.",
                422,
            ));
        }
        let endpoint = to_agent_endpoint_selection(&self.endpoint_resolver, &selection)?;
        if let Some(endpoint) = &endpoint {
            let endpoints = integration.endpoints.as_ref().ok_or_else(|| {
                domain(
                    ErrorCode::VALIDATION_FAILED,
                    format!(
                        "Agent {} does not accept API provider endpoints.",
                        requested.agent_id
                    ),
                    422,
                )
            })?;
            endpoints.validate(endpoint.clone(), Some(read())).await?;
        }
        let permission_mode = resolve_permission_mode(
            requested.permission_mode,
            &catalog.supported_permission_modes,
            input.require_explicit_bypass,
        )?;
        let thinking_mode = requested
            .thinking_mode
            .unwrap_or_else(|| preferred(&catalog.supported_thinking_modes, ThinkingMode::None));
        if !is_thinking_mode_supported(thinking_mode, &catalog.supported_thinking_modes) {
            return Err(unsupported_value(
                thinking_mode.as_str(),
                "reasoning effort",
            ));
        }
        let settings = match requested
            .agent_settings
            .as_ref()
            .or_else(|| input.chat.agent_settings_by_id.get(&requested.agent_id))
        {
            Some(settings) => settings.clone(),
            None => integration.settings.defaults()?,
        };
        let agent_settings = integration.settings.parse(settings)?;
        if agent_settings.owner_id != requested.agent_id {
            return Err(domain(
                ErrorCode::INCOMPLETE_EXECUTION_CONFIG,
                format!(
                    "The chat has no valid settings for agent {}.",
                    requested.agent_id
                ),
                422,
            ));
        }
        if let Some(validation) = &integration.configuration_validation {
            validation
                .validate(
                    AgentSessionConfiguration {
                        model: selection.model.clone(),
                        permission_mode,
                        thinking_mode,
                        settings: agent_settings.clone(),
                        endpoint,
                    },
                    None,
                    Some(read()),
                )
                .await?;
        }
        if matches!(kind, HandoffKind::FreshSession) {
            return Ok(ResolvedAgentHandoffTarget {
                executor_id: input.chat.executor_id.clone(),
                project_path: requested.project_path.clone(),
                agent_id: requested.agent_id.clone(),
                model: requested.model.clone(),
                api_provider_id: input.chat.api_provider_id.clone(),
                model_endpoint_id: input.chat.model_endpoint_id.clone(),
                model_protocol: requested.model_protocol.as_option().copied(),
                permission_mode,
                thinking_mode,
                agent_settings: requested.agent_settings.clone().unwrap_or(agent_settings),
            });
        }
        Ok(ResolvedAgentHandoffTarget {
            executor_id: OptionalNullable::some(executor_id),
            project_path: Some(project_path),
            agent_id: requested.agent_id.clone(),
            model: selection.model,
            api_provider_id: selection
                .api_provider_id
                .and_then(NonEmptyTrimmedString::new),
            model_endpoint_id: selection.endpoint_id.and_then(NonEmptyTrimmedString::new),
            model_protocol: selection.protocol,
            permission_mode,
            thinking_mode,
            agent_settings,
        })
    }
}

pub(crate) fn assert_handoff_destination(
    integration: &AgentIntegration,
) -> ExecutionOperationResult<()> {
    if integration.literal_execution.is_some() {
        Err(domain(
            ErrorCode::VALIDATION_FAILED,
            "Literal execution agents cannot receive handoffs. Start a new chat instead.",
            422,
        ))
    } else {
        Ok(())
    }
}

pub fn script_handoff_permission_mode(
    requested: Option<PermissionMode>,
    saved: PermissionMode,
    supported: &[PermissionMode],
    caller: PermissionMode,
) -> Option<PermissionMode> {
    let inherited = is_permission_mode_supported(saved, supported).then_some(saved);
    let mode = resolve_permission_mode(requested.or(inherited), supported, false).ok()?;
    crate::agent_start_selection_service::provider_mode_is_narrower(caller, mode).then_some(mode)
}

fn resolve_permission_mode(
    requested: Option<PermissionMode>,
    supported: &[PermissionMode],
    require_explicit_bypass: bool,
) -> ExecutionOperationResult<PermissionMode> {
    let permission_mode =
        requested.unwrap_or_else(|| preferred(supported, PermissionMode::Default));
    if !is_permission_mode_supported(permission_mode, supported) {
        return Err(unsupported_value(
            permission_mode.as_str(),
            "permission mode",
        ));
    }
    if require_explicit_bypass && requested.is_none() && permission_mode.is_bypass() {
        return Err(domain(
            ErrorCode::EXPLICIT_BYPASS_REQUIRED,
            format!(
                "Resolved permission mode {} requires an explicit override.",
                permission_mode.as_str()
            ),
            422,
        ));
    }
    Ok(permission_mode)
}

fn preferred<T: Copy + PartialEq>(supported: &[T], preferred: T) -> T {
    if supported.contains(&preferred) {
        preferred
    } else {
        supported.first().copied().unwrap_or(preferred)
    }
}

fn unsupported_value(value: &str, label: &str) -> Box<dyn std::error::Error> {
    domain(
        ErrorCode::VALIDATION_FAILED,
        format!("The target agent does not support {label} {value}."),
        422,
    )
}

fn domain(code: ErrorCode, message: impl Into<String>, status: u16) -> Box<dyn std::error::Error> {
    DomainError::new(code, message, status, false).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_interface::domain_error::as_domain_error;

    #[test]
    fn script_handoff_keeps_supported_modes_and_bounds_the_fallback_by_the_caller() {
        use PermissionMode::{AcceptEdits, BypassPermissions, Default, Plan};
        let supported = &[AcceptEdits, Default];
        assert_eq!(
            script_handoff_permission_mode(None, Plan, supported, Default),
            Some(Default)
        );
        assert_eq!(
            script_handoff_permission_mode(None, AcceptEdits, supported, AcceptEdits),
            Some(AcceptEdits)
        );
        assert_eq!(
            script_handoff_permission_mode(None, Plan, &[AcceptEdits], AcceptEdits),
            Some(AcceptEdits)
        );
        assert_eq!(
            script_handoff_permission_mode(None, Plan, supported, Plan),
            None
        );
        assert_eq!(
            script_handoff_permission_mode(None, Plan, &[BypassPermissions], Default),
            None
        );
        assert_eq!(
            script_handoff_permission_mode(Some(Plan), Default, supported, Default),
            None
        );
        assert_eq!(
            script_handoff_permission_mode(Some(Default), AcceptEdits, supported, Default),
            Some(Default)
        );
    }

    #[test]
    fn bypass_only_handoffs_require_an_explicit_supported_mode_on_browser_paths() {
        for mode in [
            PermissionMode::ManualBypass,
            PermissionMode::BypassPermissions,
        ] {
            let error = resolve_permission_mode(None, &[mode], true).unwrap_err();
            assert_eq!(
                as_domain_error(&*error).unwrap().code,
                ErrorCode::EXPLICIT_BYPASS_REQUIRED
            );
            assert_eq!(
                resolve_permission_mode(Some(mode), &[mode], true).unwrap(),
                mode
            );
            assert!(resolve_permission_mode(Some(PermissionMode::Default), &[mode], true).is_err());
            assert_eq!(resolve_permission_mode(None, &[mode], false).unwrap(), mode);
            assert_eq!(
                resolve_permission_mode(None, &[mode, PermissionMode::Default], true).unwrap(),
                PermissionMode::Default
            );
        }
    }
}
