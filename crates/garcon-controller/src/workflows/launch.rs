use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_contract::{
    settings::RemoteExecutionDefaults,
    start_selection::ResolvedStartSelection,
    workflows::{
        WorkflowActionKind, WorkflowBudget, WorkflowData, WorkflowDiagnostic, WorkflowFieldType,
        WorkflowForkPair, WorkflowPreviewResponse, WorkflowProgram, WorkflowSeverity,
        WorkflowTarget, workflow_data_digest, workflow_json_digest,
    },
};
use garcon_execution::agent_start_selection_service::AgentStartSelectionService;
use garcon_stores::{settings::SettingsStore, workflows::records::RunTargets};
use garcon_workflows::SEMANTICS_VERSION;
use serde::Serialize;
use serde_json::Value;

use super::preview::{
    LaunchPreview, PreviewContext, ResolvedAction, ResolvedTarget, resolve_launch_preview,
};

#[async_trait(?Send)]
pub(crate) trait LaunchContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults;
    async fn catalog(&self, executor_id: &str, agent_id: &str) -> Option<Value>;
}

pub(crate) struct WorkspaceLaunchContext {
    pub(crate) settings: Rc<SettingsStore>,
    pub(crate) selection: Rc<AgentStartSelectionService>,
}

#[async_trait(?Send)]
impl LaunchContext for WorkspaceLaunchContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults {
        self.settings.snapshot().execution_defaults.clone()
    }

    async fn catalog(&self, executor_id: &str, agent_id: &str) -> Option<Value> {
        let catalog = self
            .selection
            .catalog(agent_id, Some(executor_id))
            .await
            .ok()?;
        serde_json::to_value(catalog).ok()
    }
}

pub(crate) struct LaunchRequest<'a> {
    pub(crate) program: &'a WorkflowProgram,
    pub(crate) bundle_digest: &'a str,
    pub(crate) target: &'a WorkflowTarget,
    pub(crate) inputs: &'a WorkflowData,
    pub(crate) budget: &'a WorkflowBudget,
}

pub(crate) struct LaunchPlan {
    pub(crate) preview: LaunchPreview,
    pub(crate) inputs_digest: String,
    launch_identity: String,
}

impl LaunchPlan {
    pub(crate) fn is_launchable(&self) -> bool {
        self.preview.is_launchable()
    }

    pub(crate) fn targets(&self) -> RunTargets {
        let mut targets = RunTargets::default();
        for action in &self.preview.resolved {
            if action.target.kind == WorkflowActionKind::UserDecision {
                continue;
            }
            targets.executors.insert(action.target.executor_id.clone());
            if let Some(provider) = action
                .target
                .agent
                .as_ref()
                .and_then(|agent| agent.selection.model_selection.api_provider_id.clone())
            {
                targets.api_providers.insert(provider);
            }
        }
        targets
    }

    pub(crate) fn action(&self, action_id: &str) -> Option<&ResolvedTarget> {
        self.preview
            .resolved
            .iter()
            .map(|action| &action.target)
            .find(|target| target.action_id == action_id)
    }

    pub(crate) fn preview_digest(&self, budget: &WorkflowBudget) -> String {
        workflow_json_digest(serde_json::json!({
            "launchIdentity": self.launch_identity,
            "maxLaunches": budget.max_launches,
        }))
    }

    pub(crate) fn extension_digest(
        &self,
        run_id: &str,
        journal_version: u64,
        budget: &WorkflowBudget,
    ) -> String {
        workflow_json_digest(serde_json::json!({
            "launchIdentity": self.launch_identity,
            "operation": "extend-budget",
            "runId": run_id,
            "journalVersion": journal_version,
            "maxLaunches": budget.max_launches,
        }))
    }

    pub(crate) fn response(
        &self,
        preview_digest: String,
        bundle_digest: &str,
        budget: &WorkflowBudget,
    ) -> WorkflowPreviewResponse {
        WorkflowPreviewResponse {
            preview_digest,
            bundle_digest: bundle_digest.to_owned(),
            inputs_digest: self.inputs_digest.clone(),
            semantics_version: SEMANTICS_VERSION.to_owned(),
            actions: self.preview.actions.clone(),
            fork_pairs: self.preview.fork_pairs.clone(),
            requires_bypass_confirmation: self.preview.requires_bypass_confirmation,
            budget: budget.clone(),
            diagnostics: self.preview.diagnostics.clone(),
        }
    }
}

pub(crate) async fn plan_launch(
    context: &dyn LaunchContext,
    request: &LaunchRequest<'_>,
) -> LaunchPlan {
    let mut catalogs = BTreeMap::new();
    for pair in agent_targets(request.program, request.target) {
        if let Some(catalog) = context.catalog(&pair.0, &pair.1).await {
            catalogs.insert(pair, catalog);
        }
    }
    let defaults = context.execution_defaults();
    let mut preview = resolve_launch_preview(&PreviewContext {
        program: request.program,
        target: request.target,
        defaults: &defaults,
        catalogs: &catalogs,
        budget: request.budget,
    });
    preview
        .diagnostics
        .extend(check_inputs(request.program, request.inputs));
    let inputs_digest = workflow_data_digest(request.inputs);
    let launch_identity = launch_identity_digest(
        request.bundle_digest,
        &inputs_digest,
        request.target,
        &preview.resolved,
        &preview.fork_pairs,
    );
    LaunchPlan {
        preview,
        inputs_digest,
        launch_identity,
    }
}

fn agent_targets(program: &WorkflowProgram, target: &WorkflowTarget) -> BTreeSet<(String, String)> {
    program
        .actions
        .iter()
        .filter(|action| action.kind == WorkflowActionKind::Agent)
        .map(|action| {
            (
                action
                    .settings
                    .executor_id
                    .clone()
                    .unwrap_or_else(|| target.executor_id.clone()),
                action
                    .settings
                    .agent_id
                    .clone()
                    .unwrap_or_else(|| target.agent_id.clone()),
            )
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LaunchIdentity<'a> {
    semantics_version: &'a str,
    bundle_digest: &'a str,
    inputs_digest: &'a str,
    target: &'a WorkflowTarget,
    actions: Vec<ActionIdentity<'a>>,
    fork_pairs: &'a [WorkflowForkPair],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionIdentity<'a> {
    action_id: &'a str,
    kind: WorkflowActionKind,
    executor_id: &'a str,
    project_path: &'a str,
    agent_id: Option<&'a str>,
    selection: Option<&'a ResolvedStartSelection>,
    provider_revision: Option<i64>,
}

fn launch_identity_digest(
    bundle_digest: &str,
    inputs_digest: &str,
    target: &WorkflowTarget,
    resolved: &[ResolvedAction],
    fork_pairs: &[WorkflowForkPair],
) -> String {
    let identity = LaunchIdentity {
        semantics_version: SEMANTICS_VERSION,
        bundle_digest,
        inputs_digest,
        target,
        actions: resolved
            .iter()
            .map(|action| {
                let agent = action.target.agent.as_ref();
                ActionIdentity {
                    action_id: &action.target.action_id,
                    kind: action.target.kind,
                    executor_id: &action.target.executor_id,
                    project_path: &action.target.project_path,
                    agent_id: agent.map(|agent| agent.agent_id.as_str()),
                    selection: agent.map(|agent| &agent.selection),
                    provider_revision: agent.and_then(|agent| agent.provider_revision),
                }
            })
            .collect(),
        fork_pairs,
    };
    workflow_json_digest(serde_json::to_value(&identity).unwrap_or(Value::Null))
}

fn check_inputs(program: &WorkflowProgram, inputs: &WorkflowData) -> Vec<WorkflowDiagnostic> {
    let mut diagnostics = Vec::new();
    for (name, field) in &program.inputs {
        let matches = match (field, inputs.get(name)) {
            (_, None) => false,
            (WorkflowFieldType::Text, Some(value)) => value.is_string(),
            (WorkflowFieldType::Number, Some(value)) => value.is_number(),
            (WorkflowFieldType::Boolean, Some(value)) => value.is_boolean(),
            (WorkflowFieldType::Json, Some(_)) => true,
        };
        if !matches {
            diagnostics.push(input_error(format!(
                "Input {name} is missing or is not of the declared type."
            )));
        }
    }
    for name in inputs.keys() {
        if !program.inputs.contains_key(name) {
            diagnostics.push(input_error(format!("Input {name} is not declared.")));
        }
    }
    diagnostics
}

fn input_error(message: String) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: "workflow-input-invalid".into(),
        message,
        source: None,
    }
}

#[cfg(test)]
mod tests;
