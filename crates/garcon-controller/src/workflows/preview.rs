use std::collections::BTreeMap;

use garcon_contract::{
    script_permissions::ScriptLimit,
    settings::RemoteExecutionDefaults,
    start_selection::{
        ExplicitModes, PreviewStartSelection, RequestedModelSelection, RequestedStartSelection,
        ResolvedStartSelection, preview_start_selection, require_catalog_agent,
    },
    workflows::{
        WorkflowAction, WorkflowActionKind, WorkflowBudget, WorkflowControllerActions,
        WorkflowDiagnostic, WorkflowPreviewAction, WorkflowProgram, WorkflowSettings,
        WorkflowSeverity, WorkflowTarget,
    },
};
use garcon_js::OptionalNullable;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiteralAgent {
    pub(crate) agent_id: String,
    pub(crate) command_models: Vec<String>,
}

pub(crate) struct PreviewContext<'a> {
    pub(crate) program: &'a WorkflowProgram,
    pub(crate) target: &'a WorkflowTarget,
    pub(crate) defaults: &'a RemoteExecutionDefaults,
    pub(crate) catalogs: &'a BTreeMap<(String, String), Value>,
    pub(crate) literals: &'a BTreeMap<String, Result<LiteralAgent, String>>,
    pub(crate) literal_commands: &'a BTreeMap<(String, String), Vec<String>>,
    pub(crate) project_keys: &'a ProjectKeys,
    pub(crate) budget: &'a WorkflowBudget,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedAgent {
    pub(crate) agent_id: String,
    pub(crate) selection: ResolvedStartSelection,
    pub(crate) provider_revision: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedTarget {
    pub(crate) action_id: String,
    pub(crate) kind: WorkflowActionKind,
    pub(crate) executor_id: String,
    pub(crate) project_path: String,
    pub(crate) requested_project_path: String,
    pub(crate) agent: Option<ResolvedAgent>,
    pub(crate) script_permissions: Option<ScriptLimit>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedAction {
    pub(crate) target: ResolvedTarget,
    pub(crate) requires_bypass: bool,
}

pub(crate) type ForkCapabilities = BTreeMap<(String, String), bool>;
pub(crate) const WORKFLOW_SNAPSHOT_VERSION: u32 = 2;

pub(crate) fn approved_controller_actions(version: u32) -> Option<WorkflowControllerActions> {
    match version {
        WORKFLOW_SNAPSHOT_VERSION => Some(WorkflowControllerActions::workspace()),
        _ => None,
    }
}

pub(crate) type ProjectKeys = BTreeMap<(String, String), Result<String, String>>;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LaunchPreview {
    pub(crate) controller_actions: WorkflowControllerActions,
    pub(crate) actions: Vec<WorkflowPreviewAction>,
    pub(crate) resolved: Vec<ResolvedAction>,
    pub(crate) fork_capabilities: ForkCapabilities,
    pub(crate) requires_bypass_confirmation: bool,
    pub(crate) diagnostics: Vec<WorkflowDiagnostic>,
}

impl LaunchPreview {
    pub(crate) fn is_launchable(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity != WorkflowSeverity::Error)
    }
}

pub(crate) fn resolve_launch_preview(context: &PreviewContext<'_>) -> LaunchPreview {
    let mut preview = LaunchPreview {
        controller_actions: WorkflowControllerActions::workspace(),
        actions: Vec::new(),
        resolved: Vec::new(),
        fork_capabilities: fork_capabilities(context.catalogs),
        requires_bypass_confirmation: false,
        diagnostics: Vec::new(),
    };
    for action in &context.program.actions {
        if matches!(
            action.kind,
            WorkflowActionKind::GetTurn | WorkflowActionKind::ResumeAgent
        ) || executor_chosen_later(action)
        {
            preview.actions.push(WorkflowPreviewAction {
                action_id: action.id.clone(),
                kind: action.kind,
                settings: action.settings.clone(),
                inherited: Vec::new(),
                script: action.script.clone(),
                max_activations: if launches(action)
                    || action.kind == WorkflowActionKind::ResumeAgent
                {
                    context.budget.max_launches
                } else {
                    0
                },
                native_point_fork: None,
            });
            continue;
        }
        let before = preview.diagnostics.len();
        let Some((shown, resolved)) = resolve_action(context, action, &mut preview.diagnostics)
        else {
            for diagnostic in &mut preview.diagnostics[before..] {
                diagnostic.source.clone_from(&action.source);
            }
            continue;
        };
        preview.actions.push(shown);
        if !deferred(action) {
            preview.requires_bypass_confirmation |= resolved.requires_bypass;
            preview.resolved.push(resolved);
        }
    }
    let mut modes = preview
        .resolved
        .iter()
        .filter(|action| action.target.kind == WorkflowActionKind::Agent)
        .filter_map(|action| action.target.agent.as_ref())
        .map(|agent| agent.selection.permission_mode);
    if let Some(first) = modes.next()
        && modes.any(|mode| mode != first)
    {
        preview.diagnostics.push(WorkflowDiagnostic {
                severity: WorkflowSeverity::Warning,
                code: "workflow-mixed-fork-permissions".into(),
                message: "A compatible fork may carry history from an agent with fewer tool permissions into the approved destination with more permissions.".into(),
                source: None,
            });
    } else if preview
        .actions
        .iter()
        .any(|action| action.native_point_fork == Some(true))
    {
        preview.diagnostics.push(WorkflowDiagnostic {
                severity: WorkflowSeverity::Warning,
                code: "workflow-fork-inherits-history".into(),
                message: "A native point fork includes the captured source conversation, possibly from an existing chat with different permissions. It runs with the approved destination settings shown here.".into(),
                source: None,
            });
    }
    preview
}

pub(super) fn launches(action: &WorkflowAction) -> bool {
    matches!(
        action.kind,
        WorkflowActionKind::Agent | WorkflowActionKind::Shell
    )
}

pub(super) fn incompatible_project_default(
    action: &WorkflowAction,
    target: &WorkflowTarget,
) -> bool {
    launches(action)
        && !action.settings.dynamic_project
        && action.settings.project_path.is_none()
        && action
            .settings
            .executor_id
            .as_ref()
            .is_some_and(|id| id != &target.executor_id)
}

pub(super) fn executor_chosen_later(action: &WorkflowAction) -> bool {
    action.settings.dynamic_project
        && (action.settings.dynamic_model || action.settings.executor_id.is_none())
}

pub(super) fn deferred(action: &WorkflowAction) -> bool {
    action.settings.dynamic_model || action.settings.dynamic_project
}

fn resolve_action(
    context: &PreviewContext<'_>,
    action: &WorkflowAction,
    diagnostics: &mut Vec<WorkflowDiagnostic>,
) -> Option<(WorkflowPreviewAction, ResolvedAction)> {
    let declared = &action.settings;
    let target = context.target;
    if incompatible_project_default(action, target) {
        diagnostics.push(error(
            "workflow-project-executor",
            format!(
                "Action {} requires a project on its selected executor.",
                action.id
            ),
        ));
        return None;
    }
    let mut inherited = Vec::new();
    let mut defaulted = |field: &str, declared: &Option<String>, default: &str| match declared {
        Some(value) => value.clone(),
        None => {
            inherited.push(field.to_owned());
            default.to_owned()
        }
    };
    let executor_id = defaulted("executorId", &declared.executor_id, &target.executor_id);
    let requested_project_path =
        defaulted("projectPath", &declared.project_path, &target.project_path);
    let effectful = action.kind != WorkflowActionKind::UserDecision;
    let project_path = if effectful && !declared.dynamic_project {
        match context
            .project_keys
            .get(&(executor_id.clone(), requested_project_path.clone()))
        {
            Some(Ok(key)) => key.clone(),
            Some(Err(reason)) => {
                diagnostics.push(error(
                    "workflow-project-unavailable",
                    format!(
                        "Action {}: folder {requested_project_path} on executor {executor_id} is unavailable: {reason}.",
                        action.id
                    ),
                ));
                return None;
            }
            None => {
                diagnostics.push(error(
                    "workflow-project-unavailable",
                    format!(
                        "Action {}: folder {requested_project_path} on executor {executor_id} was not resolved.",
                        action.id
                    ),
                ));
                return None;
            }
        }
    } else {
        requested_project_path.clone()
    };
    let mut requires_bypass = false;
    let mut shown = WorkflowSettings {
        executor_id: Some(executor_id.clone()),
        project_path: Some(project_path.clone()),
        script_permissions: declared.script_permissions.clone(),
        ..WorkflowSettings::default()
    };
    let selection = match action.kind {
        WorkflowActionKind::Agent if declared.dynamic_model => {
            shown.dynamic_model = true;
            shown.agent_id.clone_from(&declared.agent_id);
            shown.permission_mode = declared.permission_mode;
            None
        }
        WorkflowActionKind::Agent => {
            let agent_id = match &declared.agent_id {
                Some(agent_id) => agent_id.clone(),
                None => {
                    inherited.push("agentId".into());
                    target.agent_id.clone()
                }
            };
            let (previewed, provider_revision) =
                resolve_agent(context, action, &executor_id, &agent_id, &mut inherited)
                    .map_err(|diagnostic| diagnostics.push(diagnostic))
                    .ok()?;
            requires_bypass = previewed.requires_bypass_confirmation();
            let selection = previewed.effective;
            let model = &selection.model_selection;
            shown.provider_revision = provider_revision;
            shown.agent_id = Some(agent_id.clone());
            shown.model = Some(model.model.clone());
            shown.api_provider_id = model.api_provider_id.clone();
            shown.model_endpoint_id = model.model_endpoint_id.clone();
            shown.permission_mode = Some(selection.permission_mode);
            shown.thinking_mode = Some(selection.thinking_mode);
            Some(ResolvedAgent {
                agent_id,
                selection,
                provider_revision,
            })
        }
        WorkflowActionKind::Shell => {
            let (previewed, agent_id) = resolve_literal(context, action, &executor_id)
                .map_err(|message| diagnostics.push(error("workflow-shell-selection", message)))
                .ok()?;
            requires_bypass = previewed.requires_bypass_confirmation();
            let selection = previewed.effective;
            inherited.push("model".into());
            shown.agent_id = Some(agent_id.clone());
            shown.model = Some(selection.model_selection.model.clone());
            shown.permission_mode = Some(selection.permission_mode);
            shown.thinking_mode = Some(selection.thinking_mode);
            Some(ResolvedAgent {
                agent_id,
                selection,
                provider_revision: None,
            })
        }
        WorkflowActionKind::UserDecision => None,
        WorkflowActionKind::GetTurn | WorkflowActionKind::ResumeAgent => return None,
    };
    let script_permissions = shown.script_permissions.clone();
    let (shown_executor, shown_project) = if effectful {
        (shown.executor_id.clone(), shown.project_path.clone())
    } else {
        inherited.retain(|field| field != "executorId" && field != "projectPath");
        (None, None)
    };
    shown.executor_id = shown_executor;
    shown.project_path = shown_project;
    if declared.dynamic_project {
        inherited.retain(|field| field != "projectPath");
        shown.dynamic_project = true;
        shown.project_path = None;
    }
    let native_point_fork = (action.kind == WorkflowActionKind::Agent && !declared.dynamic_model)
        .then(|| {
            selection.as_ref().is_some_and(|agent| {
                context
                    .catalogs
                    .get(&(executor_id.clone(), agent.agent_id.clone()))
                    .is_some_and(|catalog| supports_native_point(catalog, &agent.agent_id))
            })
        });
    Some((
        WorkflowPreviewAction {
            action_id: action.id.clone(),
            kind: action.kind,
            settings: shown,
            inherited,
            script: action.script.clone(),
            max_activations: if effectful {
                context.budget.max_launches
            } else {
                0
            },
            native_point_fork,
        },
        ResolvedAction {
            target: ResolvedTarget {
                action_id: action.id.clone(),
                kind: action.kind,
                executor_id,
                project_path,
                requested_project_path,
                agent: selection,
                script_permissions,
            },
            requires_bypass,
        },
    ))
}

fn resolve_literal(
    context: &PreviewContext<'_>,
    action: &WorkflowAction,
    executor_id: &str,
) -> Result<(PreviewStartSelection, String), String> {
    let literal = context
        .literals
        .get(executor_id)
        .ok_or_else(|| format!("Executor {executor_id} has no literal Shell integration."))?
        .clone()?;
    let catalog = context
        .catalogs
        .get(&(executor_id.to_owned(), literal.agent_id.clone()))
        .ok_or_else(|| format!("The Shell catalog is not available on executor {executor_id}."))?;
    let agent = require_catalog_agent(catalog, &literal.agent_id).map_err(|error| error.message)?;
    let offered = agent.as_value()["models"]
        .as_array()
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model["value"].as_str())
                .filter(|model| {
                    literal
                        .command_models
                        .iter()
                        .any(|command| command == model)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let default = agent.as_value()["defaultModel"].as_str();
    let model = default
        .filter(|model| offered.contains(model))
        .or_else(|| offered.first().copied())
        .ok_or_else(|| {
            format!(
                "Action {}: executor {executor_id} offers no Shell command mode.",
                action.id
            )
        })?
        .to_owned();
    let selection = preview_start_selection(
        catalog,
        Some(context.defaults),
        &RequestedStartSelection {
            agent_id: literal.agent_id.clone(),
            model_selection: RequestedModelSelection {
                provider_id: OptionalNullable::ABSENT,
                endpoint_id: None,
                model,
            },
            modes: ExplicitModes::default(),
        },
    )
    .map_err(|error| format!("Action {}: {}", action.id, error.message))?;
    Ok((selection, literal.agent_id))
}

fn resolve_agent(
    context: &PreviewContext<'_>,
    action: &WorkflowAction,
    executor_id: &str,
    agent_id: &str,
    inherited: &mut Vec<String>,
) -> Result<(PreviewStartSelection, Option<i64>), WorkflowDiagnostic> {
    let selection_error = |message: String| error("workflow-agent-selection", message);
    let declared = &action.settings;
    let catalog = context
        .catalogs
        .get(&(executor_id.to_owned(), agent_id.to_owned()))
        .ok_or_else(|| {
            selection_error(format!(
                "Agent {agent_id} is not available on executor {executor_id}."
            ))
        })?;
    let agent =
        require_catalog_agent(catalog, agent_id).map_err(|error| selection_error(error.message))?;
    let model = match &declared.model {
        Some(model) => model.clone(),
        None => {
            inherited.push("model".into());
            agent.as_value()["defaultModel"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        }
    };
    let literal = context
        .literal_commands
        .get(&(executor_id.to_owned(), agent_id.to_owned()));
    if let Some(commands) = literal {
        let (code, behavior) = if commands.contains(&model) {
            ("workflow-agent-command-mode", "runs literal Shell commands")
        } else {
            (
                "workflow-agent-literal",
                "is a literal integration, not a conversational agent",
            )
        };
        return Err(error(
            code,
            format!(
                "Action {}: agent {agent_id} in mode {model} on executor {executor_id} {behavior}; declare a Shell action for commands or use a conversational agent.",
                action.id
            ),
        ));
    }
    if agent.as_value()["executionPolicy"].as_str() == Some(LITERAL_EXECUTION_POLICY) {
        return Err(error(
            "workflow-agent-literal",
            format!(
                "Action {}: agent {agent_id} in mode {model} on executor {executor_id} is a literal integration, not a conversational agent; declare a Shell action for commands or use a conversational agent.",
                action.id
            ),
        ));
    }
    if declared.thinking_mode.is_none() {
        inherited.push("thinkingMode".into());
    }
    let (selection, provider_revision) =
        model_route(catalog, context.defaults, agent_id, model, declared).map_err(|message| {
            selection_error(format!(
                "Action {} on executor {executor_id}: {message}",
                action.id
            ))
        })?;
    if selection.permission_mode_inherited {
        inherited.push("permissionMode".into());
    }
    Ok((selection, provider_revision))
}

pub(super) fn model_route(
    catalog: &Value,
    defaults: &RemoteExecutionDefaults,
    agent_id: &str,
    model: String,
    declared: &WorkflowSettings,
) -> Result<(PreviewStartSelection, Option<i64>), String> {
    let selection = preview_start_selection(
        catalog,
        Some(defaults),
        &RequestedStartSelection {
            agent_id: agent_id.to_owned(),
            model_selection: RequestedModelSelection {
                provider_id: OptionalNullable::from(declared.api_provider_id.clone()),
                endpoint_id: declared.model_endpoint_id.clone(),
                model,
            },
            modes: ExplicitModes {
                permission_mode: declared.permission_mode,
                thinking_mode: declared.thinking_mode.map(|mode| mode.as_str().to_owned()),
            },
        },
    )
    .map_err(|error| error.message)?;
    let route = &selection.effective.model_selection;
    if declared.model.is_some() && declared.api_provider_id != route.api_provider_id
        || declared.model_endpoint_id.is_some()
            && declared.model_endpoint_id != route.model_endpoint_id
    {
        return Err("The selected provider route is unavailable.".into());
    }
    let provider_revision = route
        .api_provider_id
        .as_deref()
        .map(|id| {
            catalog["catalog"]["apiProviders"]
                .as_array()
                .and_then(|providers| {
                    providers
                        .iter()
                        .find(|entry| entry["id"].as_str() == Some(id))
                })
                .and_then(|entry| entry["revision"].as_i64())
                .ok_or("The selected provider revision is unavailable.")
        })
        .transpose()?;
    Ok((selection, provider_revision))
}

const LITERAL_EXECUTION_POLICY: &str = "literal";

fn fork_capabilities(catalogs: &BTreeMap<(String, String), Value>) -> ForkCapabilities {
    catalogs
        .iter()
        .map(|((executor_id, agent_id), catalog)| {
            let capable = supports_native_point(catalog, agent_id);
            ((executor_id.clone(), agent_id.clone()), capable)
        })
        .collect()
}

fn supports_native_point(catalog: &Value, agent_id: &str) -> bool {
    require_catalog_agent(catalog, agent_id).is_ok_and(|agent| {
        let flag = |name: &str| agent.as_value()[name].as_bool() == Some(true);
        flag("supportsFork") && flag("supportsForkAtMessage")
    })
}

fn error(code: &str, message: String) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: code.to_owned(),
        message,
        source: None,
    }
}

#[cfg(test)]
mod tests;
