use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::{
    chat_modes::PermissionMode,
    script_permissions::ScriptPermissions,
    settings::RemoteExecutionDefaults,
    start_selection::{
        ExplicitModes, PreviewStartSelection, RequestedModelSelection, RequestedStartSelection,
        ResolvedStartSelection, preview_start_selection, require_catalog_agent,
    },
    workflows::{
        WorkflowAction, WorkflowActionKind, WorkflowBudget, WorkflowDiagnostic, WorkflowForkPair,
        WorkflowForkSupport, WorkflowPreviewAction, WorkflowProgram, WorkflowSemanticsVersion,
        WorkflowSettings, WorkflowSeverity, WorkflowTarget,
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
    pub(crate) semantics: WorkflowSemanticsVersion,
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
    pub(crate) script_permissions: Option<ScriptPermissions>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedAction {
    pub(crate) target: ResolvedTarget,
    pub(crate) requires_bypass: bool,
}

pub(crate) const MAX_FORK_PAIRS: usize = 1_024;
pub(crate) const MAX_FORK_PAIR_BYTES: usize = 256 << 10;
const FORK_PAIR_DETAIL_BYTES: usize = 128;

pub(crate) type ForkCapabilities = BTreeMap<(String, String), bool>;
pub(crate) type ProjectKeys = BTreeMap<(String, String), Result<String, String>>;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LaunchPreview {
    pub(crate) actions: Vec<WorkflowPreviewAction>,
    pub(crate) resolved: Vec<ResolvedAction>,
    pub(crate) fork_pairs: Vec<WorkflowForkPair>,
    pub(crate) fork_capabilities: ForkCapabilities,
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
        fork_capabilities: fork_capabilities(context.catalogs),
        requires_bypass_confirmation: false,
        diagnostics: Vec::new(),
    };
    for action in &context.program.actions {
        let Some((shown, resolved)) = resolve_action(context, action, &mut preview.diagnostics)
        else {
            continue;
        };
        preview.requires_bypass_confirmation |= resolved.requires_bypass;
        preview.actions.push(shown);
        preview.resolved.push(resolved);
    }
    if context.semantics.is_v1() {
        match declared_fork_pairs(context.program) {
            Ok(declared) => {
                preview.fork_pairs =
                    fork_pairs(&declared, &preview.resolved, &preview.fork_capabilities);
            }
            Err(diagnostic) => preview.diagnostics.push(diagnostic),
        }
    } else {
        let modes: BTreeSet<_> = preview
            .resolved
            .iter()
            .filter_map(|action| {
                (action.target.kind == WorkflowActionKind::Agent)
                    .then_some(action.target.agent.as_ref()?.selection.permission_mode)
            })
            .map(permission_rank)
            .collect();
        if modes.len() > 1 {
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
    }
    preview
}

fn resolve_action(
    context: &PreviewContext<'_>,
    action: &WorkflowAction,
    diagnostics: &mut Vec<WorkflowDiagnostic>,
) -> Option<(WorkflowPreviewAction, ResolvedAction)> {
    let declared = &action.settings;
    let target = context.target;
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
    let project_path = if effectful {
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
    let native_point_fork =
        (!context.semantics.is_v1() && action.kind == WorkflowActionKind::Agent).then(|| {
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
    let selection = preview_start_selection(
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
                permission_mode: declared.permission_mode,
                thinking_mode: declared.thinking_mode.map(|mode| mode.as_str().to_owned()),
            },
        },
    )
    .map_err(|error| selection_error(format!("Action {}: {}", action.id, error.message)))?;
    if selection.permission_mode_inherited {
        inherited.push("permissionMode".into());
    }
    let provider_revision = selection
        .effective
        .model_selection
        .api_provider_id
        .as_deref()
        .and_then(|provider| {
            catalog["catalog"]["apiProviders"]
                .as_array()?
                .iter()
                .find(|entry| entry["id"].as_str() == Some(provider))?["revision"]
                .as_i64()
        });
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

struct DeclaredForkPair<'a> {
    source: &'a str,
    target: &'a str,
}

fn declared_fork_pairs(
    program: &WorkflowProgram,
) -> Result<Vec<DeclaredForkPair<'_>>, WorkflowDiagnostic> {
    let declared = program.actions.iter().fold(0usize, |count, action| {
        count.saturating_add(action.fork_sources.len())
    });
    if declared > MAX_FORK_PAIRS {
        return Err(error(
            "workflow-fork-pairs-limit",
            format!(
                "The workflow declares {declared} fork sources; at most {MAX_FORK_PAIRS} can be previewed."
            ),
        ));
    }
    let bytes = program
        .actions
        .iter()
        .flat_map(|action| {
            action
                .fork_sources
                .iter()
                .map(|source| source.len() + action.id.len() + FORK_PAIR_DETAIL_BYTES)
        })
        .fold(0usize, usize::saturating_add);
    if bytes > MAX_FORK_PAIR_BYTES {
        return Err(error(
            "workflow-fork-pairs-limit",
            format!(
                "The workflow's fork pairs need {bytes} bytes of detail; at most {MAX_FORK_PAIR_BYTES} can be previewed."
            ),
        ));
    }
    let mut pairs = Vec::with_capacity(declared);
    for action in &program.actions {
        let mut seen = BTreeSet::new();
        for source in &action.fork_sources {
            if seen.insert(source.as_str()) {
                pairs.push(DeclaredForkPair {
                    source,
                    target: &action.id,
                });
            }
        }
    }
    Ok(pairs)
}

fn fork_pairs(
    declared: &[DeclaredForkPair<'_>],
    resolved: &[ResolvedAction],
    capabilities: &ForkCapabilities,
) -> Vec<WorkflowForkPair> {
    let by_id = resolved
        .iter()
        .map(|action| (action.target.action_id.as_str(), &action.target))
        .collect::<BTreeMap<_, _>>();
    declared
        .iter()
        .map(|pair| {
            let (status, reason) = match (by_id.get(pair.source), by_id.get(pair.target)) {
                (Some(source), Some(target)) => fork_support(capabilities, source, target),
                _ => refused("The fork source or target could not be resolved."),
            };
            WorkflowForkPair {
                source_action_id: pair.source.to_owned(),
                target_action_id: pair.target.to_owned(),
                status,
                reason: reason.map(str::to_owned),
            }
        })
        .collect()
}

fn refused(reason: &'static str) -> (WorkflowForkSupport, Option<&'static str>) {
    (WorkflowForkSupport::Refused, Some(reason))
}

fn fork_support(
    capabilities: &ForkCapabilities,
    source: &ResolvedTarget,
    target: &ResolvedTarget,
) -> (WorkflowForkSupport, Option<&'static str>) {
    let (
        Some(ResolvedAgent {
            agent_id: source_agent,
            selection: source_selection,
            ..
        }),
        Some(ResolvedAgent {
            agent_id: target_agent,
            selection: target_selection,
            ..
        }),
    ) = (&source.agent, &target.agent)
    else {
        return refused("Only agent actions can supply or receive a conversation checkpoint.");
    };
    if source.kind != WorkflowActionKind::Agent || target.kind != WorkflowActionKind::Agent {
        return refused("Only agent actions can supply or receive a conversation checkpoint.");
    }
    if source_agent != target_agent {
        return refused("A fork cannot change the agent of its source.");
    }
    if source.executor_id != target.executor_id {
        return refused("A fork must run on the executor of its source.");
    }
    if source.project_path != target.project_path {
        return refused("A fork must use the folder of its source.");
    }
    if source_selection.model_selection != target_selection.model_selection {
        return refused("A fork cannot change the model route of its source.");
    }
    if permission_rank(target_selection.permission_mode)
        > permission_rank(source_selection.permission_mode)
    {
        return refused("A fork cannot widen the permissions of its source.");
    }
    let capable = capabilities
        .get(&(source.executor_id.clone(), source_agent.clone()))
        .copied()
        .unwrap_or(false);
    if !capable {
        return refused("The agent cannot fork a conversation at a specific turn.");
    }
    (WorkflowForkSupport::Supported, None)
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
