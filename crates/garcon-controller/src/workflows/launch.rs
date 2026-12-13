use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::subscription::Subscription;
use garcon_contract::error_codes::ErrorCode;
use garcon_contract::project_resolution::ProjectResolution;
use garcon_contract::{
    settings::RemoteExecutionDefaults,
    start_selection::ResolvedStartSelection,
    workflows::{
        WORKFLOW_DATA_MAX_DEPTH, WorkflowAction, WorkflowActionKind, WorkflowBudget, WorkflowData,
        WorkflowDiagnostic, WorkflowFieldError, WorkflowFieldProblem, WorkflowPreviewResponse,
        WorkflowProgram, WorkflowSemanticsVersion, WorkflowSeverity, WorkflowTarget,
        workflow_json_digest, workflow_record_errors,
    },
};
use garcon_execution::agent_start_selection_service::AgentStartSelectionService;
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorCallOptions;
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};
use garcon_stores::workflows::records::RunSnapshot;
use garcon_stores::{
    api_providers::access::ApiProviderAccess,
    settings::{SettingsChange, SettingsStore},
    workflows::records::RunTargets,
};
use serde::Serialize;
use serde_json::Value;
use tokio::time::Instant;

use super::driver::ports::{AdmissionGeneration, ApprovedLaunch, LaunchAdmission, LaunchCheck};
use super::errors::{conflict, consent_required, not_found, preview_changed};
use super::preview::{
    ForkCapabilities, LaunchPreview, LiteralAgent, PreviewContext, ProjectKeys, ResolvedAction,
    ResolvedTarget, resolve_launch_preview,
};

pub(crate) enum ProjectLookupError {
    ExecutorUnavailable(String),
    InvalidFolder(String),
}

#[async_trait(?Send)]
pub(crate) trait LaunchContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults;
    fn executor_ready(&self, executor_id: &str) -> bool;
    fn script_ready(&self, executor_id: &str) -> bool;
    async fn refresh_script_ready(&self, executor_id: &str) -> bool {
        self.script_ready(executor_id)
    }
    fn generation(&self) -> AdmissionGeneration;
    fn literal_agent(&self, executor_id: &str) -> Result<LiteralAgent, String>;
    fn literal_commands(&self, executor_id: &str, agent_id: &str) -> Option<Vec<String>>;
    async fn project_key(
        &self,
        executor_id: &str,
        requested: &str,
        timeout: Duration,
    ) -> Result<String, ProjectLookupError>;
    async fn catalog(&self, executor_id: &str, agent_id: &str) -> Option<Value>;
}

pub(crate) struct WorkspaceLaunchContext {
    pub(crate) settings: Rc<SettingsStore>,
    pub(crate) selection: Rc<AgentStartSelectionService>,
    pub(crate) executors: Rc<ExecutorManager>,
    pub(crate) directory: Rc<AgentDirectory>,
    pub(crate) generations: AdmissionGenerations,
}

#[derive(Default)]
struct Counters {
    settings: Cell<u64>,
    executor: Cell<u64>,
    grants: Cell<u64>,
    providers: Cell<u64>,
}

pub(crate) struct AdmissionGenerations {
    counters: Rc<Counters>,
    _subscriptions: [Subscription; 5],
}

impl AdmissionGenerations {
    pub(crate) fn attach(
        settings: &SettingsStore,
        providers: &ApiProviderAccess,
        executors: &ExecutorManager,
    ) -> Self {
        let counters = Rc::new(Counters::default());
        let bump = |select: fn(&Counters) -> &Cell<u64>| {
            let counters = counters.clone();
            move || {
                let counter = select(&counters);
                counter.set(counter.get().wrapping_add(1));
            }
        };
        let settings_changed = bump(|counters| &counters.settings);
        let providers_changed = bump(|counters| &counters.providers);
        let grants_changed = bump(|counters| &counters.grants);
        let executor_changed = bump(|counters| &counters.executor);
        let availability_changed = bump(|counters| &counters.executor);
        Self {
            _subscriptions: [
                settings.on_change(Rc::new(move |change| {
                    if matches!(change, SettingsChange::RemoteSettings) {
                        settings_changed();
                    }
                    Ok(())
                })),
                providers.store.on_changed(Rc::new(move || {
                    providers_changed();
                    Ok(())
                })),
                providers.assignments.on_changed(Rc::new(move || {
                    grants_changed();
                    Ok(())
                })),
                executors.on_changed(Rc::new(executor_changed)),
                executors.on_availability_changed(Rc::new(move |_, _| availability_changed())),
            ],
            counters,
        }
    }

    fn current(&self) -> AdmissionGeneration {
        AdmissionGeneration {
            settings: self.counters.settings.get(),
            executor: self.counters.executor.get(),
            grants: self.counters.grants.get(),
            providers: self.counters.providers.get(),
        }
    }
}

#[async_trait(?Send)]
impl LaunchContext for WorkspaceLaunchContext {
    fn execution_defaults(&self) -> RemoteExecutionDefaults {
        self.settings.snapshot().execution_defaults.clone()
    }

    async fn refresh_script_ready(&self, executor_id: &str) -> bool {
        self.executors.refresh_script_ready(executor_id).await
    }

    fn script_ready(&self, executor_id: &str) -> bool {
        self.executors.is_script_ready(executor_id)
    }
    fn executor_ready(&self, executor_id: &str) -> bool {
        self.executors.is_ready(executor_id)
    }

    fn generation(&self) -> AdmissionGeneration {
        self.generations.current()
    }

    async fn project_key(
        &self,
        executor_id: &str,
        requested: &str,
        timeout: Duration,
    ) -> Result<String, ProjectLookupError> {
        let resolution =
            self.executors
                .inspect_project(
                    requested.to_owned(),
                    Some(executor_id),
                    Some(project_lookup_options(timeout).map_err(|reason| {
                        ProjectLookupError::ExecutorUnavailable(reason.into())
                    })?),
                )
                .await
                .map_err(|error| ProjectLookupError::ExecutorUnavailable(error.to_string()))?;
        match resolution {
            ProjectResolution::Available {
                effective_project_key,
            } => Ok(effective_project_key),
            ProjectResolution::Unavailable { reason } => Err(ProjectLookupError::InvalidFolder(
                reason.as_str().to_owned(),
            )),
        }
    }

    fn literal_commands(&self, executor_id: &str, agent_id: &str) -> Option<Vec<String>> {
        let integration = self.directory.get(agent_id, Some(executor_id))?;
        Some(
            integration
                .literal_execution
                .as_ref()?
                .command_models
                .clone(),
        )
    }

    fn literal_agent(&self, executor_id: &str) -> Result<LiteralAgent, String> {
        let integrations = self
            .directory
            .list(Some(executor_id))
            .map_err(|error| format!("Executor {executor_id} is unavailable: {error}"))?;
        let mut literal = integrations.iter().filter_map(|integration| {
            Some(LiteralAgent {
                agent_id: integration.descriptor.id.clone(),
                command_models: integration
                    .literal_execution
                    .as_ref()?
                    .command_models
                    .clone(),
            })
        });
        match (literal.next(), literal.next()) {
            (Some(agent), None) => Ok(agent),
            (None, _) => Err(format!(
                "Executor {executor_id} has no literal Shell integration."
            )),
            (Some(_), Some(_)) => Err(format!(
                "Executor {executor_id} has more than one literal Shell integration."
            )),
        }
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
    pub(crate) semantics: WorkflowSemanticsVersion,
    pub(crate) bundle_digest: &'a str,
    pub(crate) inputs_digest: &'a str,
    pub(crate) target: &'a WorkflowTarget,
    pub(crate) inputs: &'a WorkflowData,
    pub(crate) budget: &'a WorkflowBudget,
}

pub(crate) struct LaunchPlan {
    executor_unavailable: bool,
    pub(crate) preview: LaunchPreview,
    pub(crate) inputs_digest: String,
    launch_identity: String,
    semantics: WorkflowSemanticsVersion,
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

    pub(crate) fn action(&self, action_id: &str) -> Option<&ResolvedAction> {
        self.preview
            .resolved
            .iter()
            .find(|action| action.target.action_id == action_id)
    }

    pub(crate) fn preview_digest(&self, budget: &WorkflowBudget) -> String {
        workflow_json_digest(serde_json::json!({
            "launchIdentity": self.launch_identity,
            "maxLaunches": budget.max_launches,
        }))
    }

    pub(crate) fn trigger_preview_digest(
        &self,
        definition_id: &str,
        revision: u32,
        bundle_digest: &str,
        target: &WorkflowTarget,
        budget: &WorkflowBudget,
    ) -> Result<String, serde_json::Error> {
        let identity = launch_identity_digest(
            self.semantics,
            bundle_digest,
            None,
            target,
            &self.preview.resolved,
            &self.preview.fork_capabilities,
        )?;
        Ok(workflow_json_digest(serde_json::json!({
            "definitionId": definition_id,
            "revision": revision,
            "target": target,
            "launchIdentity": identity,
            "maxLaunches": budget.max_launches,
        })))
    }

    pub(crate) fn is_trigger_safe(&self) -> bool {
        let selection = self
            .preview
            .resolved
            .iter()
            .filter_map(|action| {
                (action.target.kind == WorkflowActionKind::Agent)
                    .then_some(action.target.agent.as_ref()?.selection.permission_mode)
            })
            .collect::<Vec<_>>();
        self.is_launchable()
            && !self.preview.requires_bypass_confirmation
            && selection
                .first()
                .is_none_or(|first| selection.iter().all(|mode| mode == first))
            && self.preview.resolved.iter().all(|action| {
                action
                    .target
                    .script_permissions
                    .as_ref()
                    .is_none_or(|permissions| {
                        permissions.mode()
                            == garcon_contract::script_permissions::ScriptPermissionMode::Off
                    })
            })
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
            preview_digest: if self.is_launchable() {
                preview_digest
            } else {
                String::new()
            },
            bundle_digest: bundle_digest.to_owned(),
            inputs_digest: self.inputs_digest.clone(),
            semantics_version: self.semantics.as_str().to_owned(),
            actions: self.preview.actions.clone(),
            requires_bypass_confirmation: self.preview.requires_bypass_confirmation,
            budget: budget.clone(),
            diagnostics: self.preview.diagnostics.clone(),
        }
    }
}

pub(crate) async fn plan_launch(
    context: &dyn LaunchContext,
    request: &LaunchRequest<'_>,
) -> Result<LaunchPlan, DomainError> {
    let script_targets: BTreeSet<_> = request
        .program
        .actions
        .iter()
        .filter_map(|action| script_target(action, request.target))
        .collect();
    let deadline = Instant::now() + SCRIPT_READINESS_BUDGET;
    let mut refreshed = BTreeSet::new();
    for &executor in &script_targets {
        if Instant::now() >= deadline {
            break;
        }
        if tokio::time::timeout_at(deadline, context.refresh_script_ready(executor))
            .await
            .unwrap_or(false)
        {
            refreshed.insert(executor);
        }
    }
    let mut plan = resolve_plan(context, request).await?;
    for executor in script_targets {
        if !refreshed.contains(executor) || !context.script_ready(executor) {
            plan.preview.diagnostics.push(error_diagnostic(
                "workflow-script-unavailable",
                format!("Script evaluation is unavailable on executor {executor}."),
            ));
        }
    }
    Ok(plan)
}

async fn resolve_plan(
    context: &dyn LaunchContext,
    request: &LaunchRequest<'_>,
) -> Result<LaunchPlan, DomainError> {
    let generation = context.generation();
    let literals = shell_executors(request.program, request.target)
        .into_iter()
        .map(|executor_id| {
            let literal = context.literal_agent(&executor_id);
            (executor_id, literal)
        })
        .collect::<BTreeMap<_, _>>();
    let literal_targets = literals.iter().filter_map(|(executor_id, literal)| {
        Some((executor_id.clone(), literal.as_ref().ok()?.agent_id.clone()))
    });
    let agents = agent_targets(request.program, request.target);
    let literal_commands = agents
        .iter()
        .filter_map(|(executor_id, agent_id)| {
            let commands = context.literal_commands(executor_id, agent_id)?;
            Some(((executor_id.clone(), agent_id.clone()), commands))
        })
        .collect::<BTreeMap<_, _>>();
    let mut catalogs = BTreeMap::new();
    for pair in agents
        .into_iter()
        .chain(literal_targets)
        .collect::<BTreeSet<_>>()
    {
        if let Some(catalog) = context.catalog(&pair.0, &pair.1).await {
            catalogs.insert(pair, catalog);
        }
    }
    let project_keys = resolve_project_keys(context, request.program, request.target).await;
    if generation != context.generation() {
        return Err(preview_changed());
    }
    let defaults = context.execution_defaults();
    let mut preview = resolve_launch_preview(&PreviewContext {
        program: request.program,
        target: request.target,
        defaults: &defaults,
        catalogs: &catalogs,
        literals: &literals,
        literal_commands: &literal_commands,
        project_keys: &project_keys.keys,
        budget: request.budget,
    });
    preview.diagnostics.extend(project_keys.diagnostic);
    preview
        .diagnostics
        .extend(check_inputs(request.program, request.inputs));
    let inputs_digest = request.inputs_digest.to_owned();
    let launch_identity = launch_identity_digest(
        request.semantics,
        request.bundle_digest,
        Some(&inputs_digest),
        request.target,
        &preview.resolved,
        &preview.fork_capabilities,
    )
    .map_err(|error| {
        DomainError::new(
            ErrorCode::INTERNAL_ERROR,
            format!("The launch identity could not be encoded: {error}"),
            500,
            false,
        )
    })?;
    Ok(LaunchPlan {
        executor_unavailable: project_keys.executor_unavailable,
        preview,
        inputs_digest,
        launch_identity,
        semantics: request.semantics,
    })
}

fn executor_unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::EXECUTOR_UNAVAILABLE,
        "The executor for this workflow action is not ready.",
        503,
        true,
    )
}

pub(crate) async fn verified_snapshot_plan(
    context: &dyn LaunchContext,
    snapshot: &RunSnapshot,
) -> Result<LaunchPlan, DomainError> {
    let Some(semantics) = WorkflowSemanticsVersion::from_tag(&snapshot.evaluator_version) else {
        return Err(conflict(
            "This run was started by an unsupported workflow evaluator version.",
        ));
    };
    let offline = || {
        snapshot
            .targets
            .executors
            .iter()
            .any(|id| !context.executor_ready(id))
    };
    if offline() {
        return Err(executor_unavailable());
    }
    let initial = WorkflowBudget {
        max_launches: snapshot.budget.launches,
    };
    let plan = resolve_plan(
        context,
        &LaunchRequest {
            program: &snapshot.program,
            semantics,
            bundle_digest: &snapshot.bundle_digest,
            inputs_digest: &snapshot.inputs_digest,
            target: &snapshot.target,
            inputs: &snapshot.inputs,
            budget: &initial,
        },
    )
    .await?;
    if plan.executor_unavailable || offline() {
        return Err(executor_unavailable());
    }
    if !plan.is_launchable() || plan.preview_digest(&initial) != snapshot.consent.preview_digest {
        return Err(preview_changed());
    }
    Ok(plan)
}

pub(crate) async fn admitted_target(
    context: &dyn LaunchContext,
    snapshot: &RunSnapshot,
    action_id: &str,
) -> Result<ResolvedTarget, DomainError> {
    let plan = verified_snapshot_plan(context, snapshot).await?;
    let action = plan
        .action(action_id)
        .ok_or_else(|| not_found("The workflow action is not declared by this run."))?;
    if action.requires_bypass && !snapshot.consent.bypass_confirmed {
        return Err(consent_required());
    }
    if !context.executor_ready(&action.target.executor_id) {
        return Err(executor_unavailable());
    }
    Ok(action.target.clone())
}

pub(super) fn script_target<'a>(
    action: &'a WorkflowAction,
    target: &'a WorkflowTarget,
) -> Option<&'a str> {
    needs_script(action).then(|| {
        action
            .settings
            .executor_id
            .as_deref()
            .unwrap_or(&target.executor_id)
    })
}

fn needs_script(action: &WorkflowAction) -> bool {
    !action.signals.is_empty()
        || action
            .settings
            .script_permissions
            .as_ref()
            .is_some_and(|profile| {
                profile.mode() != garcon_contract::script_permissions::ScriptPermissionMode::Off
            })
}
pub(crate) struct WorkspaceLaunchAdmission {
    pub(crate) launch: Rc<dyn LaunchContext>,
}

fn admission_changed(run_id: &str) -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_PREVIEW_CHANGED,
        format!(
            "Workspace settings, grants or executor readiness changed while run {run_id} was being admitted."
        ),
        409,
        true,
    )
}

#[async_trait(?Send)]
impl LaunchAdmission for WorkspaceLaunchAdmission {
    fn generation(&self) -> AdmissionGeneration {
        self.launch.generation()
    }

    fn executor_ready(&self, executor_id: &str) -> bool {
        self.launch.executor_ready(executor_id)
    }

    async fn refresh_script_ready(&self, executor_id: &str) -> bool {
        self.launch.refresh_script_ready(executor_id).await
    }

    async fn recheck(&self, check: &LaunchCheck<'_>) -> Result<ApprovedLaunch, DomainError> {
        let target = admitted_target(self.launch.as_ref(), check.snapshot, &check.action.id).await;
        if let Some(executor) = script_target(check.action, &check.snapshot.target)
            && !self.launch.script_ready(executor)
        {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE,
                "Executor script evaluation is unavailable.",
                503,
                true,
            ));
        }
        let target = target?;
        if check
            .fork_source
            .is_some_and(|source| source.executor_id != target.executor_id)
        {
            return Err(conflict("A fork must run on the executor of its source."));
        }
        let Some(agent) = target.agent else {
            return Err(conflict(
                "A user decision is not a launchable workflow action.",
            ));
        };
        let generation = self.launch.generation();
        Ok(ApprovedLaunch {
            executor_id: target.executor_id,
            project_path: target.project_path,
            requested_project_path: target.requested_project_path,
            agent_id: agent.agent_id,
            selection: agent.selection,
            script_permissions: target.script_permissions,
            generation,
        })
    }

    fn confirm(
        &self,
        check: &LaunchCheck<'_>,
        approved: &ApprovedLaunch,
    ) -> Result<(), DomainError> {
        if self.launch.generation() != approved.generation {
            return Err(admission_changed(check.run_id));
        }
        if !self.launch.executor_ready(&approved.executor_id)
            || (needs_script(check.action) && !self.launch.script_ready(&approved.executor_id))
        {
            return Err(executor_unavailable());
        }
        Ok(())
    }
}

const SCRIPT_READINESS_BUDGET: Duration = Duration::from_secs(10);
pub(crate) const MAX_PROJECT_LOOKUPS: usize = 64;
pub(crate) const PROJECT_LOOKUP_BUDGET: Duration = Duration::from_secs(10);

fn project_lookup_options(remaining: Duration) -> Result<ExecutorCallOptions, &'static str> {
    let milliseconds =
        i32::try_from(remaining.as_millis()).map_err(|_| "Invalid executor deadline")?;
    if milliseconds == 0 {
        return Err("the folder lookup deadline passed");
    }
    Ok(ExecutorCallOptions {
        timeout_ms: Some(f64::from(milliseconds)),
        ..Default::default()
    })
}

struct ResolvedProjectKeys {
    executor_unavailable: bool,
    keys: ProjectKeys,
    diagnostic: Option<WorkflowDiagnostic>,
}

async fn resolve_project_keys(
    context: &dyn LaunchContext,
    program: &WorkflowProgram,
    target: &WorkflowTarget,
) -> ResolvedProjectKeys {
    let folders = program
        .actions
        .iter()
        .filter(|action| action.kind != WorkflowActionKind::UserDecision)
        .map(|action| {
            (
                action
                    .settings
                    .executor_id
                    .clone()
                    .unwrap_or_else(|| target.executor_id.clone()),
                action
                    .settings
                    .project_path
                    .clone()
                    .unwrap_or_else(|| target.project_path.clone()),
            )
        })
        .collect::<BTreeSet<_>>();
    if folders.len() > MAX_PROJECT_LOOKUPS {
        return ResolvedProjectKeys {
            executor_unavailable: false,
            keys: ProjectKeys::new(),
            diagnostic: Some(error_diagnostic(
                "workflow-project-lookups-limit",
                format!(
                    "The workflow uses {} executor folders; at most {MAX_PROJECT_LOOKUPS} can be resolved.",
                    folders.len()
                ),
            )),
        };
    }
    let deadline = Instant::now() + PROJECT_LOOKUP_BUDGET;
    let mut executor_unavailable = false;
    let mut keys = ProjectKeys::new();
    for (executor_id, requested) in folders {
        let key = if executor_id.is_empty() || requested.is_empty() {
            Err("an executor and a folder are required".to_owned())
        } else {
            match deadline.checked_duration_since(Instant::now()) {
                Some(remaining) if !remaining.is_zero() => context
                    .project_key(&executor_id, &requested, remaining)
                    .await
                    .map_err(|fault| match fault {
                        ProjectLookupError::ExecutorUnavailable(reason) => {
                            executor_unavailable = true;
                            reason
                        }
                        ProjectLookupError::InvalidFolder(reason) => reason,
                    }),
                _ => {
                    executor_unavailable = true;
                    Err("the folder lookup deadline passed".to_owned())
                }
            }
        };
        keys.insert((executor_id, requested), key);
    }
    ResolvedProjectKeys {
        executor_unavailable,
        keys,
        diagnostic: None,
    }
}

fn error_diagnostic(code: &str, message: String) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: WorkflowSeverity::Error,
        code: code.to_owned(),
        message,
        source: None,
    }
}

fn shell_executors(program: &WorkflowProgram, target: &WorkflowTarget) -> BTreeSet<String> {
    program
        .actions
        .iter()
        .filter(|action| action.kind == WorkflowActionKind::Shell)
        .map(|action| {
            action
                .settings
                .executor_id
                .clone()
                .unwrap_or_else(|| target.executor_id.clone())
        })
        .collect()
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
    #[serde(skip_serializing_if = "Option::is_none")]
    inputs_digest: Option<&'a str>,
    target_executor_id: &'a str,
    target_agent_id: &'a str,
    actions: Vec<ActionIdentity<'a>>,
    fork_capabilities: Vec<(&'a str, &'a str, bool)>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionIdentity<'a> {
    action_id: &'a str,
    kind: WorkflowActionKind,
    executor_id: Option<&'a str>,
    project_path: Option<&'a str>,
    agent_id: Option<&'a str>,
    selection: Option<&'a ResolvedStartSelection>,
    provider_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    script_permissions: Option<&'a garcon_contract::script_permissions::ScriptPermissions>,
}

fn launch_identity_digest(
    semantics: WorkflowSemanticsVersion,
    bundle_digest: &str,
    inputs_digest: Option<&str>,
    target: &WorkflowTarget,
    resolved: &[ResolvedAction],
    fork_capabilities: &ForkCapabilities,
) -> Result<String, serde_json::Error> {
    let identity = LaunchIdentity {
        semantics_version: semantics.as_str(),
        bundle_digest,
        inputs_digest,
        target_executor_id: &target.executor_id,
        target_agent_id: &target.agent_id,
        actions: resolved
            .iter()
            .map(|action| {
                let agent = action.target.agent.as_ref();
                let effectful = action.target.kind != WorkflowActionKind::UserDecision;
                ActionIdentity {
                    action_id: &action.target.action_id,
                    kind: action.target.kind,
                    executor_id: effectful.then_some(action.target.executor_id.as_str()),
                    project_path: effectful.then_some(action.target.project_path.as_str()),
                    agent_id: agent.map(|agent| agent.agent_id.as_str()),
                    selection: agent.map(|agent| &agent.selection),
                    provider_revision: agent.and_then(|agent| agent.provider_revision),
                    script_permissions: action.target.script_permissions.as_ref(),
                }
            })
            .collect(),
        fork_capabilities: fork_capabilities
            .iter()
            .map(|((executor_id, agent_id), capable)| {
                (executor_id.as_str(), agent_id.as_str(), *capable)
            })
            .collect(),
    };
    Ok(workflow_json_digest(serde_json::to_value(&identity)?))
}

const MAX_INPUT_DIAGNOSTICS: usize = 64;

fn check_inputs(program: &WorkflowProgram, inputs: &WorkflowData) -> Vec<WorkflowDiagnostic> {
    let mut errors = workflow_record_errors(&program.inputs, inputs, WORKFLOW_DATA_MAX_DEPTH);
    let mut diagnostics = errors
        .by_ref()
        .take(MAX_INPUT_DIAGNOSTICS)
        .map(|WorkflowFieldError { field, problem }| {
            input_error(match problem {
                WorkflowFieldProblem::Missing | WorkflowFieldProblem::WrongType(_) => {
                    format!("Input {field} is missing or is not of the declared type.")
                }
                WorkflowFieldProblem::ContainsNull => {
                    format!("Input {field} contains null, which workflow data does not support.")
                }
                WorkflowFieldProblem::TooDeep => {
                    format!("Input {field} is nested deeper than {WORKFLOW_DATA_MAX_DEPTH} levels.")
                }
                WorkflowFieldProblem::Undeclared => format!("Input {field} is not declared."),
            })
        })
        .collect::<Vec<_>>();
    if errors.next().is_some() {
        diagnostics.push(input_error(format!(
            "Only the first {MAX_INPUT_DIAGNOSTICS} input problems are listed."
        )));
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
