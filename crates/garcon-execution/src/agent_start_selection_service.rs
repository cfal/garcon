use std::rc::Rc;

use async_trait::async_trait;
use garcon_chats::{
    agent_start_controller::AgentStartSelection, registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    agent_integration::{AgentDescriptor, parse_agent_settings_envelope},
    agent_settings::normalize_agent_settings,
    agents::{AgentCatalog, direct_api_agent_protocol},
    chat_modes::PermissionMode,
    execution_defaults::is_permission_mode_supported,
    executors::{ExecutorId, LOCAL_EXECUTOR_ID, effective_executor_id},
    garcon_start_agent::GarconStartAgentCommand,
    model_catalog::ModelCatalogResponse,
    script::ScriptStartChat,
    script_permissions::{
        ExecutorScriptRules, ScriptPermissionKey, ScriptPermissions, ScriptTurnProfile,
        WorkspaceScriptPolicySnapshot,
    },
    settings::RemoteExecutionDefaults,
    start_selection::{
        DelegatingChat, ExplicitModes, RequestedModelSelection, RequestedStartSelection,
        ResolvedModelSelection, ResolvedStartSelection, StartSelectionError,
        StartSelectionErrorCode, require_catalog_agent, resolve_start_selection,
    },
};
use garcon_interface::{integration::AgentIntegration, services::AgentLiteralExecution};
use garcon_js::OptionalNullable;
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};
use garcon_stores::api_providers::service::ApiProviderService;
use serde::Serialize;
use serde_json::Value;

use crate::{
    catalog_service::{AgentCatalogService, AgentModelQuery},
    types::ExecutionOperationResult,
};

pub struct AgentStartSelectionService {
    pub agents: Rc<AgentCatalogService>,
    pub api_providers: Rc<ApiProviderService>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedStartSelection {
    #[serde(flatten)]
    pub selection: ResolvedStartSelection,
    pub agent_id: String,
    pub executor_id: ExecutorId,
}

pub fn delegated_provider_mode_allowed(
    directory: &AgentDirectory,
    source: &ChatRegistryEntry,
    agent_id: &str,
    executor_id: &str,
    target: &ResolvedStartSelection,
) -> bool {
    delegated_script_provider_mode_allowed(
        directory,
        source,
        agent_id,
        executor_id,
        target,
        DelegatedAuthority::Policy,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DelegatedAuthority {
    Policy,
    UnrestrictedParent,
    ExactTarget,
    LegacyCommand,
}

pub fn legacy_command_target(
    integration: &AgentIntegration,
    route: &ResolvedModelSelection,
    mode: PermissionMode,
) -> bool {
    DelegatedModeSelection::new(integration, route, mode).legacy_command()
}

pub fn unrestricted_script_parent(agent: &str, mode: PermissionMode, same_executor: bool) -> bool {
    same_executor
        && mode == PermissionMode::BypassPermissions
        && direct_api_agent_protocol(agent).is_none()
}

pub fn delegated_script_provider_mode_allowed(
    directory: &AgentDirectory,
    source: &ChatRegistryEntry,
    agent_id: &str,
    executor_id: &str,
    target: &ResolvedStartSelection,
    authority: DelegatedAuthority,
) -> bool {
    delegated_mode_allowed(
        directory,
        &delegation_source(source),
        agent_id,
        executor_id,
        target,
        authority,
    )
}

pub fn delegation_source(source: &ChatRegistryEntry) -> DelegatingChat {
    let route = ResolvedModelSelection {
        model: source.model.clone(),
        api_provider_id: source.api_provider_id.as_deref().map(str::to_owned),
        model_endpoint_id: source.model_endpoint_id.as_deref().map(str::to_owned),
        model_protocol: source.model_protocol,
    };
    DelegatingChat {
        agent_id: source.agent_id.clone(),
        executor_id: effective_executor_id(source.executor_id.as_deref()),
        project_path: source.project_path.clone(),
        permission_mode: source.permission_mode,
        route,
    }
}

pub fn outside_project(source: &str, root: &str, destination: &str, project: &str) -> bool {
    source != destination || !std::path::Path::new(project).starts_with(root)
}

pub fn exact_target_approval(
    source: &DelegatingChat,
    executor: &str,
    outside: bool,
    authority: DelegatedAuthority,
) -> bool {
    authority == DelegatedAuthority::ExactTarget
        || (outside
            && !unrestricted_script_parent(
                &source.agent_id,
                source.permission_mode,
                source.executor_id == executor,
            ))
}

pub fn delegated_resume_allowed(
    directory: &AgentDirectory,
    source: &DelegatingChat,
    child: &DelegatingChat,
    approved: bool,
) -> bool {
    [
        DelegatedAuthority::Policy,
        DelegatedAuthority::UnrestrictedParent,
    ]
    .into_iter()
    .chain(approved.then_some(DelegatedAuthority::ExactTarget))
    .any(|authority| {
        mode_allowed(
            directory,
            source,
            &child.agent_id,
            &child.executor_id,
            &child.route,
            child.permission_mode,
            authority,
        )
    })
}

pub fn delegated_mode_allowed(
    directory: &AgentDirectory,
    source: &DelegatingChat,
    agent_id: &str,
    executor_id: &str,
    target: &ResolvedStartSelection,
    authority: DelegatedAuthority,
) -> bool {
    mode_allowed(
        directory,
        source,
        agent_id,
        executor_id,
        &target.model_selection,
        target.permission_mode,
        authority,
    )
}

fn mode_allowed(
    directory: &AgentDirectory,
    source: &DelegatingChat,
    agent_id: &str,
    executor_id: &str,
    route: &ResolvedModelSelection,
    mode: PermissionMode,
    authority: DelegatedAuthority,
) -> bool {
    let Ok(parent) = directory.require(&source.agent_id, Some(&source.executor_id)) else {
        return false;
    };
    let Ok(child) = directory.require(agent_id, Some(executor_id)) else {
        return false;
    };
    if parent.descriptor.id != source.agent_id || child.descriptor.id != agent_id {
        return false;
    }
    let same_executor = source.executor_id == executor_id;
    let source = DelegatedModeSelection::new(&parent, &source.route, source.permission_mode);
    let target = DelegatedModeSelection::new(&child, route, mode);
    match authority {
        DelegatedAuthority::LegacyCommand => source.permits_legacy_command(target),
        DelegatedAuthority::Policy => source.permits(target),
        DelegatedAuthority::UnrestrictedParent => {
            source.descriptor.id != target.descriptor.id
                && unrestricted_script_parent(&source.descriptor.id, source.mode, same_executor)
                && source.permits_script(target, true)
        }
        DelegatedAuthority::ExactTarget => source.permits_script(target, true),
    }
}

pub(crate) fn delegated_start_differs_from_parent(
    source: &ChatRegistryEntry,
    agent_id: &str,
    executor_id: &str,
    target: &ResolvedStartSelection,
) -> bool {
    let route = &target.model_selection;
    agent_id != source.agent_id
        || executor_id != effective_executor_id(source.executor_id.as_deref())
        || route.model != source.model
        || route.api_provider_id.as_deref() != source.api_provider_id.as_deref()
        || route.model_endpoint_id.as_deref() != source.model_endpoint_id.as_deref()
        || route.model_protocol != source.model_protocol
        || target.permission_mode != source.permission_mode
        || target.thinking_mode != source.thinking_mode
}

struct DelegatedModeSelection<'a> {
    descriptor: &'a AgentDescriptor,
    literal: Option<&'a AgentLiteralExecution>,
    route: &'a ResolvedModelSelection,
    mode: PermissionMode,
}

impl<'a> DelegatedModeSelection<'a> {
    fn new(
        integration: &'a AgentIntegration,
        route: &'a ResolvedModelSelection,
        mode: PermissionMode,
    ) -> Self {
        Self {
            descriptor: &integration.descriptor,
            literal: integration.literal_execution.as_ref(),
            route,
            mode,
        }
    }

    fn legacy_command(&self) -> bool {
        self.mode == PermissionMode::Default
            && self.descriptor.supported_permission_modes.is_empty()
            && self.route.api_provider_id.is_none()
            && self.route.model_endpoint_id.is_none()
            && self.route.model_protocol.is_none()
            && !self.route.model.is_empty()
            && self
                .literal
                .is_some_and(|literal| literal.runs_commands(&self.route.model))
    }

    fn permits_legacy_command(&self, target: Self) -> bool {
        self.supported()
            && target.legacy_command()
            && provider_mode_is_narrower(self.mode, target.mode)
    }

    fn supported(&self) -> bool {
        !self.route.model.is_empty()
            && is_permission_mode_supported(self.mode, &self.descriptor.supported_permission_modes)
            && !self
                .literal
                .is_some_and(|literal| literal.runs_commands(&self.route.model))
            && match (
                self.route.api_provider_id.as_deref(),
                self.route.model_endpoint_id.as_deref(),
                self.route.model_protocol,
            ) {
                (None, None, None) => true,
                (Some(provider), Some(endpoint), Some(protocol)) => {
                    !provider.is_empty()
                        && !endpoint.is_empty()
                        && self
                            .descriptor
                            .supported_endpoint_protocols
                            .contains(&protocol)
                }
                _ => false,
            }
    }

    fn direct_default(&self) -> bool {
        self.mode == PermissionMode::Default
            && self
                .descriptor
                .supported_permission_modes
                .contains(&self.mode)
            && self.literal.is_none()
            && self.route.model_protocol.is_some_and(|protocol| {
                direct_api_agent_protocol(&self.descriptor.id) == Some(protocol)
            })
    }

    fn permits_script(&self, target: Self, exact_target_approval: bool) -> bool {
        if !exact_target_approval || self.descriptor.id == target.descriptor.id {
            return self.permits(target);
        }
        self.supported()
            && target.supported()
            && self.literal.is_none()
            && target.literal.is_none()
            && self
                .descriptor
                .supported_permission_modes
                .contains(&self.mode)
            && target
                .descriptor
                .supported_permission_modes
                .contains(&target.mode)
            && provider_mode_is_narrower(self.mode, target.mode)
    }

    fn permits(&self, target: Self) -> bool {
        self.supported()
            && target.supported()
            && if self.descriptor.id == target.descriptor.id {
                provider_mode_is_narrower(self.mode, target.mode)
            } else {
                self.direct_default() && target.direct_default()
            }
    }
}

pub fn provider_mode_is_narrower(source: PermissionMode, target: PermissionMode) -> bool {
    let rank = |mode| match mode {
        PermissionMode::Plan => 0,
        PermissionMode::Default => 1,
        PermissionMode::AcceptEdits => 2,
        PermissionMode::ManualBypass => 3,
        PermissionMode::BypassPermissions => 4,
    };
    rank(target) <= rank(source)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DelegatedScriptCeiling {
    limits: ExecutorScriptRules,
    revision: String,
}

impl DelegatedScriptCeiling {
    pub fn capture(
        manager: &ExecutorManager,
        workspace: &WorkspaceScriptPolicySnapshot,
        executor: &str,
    ) -> Option<Self> {
        if executor == LOCAL_EXECUTOR_ID {
            return Some(Self {
                limits: workspace.local_script.clone(),
                revision: workspace.policy_revision.clone(),
            });
        }
        let config = manager.config.require(executor).ok()?;
        config.enabled.then_some(Self {
            limits: config.script,
            revision: config.script_policy_revision,
        })
    }

    pub fn chat_limits(&self, parent: &ScriptPermissions) -> ScriptPermissions {
        self.limits.chat_limits(parent)
    }

    pub fn permits_child(
        &self,
        destination: &Self,
        parent: &ScriptPermissions,
        _parent_profile: ScriptTurnProfile,
        child: &ScriptPermissions,
    ) -> bool {
        Self::allows_child(&self.limits, &destination.limits, parent, child)
    }

    pub fn allows_child(
        source: &ExecutorScriptRules,
        destination: &ExecutorScriptRules,
        parent: &ScriptPermissions,
        child: &ScriptPermissions,
    ) -> bool {
        use garcon_contract::script_permissions::ExecutorScope;
        if !child.is_off()
            && matches!(
                (source.scope, destination.scope),
                (
                    ExecutorScope::ThisExecutor,
                    ExecutorScope::Direct | ExecutorScope::AllExecutors
                ) | (ExecutorScope::Direct, ExecutorScope::AllExecutors)
            )
        {
            return false;
        }
        let ceiling = source.chat_limits(parent);
        let requested = destination.chat_limits(child);
        requested.is_off()
            || (!ceiling.is_off()
                && ScriptPermissionKey::ALL
                    .into_iter()
                    .all(|key| requested.narrowing(key) <= ceiling.narrowing(key)))
    }
}

impl AgentStartSelectionService {
    pub async fn catalog(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> ExecutionOperationResult<ModelCatalogResponse> {
        let entry = self
            .agents
            .get_agent_catalog_entry(
                agent_id,
                AgentModelQuery {
                    strict: true,
                    executor_id,
                    ..Default::default()
                },
            )
            .await?;
        Ok(ModelCatalogResponse {
            catalog: AgentCatalog {
                agents: entry.into_iter().collect(),
                api_providers: self
                    .api_providers
                    .get_catalog(&effective_executor_id(executor_id))?,
            },
        })
    }
}

#[async_trait(?Send)]
impl AgentStartSelection for AgentStartSelectionService {
    async fn catalog(
        &self,
        agent_id: &str,
        executor_id: &str,
    ) -> ExecutionOperationResult<ModelCatalogResponse> {
        self.catalog(agent_id, Some(executor_id)).await
    }

    fn resolve(
        &self,
        catalog: &ModelCatalogResponse,
        command: &GarconStartAgentCommand,
        defaults: &RemoteExecutionDefaults,
        parent: &ChatRegistryEntry,
    ) -> Result<ResolvedStartSelection, StartSelectionError> {
        let catalog = serde_json::to_value(catalog).map_err(|error| {
            StartSelectionError::new(StartSelectionErrorCode::InvalidCatalog, error.to_string())
        })?;
        Ok(resolve_agent_start_selection(&catalog, command, defaults, parent)?.selection)
    }
}

pub fn resolve_agent_start_selection(
    catalog: &Value,
    command: &GarconStartAgentCommand,
    defaults: &RemoteExecutionDefaults,
    parent: &ChatRegistryEntry,
) -> Result<DelegatedStartSelection, StartSelectionError> {
    resolve_selection(
        catalog,
        DelegatedSelection {
            agent_id: command.agent_id.as_deref(),
            executor_id: command.executor_id.as_deref(),
            provider_id: command.provider_id.as_deref(),
            endpoint_id: None,
            model: command.model.as_deref(),
            reasoning_effort: command.reasoning_effort.as_deref(),
            permission_mode: None,
        },
        defaults,
        parent,
    )
}

pub fn resolve_script_start_selection(
    catalog: &ModelCatalogResponse,
    command: &ScriptStartChat,
    defaults: &RemoteExecutionDefaults,
    parent: &ChatRegistryEntry,
) -> Result<DelegatedStartSelection, StartSelectionError> {
    let catalog = serde_json::to_value(catalog).map_err(|error| {
        StartSelectionError::new(StartSelectionErrorCode::InvalidCatalog, error.to_string())
    })?;
    resolve_selection(
        &catalog,
        DelegatedSelection {
            agent_id: command.agent_id.as_deref(),
            executor_id: command.executor_id.as_deref(),
            provider_id: command.provider_id.as_deref(),
            endpoint_id: command.endpoint_id.as_deref(),
            model: command.model.as_deref(),
            reasoning_effort: command.reasoning_effort.as_deref(),
            permission_mode: command.permission_mode,
        },
        defaults,
        parent,
    )
}

pub fn resolve_workflow_selection(
    catalog: &Value,
    input: &garcon_contract::script::ScriptStartWorkflow,
    saved: Option<&garcon_contract::workflows::WorkflowModelSpec>,
    defaults: &RemoteExecutionDefaults,
    parent: &ChatRegistryEntry,
) -> Result<DelegatedStartSelection, StartSelectionError> {
    let saved = saved.filter(|m| input.agent_id.as_ref().is_none_or(|id| id == &m.agent_id));
    let route = saved.filter(|m| {
        input
            .provider_id
            .as_ref()
            .is_none_or(|p| m.api_provider_id.as_ref() == Some(p))
    });
    resolve_selection(
        catalog,
        DelegatedSelection {
            agent_id: input
                .agent_id
                .as_deref()
                .or_else(|| saved.map(|m| m.agent_id.as_str())),
            executor_id: input.executor_id.as_deref(),
            provider_id: input
                .provider_id
                .as_deref()
                .or_else(|| route?.api_provider_id.as_deref()),
            endpoint_id: input
                .endpoint_id
                .as_deref()
                .or_else(|| route?.model_endpoint_id.as_deref()),
            model: input
                .model
                .as_deref()
                .or_else(|| saved.map(|m| m.model.as_str())),
            reasoning_effort: input
                .reasoning_effort
                .as_deref()
                .or_else(|| saved?.thinking_mode.map(|mode| mode.as_str())),
            permission_mode: input.permission_mode,
        },
        defaults,
        parent,
    )
}

struct DelegatedSelection<'a> {
    agent_id: Option<&'a str>,
    executor_id: Option<&'a str>,
    provider_id: Option<&'a str>,
    endpoint_id: Option<&'a str>,
    model: Option<&'a str>,
    reasoning_effort: Option<&'a str>,
    permission_mode: Option<PermissionMode>,
}

fn resolve_selection(
    catalog: &Value,
    command: DelegatedSelection<'_>,
    defaults: &RemoteExecutionDefaults,
    parent: &ChatRegistryEntry,
) -> Result<DelegatedStartSelection, StartSelectionError> {
    let agent_id = command.agent_id.unwrap_or(&parent.agent_id);
    let inherit_agent = command.agent_id.is_none();
    let inherit_route = inherit_agent && command.provider_id.is_none();
    if inherit_route {
        assert_inherited_route(catalog, parent)?;
    }
    let thinking_mode = command
        .reasoning_effort
        .map(str::to_owned)
        .or_else(|| inherit_agent.then(|| parent.thinking_mode.as_str().to_owned()));
    let requested = RequestedStartSelection {
        agent_id: agent_id.to_owned(),
        model_selection: RequestedModelSelection {
            provider_id: OptionalNullable::from(if inherit_route {
                parent.api_provider_id.as_deref().map(str::to_owned)
            } else {
                command.provider_id.map(str::to_owned)
            }),
            endpoint_id: if let Some(endpoint) = command.endpoint_id {
                Some(endpoint.to_owned())
            } else if inherit_route {
                parent.model_endpoint_id.as_deref().map(str::to_owned)
            } else {
                None
            },
            model: command
                .model
                .map(str::to_owned)
                .unwrap_or_else(|| parent.model.clone()),
        },
        modes: ExplicitModes {
            permission_mode: Some(command.permission_mode.unwrap_or(parent.permission_mode)),
            thinking_mode,
        },
    };
    let mut selection = resolve_start_selection(catalog, Some(defaults), &requested)?;
    let model = &selection.model_selection;
    if inherit_route
        && command.endpoint_id.is_none()
        && (model.api_provider_id.as_deref() != parent.api_provider_id.as_deref()
            || model.model_endpoint_id.as_deref() != parent.model_endpoint_id.as_deref()
            || model.model_protocol != parent.model_protocol
            || (command.model.is_none() && model.model != parent.model))
    {
        return Err(StartSelectionError::new(
            StartSelectionErrorCode::IncompatibleEndpoint,
            "parent model routing is no longer available",
        ));
    }
    if inherit_agent {
        if command.reasoning_effort.is_none() {
            selection.thinking_mode = model.compatible_inherited_effort(selection.thinking_mode);
        }
        let catalog_agent = require_catalog_agent(catalog, agent_id)?;
        let fallback = parse_agent_settings_envelope(&catalog_agent.as_value()["defaultSettings"])
            .ok_or_else(|| {
                StartSelectionError::new(
                    StartSelectionErrorCode::InvalidCatalog,
                    format!("catalog entry for {agent_id} is invalid"),
                )
            })?;
        selection.agent_settings = normalize_agent_settings(
            agent_id,
            parent.agent_settings_by_id.get(agent_id),
            &fallback,
        );
    }
    Ok(DelegatedStartSelection {
        selection,
        agent_id: agent_id.to_owned(),
        executor_id: effective_executor_id(command.executor_id.or(parent.executor_id.as_deref())),
    })
}

fn assert_inherited_route(
    catalog: &Value,
    parent: &ChatRegistryEntry,
) -> Result<(), StartSelectionError> {
    let provider = parent.api_provider_id.as_deref();
    let native =
        provider.is_none() && parent.model_endpoint_id.is_none() && parent.model_protocol.is_none();
    let routed =
        provider.is_some() && parent.model_endpoint_id.is_some() && parent.model_protocol.is_some();
    if !native && !routed {
        return Err(StartSelectionError::new(
            StartSelectionErrorCode::IncompatibleEndpoint,
            "parent model routing is incomplete",
        ));
    }
    if let Some(provider) = provider
        && !catalog["catalog"]["apiProviders"]
            .as_array()
            .is_some_and(|providers| {
                providers
                    .iter()
                    .any(|entry| entry["id"].as_str() == Some(provider))
            })
    {
        return Err(StartSelectionError::new(
            StartSelectionErrorCode::UnknownProvider,
            "parent API provider is no longer available",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        agents::{
            DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID as ANTHROPIC,
            DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID as CHAT_COMPLETIONS,
            DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID as RESPONSES,
        },
        api_providers::ApiProtocol,
        chat_id::ChatId,
        chat_modes::{PERMISSION_MODE_VALUES, ThinkingMode},
        preambles::ChatPreambleSelection,
        script_permissions::ScriptPreset,
        trimmed_string::NonEmptyTrimmedString,
    };

    use super::*;

    fn ceiling(allows_reads: bool) -> DelegatedScriptCeiling {
        DelegatedScriptCeiling {
            limits: ExecutorScriptRules::preset(if allows_reads {
                ScriptPreset::ReadOnly
            } else {
                ScriptPreset::Off
            }),
            revision: "synthetic-revision".into(),
        }
    }

    fn descriptor(id: &str, protocol: ApiProtocol) -> AgentDescriptor {
        AgentDescriptor {
            id: id.into(),
            label: "Synthetic integration".into(),
            icon: None,
            supported_permission_modes: PERMISSION_MODE_VALUES.to_vec(),
            supported_thinking_modes: vec![ThinkingMode::None],
            supports_images: false,
            supports_project_path_update: false,
            requires_native_path_for_project_path_update: false,
            supported_endpoint_protocols: vec![protocol],
            configuration: Vec::new(),
        }
    }

    fn route(provider: &str, endpoint: &str, protocol: ApiProtocol) -> ResolvedModelSelection {
        ResolvedModelSelection {
            model: "synthetic-model".into(),
            api_provider_id: Some(provider.into()),
            model_endpoint_id: Some(endpoint.into()),
            model_protocol: Some(protocol),
        }
    }

    #[test]
    fn comparable_same_agent_provider_switch_still_differs_from_parent() {
        use PermissionMode::*;

        let agent = descriptor(CHAT_COMPLETIONS, ApiProtocol::OpenAiCompatible);
        let prior = route(
            "synthetic-first",
            "first-endpoint",
            ApiProtocol::OpenAiCompatible,
        );
        let next = route(
            "synthetic-second",
            "second-endpoint",
            ApiProtocol::OpenAiCompatible,
        );
        let compare = |from, to| {
            DelegatedModeSelection {
                descriptor: &agent,
                literal: None,
                route: &prior,
                mode: from,
            }
            .permits(DelegatedModeSelection {
                descriptor: &agent,
                literal: None,
                route: &next,
                mode: to,
            })
        };
        assert!(compare(Default, Default));
        assert!(compare(AcceptEdits, Default));
        assert!(!compare(Plan, Default));
        assert!(!compare(Default, ManualBypass));
        assert!(!compare(ManualBypass, BypassPermissions));

        let mut parent = NewChatRegistryEntry::new(
            ChatId::parse_str("1700000000000001").unwrap(),
            agent.id.clone(),
            prior.model.clone(),
            "/synthetic-project".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: Vec::new(),
            },
        )
        .entry;
        parent.api_provider_id = prior
            .api_provider_id
            .clone()
            .and_then(NonEmptyTrimmedString::new);
        parent.model_endpoint_id = prior
            .model_endpoint_id
            .clone()
            .and_then(NonEmptyTrimmedString::new);
        parent.model_protocol = prior.model_protocol;
        parent.thinking_mode = ThinkingMode::None;
        parent.permission_mode = Default;
        let mut selection = ResolvedStartSelection {
            model_selection: prior,
            permission_mode: Default,
            thinking_mode: ThinkingMode::None,
            agent_settings: garcon_contract::agent_settings::create_empty_agent_settings(&agent.id),
        };
        assert!(!delegated_start_differs_from_parent(
            &parent,
            &agent.id,
            LOCAL_EXECUTOR_ID,
            &selection
        ));
        selection.model_selection = next;
        assert!(delegated_start_differs_from_parent(
            &parent,
            &agent.id,
            LOCAL_EXECUTOR_ID,
            &selection
        ));
    }

    #[test]
    fn cross_agent_delegation_only_compares_default_on_proven_direct_routes() {
        use PermissionMode::*;

        let agents = [
            descriptor(CHAT_COMPLETIONS, ApiProtocol::OpenAiCompatible),
            descriptor(RESPONSES, ApiProtocol::OpenAiCompatible),
            descriptor(ANTHROPIC, ApiProtocol::AnthropicMessages),
            descriptor("synthetic-unknown", ApiProtocol::OpenAiCompatible),
        ];
        for source in &agents {
            let from = route(
                "source-provider",
                "source-endpoint",
                source.supported_endpoint_protocols[0],
            );
            for target in agents.iter().filter(|target| target.id != source.id) {
                let to = route(
                    "target-provider",
                    "target-endpoint",
                    target.supported_endpoint_protocols[0],
                );
                for (source_mode, target_mode) in [
                    (Default, Default),
                    (AcceptEdits, Default),
                    (Default, AcceptEdits),
                    (ManualBypass, ManualBypass),
                    (BypassPermissions, BypassPermissions),
                    (BypassPermissions, ManualBypass),
                    (Plan, Default),
                ] {
                    let expected = source.id != "synthetic-unknown"
                        && target.id != "synthetic-unknown"
                        && (source_mode, target_mode) == (Default, Default);
                    assert_eq!(
                        DelegatedModeSelection {
                            descriptor: source,
                            literal: None,
                            route: &from,
                            mode: source_mode
                        }
                        .permits(DelegatedModeSelection {
                            descriptor: target,
                            literal: None,
                            route: &to,
                            mode: target_mode
                        }),
                        expected,
                        "{} {source_mode:?} -> {} {target_mode:?}",
                        source.id,
                        target.id,
                    );
                }
            }
        }
    }

    #[test]
    fn cross_integration_script_requires_exact_approval_and_advertised_non_broader_modes() {
        use PermissionMode::*;
        let parent = descriptor("parent", ApiProtocol::OpenAiCompatible);
        let mut child = descriptor("child", ApiProtocol::OpenAiCompatible);
        let model = ResolvedModelSelection {
            model: "native".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
        };
        let source = |mode| DelegatedModeSelection {
            descriptor: &parent,
            literal: None,
            route: &model,
            mode,
        };
        for (from, to, allowed) in [
            (Default, Default, true),
            (AcceptEdits, Default, true),
            (Plan, Default, false),
            (Default, AcceptEdits, false),
            (ManualBypass, BypassPermissions, false),
            (BypassPermissions, BypassPermissions, true),
        ] {
            let target = || DelegatedModeSelection {
                descriptor: &child,
                ..source(to)
            };
            assert!(!source(from).permits_script(target(), false));
            assert_eq!(source(from).permits_script(target(), true), allowed);
        }
        let literal = AgentLiteralExecution {
            selection_label: "Synthetic".into(),
            input_format_by_model: serde_json::json!({}).into(),
            command_models: vec![model.model.clone()],
        };
        assert!(!source(Default).permits_script(
            DelegatedModeSelection {
                descriptor: &child,
                literal: Some(&literal),
                ..source(Default)
            },
            true
        ));
        child.supported_permission_modes.clear();
        assert!(!source(Default).permits_script(
            DelegatedModeSelection {
                descriptor: &child,
                ..source(Default)
            },
            true
        ));
    }

    #[test]
    fn delegated_selection_refuses_literal_commands_and_unproven_modes_or_routes() {
        use PermissionMode::*;

        let agent = descriptor(CHAT_COMPLETIONS, ApiProtocol::OpenAiCompatible);
        let peer = descriptor(RESPONSES, ApiProtocol::OpenAiCompatible);
        let route = route(
            "synthetic-provider",
            "synthetic-endpoint",
            ApiProtocol::OpenAiCompatible,
        );
        let literal = AgentLiteralExecution {
            selection_label: "Synthetic mode".into(),
            input_format_by_model: serde_json::json!({}).into(),
            command_models: vec![route.model.clone()],
        };
        let source = || DelegatedModeSelection {
            descriptor: &agent,
            literal: None,
            route: &route,
            mode: Default,
        };
        assert!(!source().permits(DelegatedModeSelection {
            literal: Some(&literal),
            ..source()
        }));
        let mut command_agent = peer.clone();
        command_agent.supported_permission_modes.clear();
        let native = ResolvedModelSelection {
            model: route.model.clone(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
        };
        let command = || DelegatedModeSelection {
            descriptor: &command_agent,
            route: &native,
            literal: Some(&literal),
            mode: Default,
        };
        assert!(source().permits_legacy_command(command()));
        assert!(!source().permits(command()));
        assert!(!source().permits_script(command(), true));
        assert!(!source().permits_legacy_command(DelegatedModeSelection {
            route: &route,
            ..command()
        }));
        assert!(!source().permits_legacy_command(DelegatedModeSelection {
            mode: BypassPermissions,
            ..command()
        }));
        assert!(
            !DelegatedModeSelection {
                mode: Plan,
                ..source()
            }
            .permits_legacy_command(command())
        );
        let noncommand = ResolvedModelSelection {
            model: "notes".into(),
            ..route.clone()
        };
        assert!(source().permits(DelegatedModeSelection {
            route: &noncommand,
            literal: Some(&literal),
            ..source()
        }));
        assert!(!source().permits(DelegatedModeSelection {
            descriptor: &peer,
            route: &noncommand,
            literal: Some(&literal),
            ..source()
        }));
        let incomplete = ResolvedModelSelection {
            model_endpoint_id: None,
            ..route.clone()
        };
        assert!(!source().permits(DelegatedModeSelection {
            route: &incomplete,
            ..source()
        }));
        let wrong_protocol = ResolvedModelSelection {
            model_protocol: Some(ApiProtocol::AnthropicMessages),
            ..route.clone()
        };
        assert!(!source().permits(DelegatedModeSelection {
            descriptor: &peer,
            route: &wrong_protocol,
            ..source()
        }));
        let mut unsupported = agent.clone();
        unsupported.supported_permission_modes = vec![Default];
        assert!(
            !DelegatedModeSelection {
                mode: AcceptEdits,
                ..source()
            }
            .permits(DelegatedModeSelection {
                descriptor: &unsupported,
                mode: AcceptEdits,
                ..source()
            })
        );
        let mut unadvertised = peer;
        unadvertised.supported_permission_modes.clear();
        assert!(!source().permits(DelegatedModeSelection {
            descriptor: &unadvertised,
            ..source()
        }));
    }

    #[test]
    fn a_child_cannot_expand_scope_or_override_an_inherited_denial() {
        use garcon_contract::script_permissions::ExecutorScope;
        let mut parent = ceiling(true);
        let mut destination = ceiling(true);
        let inherited: ScriptPermissions =
            serde_json::from_value(serde_json::json!({"rules":{"read_chats":"deny"}})).unwrap();
        let requested: ScriptPermissions =
            serde_json::from_value(serde_json::json!({"rules":{"read_chats":"allow"}})).unwrap();
        let child = inherited.intersect(&requested);
        let permits = |parent: &DelegatedScriptCeiling,
                       destination: &DelegatedScriptCeiling,
                       child: &ScriptPermissions| {
            parent.permits_child(
                destination,
                &inherited,
                ScriptTurnProfile::Interactive,
                child,
            )
        };
        assert!(!permits(&parent, &destination, &requested));
        assert!(permits(&parent, &destination, &child));
        destination.limits.scope = ExecutorScope::Direct;
        assert!(!permits(&parent, &destination, &child));
        parent.limits.scope = ExecutorScope::Direct;
        assert!(permits(&parent, &destination, &child));
        destination.limits.scope = ExecutorScope::AllExecutors;
        assert!(!permits(&parent, &destination, &child));
        assert!(permits(&parent, &destination, &ScriptPermissions::OFF));
    }

    #[test]
    fn child_cannot_gain_workspace_reads_by_changing_executors() {
        let can_start = |source: bool, target: bool, child: &ScriptPermissions| {
            ceiling(source).permits_child(
                &ceiling(target),
                &ScriptPermissions::default(),
                ScriptTurnProfile::Unattended,
                child,
            )
        };
        assert!(!can_start(false, true, &ScriptPermissions::default()));
        assert!(can_start(true, false, &ScriptPermissions::default()));
        assert!(can_start(false, true, &ScriptPermissions::OFF));
    }

    #[test]
    fn plan_does_not_authorize_bypass() {
        assert!(!provider_mode_is_narrower(
            PermissionMode::Plan,
            PermissionMode::BypassPermissions,
        ));
        assert!(provider_mode_is_narrower(
            PermissionMode::AcceptEdits,
            PermissionMode::Default,
        ));
    }
}
