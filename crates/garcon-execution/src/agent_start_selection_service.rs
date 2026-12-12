use std::rc::Rc;

use async_trait::async_trait;
use garcon_chats::{
    agent_start_controller::AgentStartSelection, registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    agent_integration::parse_agent_settings_envelope,
    agent_settings::normalize_agent_settings,
    agents::AgentCatalog,
    chat_modes::PermissionMode,
    executors::{ExecutorId, LOCAL_EXECUTOR_ID, effective_executor_id},
    garcon_start_agent::GarconStartAgentCommand,
    model_catalog::ModelCatalogResponse,
    script::ScriptStartAgent,
    script_permissions::{
        ExecutorScriptLimits, ScriptPermissions, ScriptTurnProfile, WorkspaceScriptPolicySnapshot,
        is_script_policy_narrower, resolve_script_policy,
    },
    settings::RemoteExecutionDefaults,
    start_selection::{
        ExplicitModes, RequestedModelSelection, RequestedStartSelection, ResolvedStartSelection,
        StartSelectionError, StartSelectionErrorCode, require_catalog_agent,
        resolve_start_selection,
    },
};
use garcon_js::OptionalNullable;
use garcon_remote_client::executor_manager::ExecutorManager;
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
    source: &ChatRegistryEntry,
    agent_id: &str,
    target: &ResolvedStartSelection,
) -> bool {
    let model = &target.model_selection;
    source.agent_id == agent_id
        && source.api_provider_id == model.api_provider_id
        && source.model_endpoint_id == model.model_endpoint_id
        && source.model_protocol == model.model_protocol
        && provider_mode_is_narrower(source.permission_mode, target.permission_mode)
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
    limits: ExecutorScriptLimits,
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
                limits: workspace.local_script_limits,
                revision: workspace.policy_revision.clone(),
            });
        }
        let config = manager.config.require(executor).ok()?;
        config.enabled.then_some(Self {
            limits: config.script_limits,
            revision: config.script_policy_revision,
        })
    }

    pub fn permits_child(
        &self,
        destination: &Self,
        workspace: &WorkspaceScriptPolicySnapshot,
        parent: &ScriptPermissions,
        parent_profile: ScriptTurnProfile,
        child: &ScriptPermissions,
    ) -> bool {
        let effective = |permissions, limits, profile| {
            resolve_script_policy(
                true,
                &workspace.script_defaults,
                permissions,
                limits,
                profile,
            )
        };
        [
            (parent_profile, ScriptTurnProfile::Unattended),
            (
                ScriptTurnProfile::Interactive,
                ScriptTurnProfile::Interactive,
            ),
        ]
        .into_iter()
        .all(|(source, target)| {
            is_script_policy_narrower(
                &effective(parent, self.limits, source),
                &effective(child, destination.limits, target),
            )
        })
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
    command: &ScriptStartAgent,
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
            model: command.model.as_deref(),
            reasoning_effort: command.reasoning_effort.as_deref(),
            permission_mode: command.permission_mode,
        },
        defaults,
        parent,
    )
}

struct DelegatedSelection<'a> {
    agent_id: Option<&'a str>,
    executor_id: Option<&'a str>,
    provider_id: Option<&'a str>,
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
                parent.api_provider_id.clone()
            } else {
                command.provider_id.map(str::to_owned)
            }),
            endpoint_id: if inherit_route {
                parent.model_endpoint_id.clone()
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
        && (model.api_provider_id != parent.api_provider_id
            || model.model_endpoint_id != parent.model_endpoint_id
            || model.model_protocol != parent.model_protocol
            || (command.model.is_none() && model.model != parent.model))
    {
        return Err(StartSelectionError::new(
            StartSelectionErrorCode::IncompatibleEndpoint,
            "parent model routing is no longer available",
        ));
    }
    if inherit_agent {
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
    use garcon_contract::script_permissions::{
        ScriptDefaults, ScriptPermissionKey, ScriptPermissionValue,
    };

    use super::*;

    fn ceiling(allows_reads: bool) -> DelegatedScriptCeiling {
        DelegatedScriptCeiling {
            limits: ExecutorScriptLimits {
                allow_workspace_reads: allows_reads,
            },
            revision: "synthetic-revision".into(),
        }
    }

    #[test]
    fn child_cannot_gain_workspace_reads_by_changing_executors() {
        let workspace = WorkspaceScriptPolicySnapshot {
            master_enabled: true,
            script_policy_configured: true,
            scripts_enabled: true,
            script_defaults: ScriptDefaults::try_from(
                [(ScriptPermissionKey::ReadChat, ScriptPermissionValue::Allow)]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
            )
            .unwrap(),
            local_script_limits: ExecutorScriptLimits::default(),
            cli_defaults: Default::default(),
            policy_revision: "synthetic".into(),
        };
        let can_start = |source: bool, target: bool, child: &ScriptPermissions| {
            ceiling(source).permits_child(
                &ceiling(target),
                &workspace,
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
