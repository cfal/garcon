use std::collections::BTreeMap;

use garcon_contract::{
    chat_modes::PermissionMode,
    execution_defaults::execution_defaults_for_agent,
    settings::RemoteExecutionDefaults,
    start_selection::{
        ExplicitModes, RequestedModelSelection, RequestedStartSelection, ResolvedStartSelection,
        require_catalog_agent, resolve_start_selection,
    },
    workflows::{
        WorkflowAction, WorkflowActionKind, WorkflowBudget, WorkflowDiagnostic, WorkflowForkPair,
        WorkflowForkSupport, WorkflowPreviewAction, WorkflowProgram, WorkflowSettings,
        WorkflowSeverity, WorkflowTarget,
    },
};
use garcon_js::OptionalNullable;
use serde_json::Value;

pub(crate) struct PreviewContext<'a> {
    pub(crate) program: &'a WorkflowProgram,
    pub(crate) target: &'a WorkflowTarget,
    pub(crate) defaults: &'a RemoteExecutionDefaults,
    pub(crate) catalogs: &'a BTreeMap<String, Value>,
    pub(crate) budget: &'a WorkflowBudget,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedAction {
    pub(crate) action_id: String,
    pub(crate) kind: WorkflowActionKind,
    pub(crate) executor_id: String,
    pub(crate) project_path: String,
    pub(crate) selection: Option<(String, ResolvedStartSelection)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LaunchPreview {
    pub(crate) actions: Vec<WorkflowPreviewAction>,
    pub(crate) resolved: Vec<ResolvedAction>,
    pub(crate) fork_pairs: Vec<WorkflowForkPair>,
    pub(crate) requires_bypass_confirmation: bool,
    pub(crate) diagnostics: Vec<WorkflowDiagnostic>,
}

impl LaunchPreview {
    pub(crate) fn is_launchable(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity != WorkflowSeverity::Error)
            && self
                .fork_pairs
                .iter()
                .all(|pair| pair.status != WorkflowForkSupport::Refused)
    }
}

pub(crate) fn resolve_launch_preview(context: &PreviewContext<'_>) -> LaunchPreview {
    let mut preview = LaunchPreview {
        actions: Vec::new(),
        resolved: Vec::new(),
        fork_pairs: Vec::new(),
        requires_bypass_confirmation: false,
        diagnostics: Vec::new(),
    };
    for action in &context.program.actions {
        let Some((shown, resolved)) = resolve_action(context, action, &mut preview.diagnostics)
        else {
            continue;
        };
        if shown.settings.permission_mode.is_some_and(is_bypass) {
            preview.requires_bypass_confirmation = true;
        }
        preview.actions.push(shown);
        preview.resolved.push(resolved);
    }
    preview.fork_pairs = fork_pairs(context, &preview.resolved);
    preview
}

fn is_bypass(mode: PermissionMode) -> bool {
    matches!(
        mode,
        PermissionMode::ManualBypass | PermissionMode::BypassPermissions
    )
}

fn resolve_action(
    context: &PreviewContext<'_>,
    action: &WorkflowAction,
    diagnostics: &mut Vec<WorkflowDiagnostic>,
) -> Option<(WorkflowPreviewAction, ResolvedAction)> {
    let declared = &action.settings;
    let target = context.target;
    let mut inherited = Vec::new();
    let mut envelope = |field: &str, declared: &Option<String>, approved: &str| {
        match declared {
            None => inherited.push(field.to_owned()),
            Some(value) if value == approved => {}
            Some(_) => diagnostics.push(error(
                "workflow-target-override",
                format!(
                    "Action {} declares a {field} outside the launch target.",
                    action.id
                ),
            )),
        }
        approved.to_owned()
    };
    let executor_id = envelope("executorId", &declared.executor_id, &target.executor_id);
    let project_path = envelope("projectPath", &declared.project_path, &target.project_path);
    let mut shown = WorkflowSettings {
        executor_id: Some(executor_id.clone()),
        project_path: Some(project_path.clone()),
        ..WorkflowSettings::default()
    };
    let selection = match action.kind {
        WorkflowActionKind::Agent => {
            let agent_id = match &declared.agent_id {
                Some(agent_id) => agent_id.clone(),
                None => {
                    inherited.push("agentId".into());
                    target.agent_id.clone()
                }
            };
            let selection = resolve_agent(context, action, &agent_id, &mut inherited)
                .map_err(|message| diagnostics.push(error("workflow-agent-selection", message)))
                .ok()?;
            let model = &selection.model_selection;
            shown.agent_id = Some(agent_id.clone());
            shown.model = Some(model.model.clone());
            shown.api_provider_id = model.api_provider_id.clone();
            shown.model_endpoint_id = model.model_endpoint_id.clone();
            shown.permission_mode = Some(selection.permission_mode);
            shown.thinking_mode = Some(selection.thinking_mode);
            Some((agent_id, selection))
        }
        WorkflowActionKind::Shell | WorkflowActionKind::UserDecision => None,
    };
    let effectful = action.kind != WorkflowActionKind::UserDecision;
    let (shown_executor, shown_project) = if effectful {
        (shown.executor_id.clone(), shown.project_path.clone())
    } else {
        inherited.retain(|field| field != "executorId" && field != "projectPath");
        (None, None)
    };
    shown.executor_id = shown_executor;
    shown.project_path = shown_project;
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
        },
        ResolvedAction {
            action_id: action.id.clone(),
            kind: action.kind,
            executor_id,
            project_path,
            selection,
        },
    ))
}

fn resolve_agent(
    context: &PreviewContext<'_>,
    action: &WorkflowAction,
    agent_id: &str,
    inherited: &mut Vec<String>,
) -> Result<ResolvedStartSelection, String> {
    let declared = &action.settings;
    let catalog = context
        .catalogs
        .get(agent_id)
        .ok_or_else(|| format!("Agent {agent_id} is not available on the launch executor."))?;
    let agent = require_catalog_agent(catalog, agent_id).map_err(|error| error.message)?;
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
    let permission_mode = declared.permission_mode.unwrap_or_else(|| {
        inherited.push("permissionMode".into());
        execution_defaults_for_agent(Some(context.defaults), agent_id).permission_mode
    });
    if declared.thinking_mode.is_none() {
        inherited.push("thinkingMode".into());
    }
    resolve_start_selection(
        catalog,
        Some(context.defaults),
        &RequestedStartSelection {
            agent_id: agent_id.to_owned(),
            model_selection: RequestedModelSelection {
                provider_id: OptionalNullable::from(declared.api_provider_id.clone()),
                endpoint_id: declared.model_endpoint_id.clone(),
                model,
            },
            modes: ExplicitModes {
                permission_mode: Some(permission_mode),
                thinking_mode: declared.thinking_mode.map(|mode| mode.as_str().to_owned()),
            },
        },
    )
    .map_err(|error| format!("Action {}: {}", action.id, error.message))
}

fn fork_pairs(context: &PreviewContext<'_>, resolved: &[ResolvedAction]) -> Vec<WorkflowForkPair> {
    let by_id = resolved
        .iter()
        .map(|action| (action.action_id.as_str(), action))
        .collect::<BTreeMap<_, _>>();
    let mut pairs = Vec::new();
    for action in &context.program.actions {
        for source_id in &action.fork_sources {
            let (status, reason) = match (by_id.get(source_id.as_str()), by_id.get(action.id.as_str())) {
                (Some(source), Some(target)) => fork_support(context, source, target),
                _ => (
                    WorkflowForkSupport::Refused,
                    Some("The fork source or target could not be resolved.".to_owned()),
                ),
            };
            pairs.push(WorkflowForkPair {
                source_action_id: source_id.clone(),
                target_action_id: action.id.clone(),
                status,
                reason,
            });
        }
    }
    pairs
}

fn fork_support(
    context: &PreviewContext<'_>,
    source: &ResolvedAction,
    target: &ResolvedAction,
) -> (WorkflowForkSupport, Option<String>) {
    let refused = |reason: &str| (WorkflowForkSupport::Refused, Some(reason.to_owned()));
    let (Some((source_agent, source_selection)), Some((target_agent, target_selection))) =
        (&source.selection, &target.selection)
    else {
        return refused("Only agent actions can supply or receive a conversation checkpoint.");
    };
    if source_agent != target_agent {
        return refused("A fork cannot change the agent of its source.");
    }
    if source.executor_id != target.executor_id {
        return refused("A fork must run on the executor of its source.");
    }
    if source_selection.model_selection != target_selection.model_selection {
        return refused("A fork cannot change the model route of its source.");
    }
    if permission_rank(target_selection.permission_mode)
        > permission_rank(source_selection.permission_mode)
    {
        return refused("A fork cannot widen the permissions of its source.");
    }
    let agent = context
        .catalogs
        .get(source_agent)
        .and_then(|catalog| require_catalog_agent(catalog, source_agent).ok());
    let capability = |name: &str| {
        agent
            .as_ref()
            .is_some_and(|agent| agent.as_value()[name].as_bool() == Some(true))
    };
    if !capability("supportsFork") {
        return refused("The agent does not support native forks.");
    }
    if capability("supportsForkAtMessage") {
        (WorkflowForkSupport::Supported, None)
    } else {
        (
            WorkflowForkSupport::Unverified,
            Some("The checkpoint can be forked only while it is still the source's latest turn.".into()),
        )
    }
}

fn permission_rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Plan => 0,
        PermissionMode::Default => 1,
        PermissionMode::AcceptEdits => 2,
        PermissionMode::ManualBypass => 3,
        PermissionMode::BypassPermissions => 4,
    }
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
