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
        WorkflowProgram, WorkflowRunOriginKind, WorkflowSemanticsVersion, WorkflowSeverity,
        WorkflowTarget, workflow_json_digest, workflow_record_errors,
    },
};
use garcon_execution::agent_start_selection_service::AgentStartSelectionService;
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorCallOptions;
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};
use garcon_stores::workflows::records::{RunSnapshot, SelectionBinding};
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
    LaunchPreview, LiteralAgent, PreviewContext, ProjectKeys, ResolvedAction, ResolvedTarget,
    resolve_launch_preview,
};

mod selections;
pub(super) use selections::invocation;

use super::preview::{deferred, executor_chosen_later, incompatible_project_default, launches};
use garcon_contract::workflows::WorkflowSettings;
pub(crate) use selections::{
    approved_settings, resume_bypass_allowed, resume_settings, validate_selections,
};

#[derive(Clone)]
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
    pub(crate) changes: AdmissionChanges,
}

pub(crate) struct AdmissionChanges {
    revision: Rc<Cell<u64>>,
    _subscriptions: [Subscription; 5],
}

impl AdmissionChanges {
    pub(crate) fn attach(
        settings: &SettingsStore,
        providers: &ApiProviderAccess,
        executors: &ExecutorManager,
    ) -> Self {
        let revision = Rc::new(Cell::new(0_u64));
        let bump = {
            let revision = revision.clone();
            move || revision.set(revision.get().wrapping_add(1))
        };
        let settings_changed = bump.clone();
        let providers_changed = {
            let bump = bump.clone();
            Rc::new(move || {
                bump();
                Ok(())
            })
        };
        Self {
            revision,
            _subscriptions: [
                settings.on_change(Rc::new(move |change| {
                    if matches!(change, SettingsChange::RemoteSettings) {
                        settings_changed();
                    }
                    Ok(())
                })),
                providers.store.on_changed(providers_changed.clone()),
                providers.assignments.on_changed(providers_changed),
                executors.on_changed(Rc::new(bump.clone())),
                executors.on_availability_changed(Rc::new(move |_, _| bump())),
            ],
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
        AdmissionGeneration(self.changes.revision.get())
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
    input_targets: RunTargets,
    route_bindings: Vec<SelectionBinding>,
    executor_unavailable: bool,
    pub(crate) preview: LaunchPreview,
    pub(crate) inputs_digest: String,
    launch_identity: String,
    static_identity: Option<String>,
    semantics: WorkflowSemanticsVersion,
}

impl LaunchPlan {
    pub(crate) fn is_launchable(&self) -> bool {
        self.preview.is_launchable()
    }

    pub(crate) fn targets(&self) -> RunTargets {
        let mut targets = self.input_targets.clone();
        targets.selections.extend_from_slice(&self.route_bindings);
        for action in &self.preview.actions {
            if let Some(executor) = &action.settings.executor_id {
                targets.executors.insert(executor.clone());
            }
            if let Some(provider) = &action.settings.api_provider_id {
                targets.api_providers.insert(provider.clone());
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
        if let Some(identity) = &self.static_identity {
            return dispatch_digest(identity, &self.launch_identity, budget);
        }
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
            &self.preview,
            &self.input_targets.selections,
            IdentityScope::Full,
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
            && !self.preview.actions.iter().any(|action| {
                action
                    .settings
                    .permission_mode
                    .is_some_and(|mode| mode.is_bypass())
            })
            && selection
                .first()
                .is_none_or(|first| selection.iter().all(|mode| mode == first))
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
            controller_actions: self.preview.controller_actions.clone(),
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
    let mut plan = resolve_plan(context, request, PlanInputs::Live).await?;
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

#[derive(Clone, Copy)]
enum PlanInputs<'a> {
    Live,
    Verify(&'a [SelectionBinding]),
    Dispatch(&'a [SelectionBinding]),
}

async fn resolve_plan(
    context: &dyn LaunchContext,
    request: &LaunchRequest<'_>,
    inputs: PlanInputs<'_>,
) -> Result<LaunchPlan, DomainError> {
    let generation = context.generation();
    let mut lookups = request.lookups();
    let literals = lookups
        .shell_executors
        .into_iter()
        .map(|executor_id| {
            let literal = context.literal_agent(&executor_id);
            (executor_id, literal)
        })
        .collect::<BTreeMap<_, _>>();
    let literal_commands = lookups
        .agents
        .iter()
        .filter_map(|(executor_id, agent_id)| {
            let commands = context.literal_commands(executor_id, agent_id)?;
            Some(((executor_id.clone(), agent_id.clone()), commands))
        })
        .collect::<BTreeMap<_, _>>();
    for (executor_id, literal) in &literals {
        if let Ok(agent) = literal {
            lookups
                .agents
                .insert((executor_id.clone(), agent.agent_id.clone()));
        }
    }
    let mut catalogs = BTreeMap::new();
    for pair in lookups.agents {
        if let Some(catalog) = context.catalog(&pair.0, &pair.1).await {
            catalogs.insert(pair, catalog);
        }
    }
    let mut inspections = ProjectInspections::default();
    let project_keys = resolve_project_keys(context, lookups.folders, &mut inspections).await;
    let mut executor_unavailable = project_keys.executor_unavailable;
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
    let mut input_targets = match selections::selected_targets(
        context,
        &request.program.inputs,
        request.inputs,
        &mut inspections,
        inputs,
    )
    .await
    {
        Ok(targets) => targets,
        Err(error) => {
            executor_unavailable |= error.code == ErrorCode::EXECUTOR_UNAVAILABLE;
            preview.diagnostics.push(input_error(error.message));
            RunTargets::default()
        }
    };
    if generation != context.generation() {
        return Err(preview_changed());
    }
    if let PlanInputs::Verify(bindings) = inputs {
        selections::verify_launch_inputs(bindings, &mut input_targets.selections)?;
    }
    let route_bindings = selections::route_bindings(request, &preview);
    let inputs_digest = request.inputs_digest.to_owned();
    let identity = |scope| {
        launch_identity_digest(
            request.semantics,
            request.bundle_digest,
            Some(&inputs_digest),
            request.target,
            &preview,
            &input_targets.selections,
            scope,
        )
        .map_err(|error| {
            DomainError::new(
                ErrorCode::INTERNAL_ERROR,
                format!("The launch identity could not be encoded: {error}"),
                500,
                false,
            )
        })
    };
    let launch_identity = identity(IdentityScope::Full)?;
    let static_identity = request
        .program
        .actions
        .iter()
        .any(deferred)
        .then(|| identity(IdentityScope::Static))
        .transpose()?;
    Ok(LaunchPlan {
        input_targets,
        route_bindings,
        executor_unavailable,
        preview,
        inputs_digest,
        launch_identity,
        static_identity,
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
    recheck_snapshot(
        context,
        snapshot,
        PlanInputs::Verify(&snapshot.targets.selections),
    )
    .await
}

pub(super) fn static_executors(snapshot: &RunSnapshot) -> BTreeSet<String> {
    snapshot
        .program
        .actions
        .iter()
        .filter(|action| launches(action) && !deferred(action))
        .map(|action| requested_executor(action, &snapshot.target).to_owned())
        .collect()
}

fn dispatch_digest(
    static_identity: &str,
    launch_identity: &str,
    budget: &WorkflowBudget,
) -> String {
    let digest = workflow_json_digest(serde_json::json!({
        "staticIdentity": static_identity,
        "launchIdentity": launch_identity,
        "maxLaunches": budget.max_launches,
    }));
    format!("{digest}/{launch_identity}")
}

async fn recheck_snapshot(
    context: &dyn LaunchContext,
    snapshot: &RunSnapshot,
    inputs: PlanInputs<'_>,
) -> Result<LaunchPlan, DomainError> {
    let Some(semantics) = WorkflowSemanticsVersion::from_tag(&snapshot.evaluator_version) else {
        return Err(conflict(
            "This run was started by an unsupported workflow evaluator version.",
        ));
    };
    let dispatch = matches!(inputs, PlanInputs::Dispatch(_));
    let required = dispatch.then(|| static_executors(snapshot));
    let executors = required.as_ref().unwrap_or(&snapshot.targets.executors);
    let offline = || executors.iter().any(|id| !context.executor_ready(id));
    if offline() {
        return Err(executor_unavailable());
    }
    let initial = WorkflowBudget {
        max_launches: snapshot.budget.launches,
    };
    let static_program =
        (dispatch && snapshot.program.actions.iter().any(deferred)).then(|| WorkflowProgram {
            name: snapshot.program.name.clone(),
            inputs: snapshot.program.inputs.clone(),
            actions: snapshot
                .program
                .actions
                .iter()
                .filter(|action| !deferred(action))
                .cloned()
                .collect(),
        });
    let plan = resolve_plan(
        context,
        &LaunchRequest {
            program: static_program.as_ref().unwrap_or(&snapshot.program),
            semantics,
            bundle_digest: &snapshot.bundle_digest,
            inputs_digest: &snapshot.inputs_digest,
            target: &snapshot.target,
            inputs: &snapshot.inputs,
            budget: &initial,
        },
        inputs,
    )
    .await?;
    if plan.executor_unavailable || offline() {
        return Err(executor_unavailable());
    }
    let digest = if static_program.is_some() {
        let (_, approved) = snapshot
            .consent
            .preview_digest
            .split_once('/')
            .ok_or_else(preview_changed)?;
        dispatch_digest(&plan.launch_identity, approved, &initial)
    } else {
        plan.preview_digest(&initial)
    };
    if !plan.is_launchable() || digest != snapshot.consent.preview_digest {
        return Err(preview_changed());
    }
    Ok(plan)
}

pub(crate) struct LaunchBatch<'a> {
    pub(crate) snapshot: &'a RunSnapshot,
    plan: Option<Result<LaunchPlan, ()>>,
    unavailable_projects: BTreeSet<(String, String)>,
    pub(crate) invocation_executor: Option<String>,
    pub(crate) pending_bypass: Option<WorkflowSettings>,
}

impl<'a> LaunchBatch<'a> {
    pub(crate) fn new(snapshot: &'a RunSnapshot) -> Self {
        Self {
            snapshot,
            plan: None,
            unavailable_projects: BTreeSet::new(),
            invocation_executor: None,
            pending_bypass: None,
        }
    }

    async fn resolve_invocation(
        &mut self,
        context: &dyn LaunchContext,
        action: &WorkflowAction,
        data: &WorkflowData,
    ) -> Result<ResolvedTarget, DomainError> {
        let snapshot = self.snapshot;
        let mut action = selections::invocation(action, data)?;
        let executor = requested_executor(&action, &snapshot.target).to_owned();
        self.invocation_executor = Some(executor.clone());
        if action.settings.project_path.is_none()
            && incompatible_project_default(&action, &snapshot.target)
        {
            return Err(preview_changed());
        }
        let path = action
            .settings
            .project_path
            .get_or_insert_with(|| snapshot.target.project_path.clone());
        let project = (executor, path.clone());
        if self.unavailable_projects.contains(&project) || !context.executor_ready(&project.0) {
            return Err(executor_unavailable());
        }
        let program = WorkflowProgram {
            name: snapshot.program.name.clone(),
            actions: vec![action],
            inputs: Default::default(),
        };
        let plan = resolve_plan(
            context,
            &LaunchRequest {
                program: &program,
                semantics: WorkflowSemanticsVersion::from_tag(&snapshot.evaluator_version)
                    .ok_or_else(preview_changed)?,
                bundle_digest: &snapshot.bundle_digest,
                inputs_digest: &snapshot.inputs_digest,
                target: &snapshot.target,
                inputs: &WorkflowData::new(),
                budget: &WorkflowBudget {
                    max_launches: snapshot.budget.launches,
                },
            },
            PlanInputs::Live,
        )
        .await?;
        if plan.executor_unavailable {
            self.unavailable_projects.insert(project);
            return Err(executor_unavailable());
        }
        if let Some(error) = plan
            .preview
            .diagnostics
            .iter()
            .find(|d| d.severity == WorkflowSeverity::Error)
        {
            return Err(DomainError::new_validation(error.message.clone()));
        }
        if !selections::routes_match(&snapshot.targets.selections, &plan.route_bindings) {
            return Err(DomainError::new_validation(
                "The model or project no longer matches the approved workflow destination.",
            ));
        }
        let target = plan
            .preview
            .resolved
            .into_iter()
            .next()
            .ok_or_else(preview_changed)?
            .target;
        if !context.executor_ready(&target.executor_id) {
            return Err(executor_unavailable());
        }
        Ok(target)
    }

    async fn verified_plan(
        &mut self,
        context: &dyn LaunchContext,
    ) -> Result<&LaunchPlan, DomainError> {
        let cached = match &mut self.plan {
            Some(cached) => cached,
            slot @ None => {
                let result = recheck_snapshot(
                    context,
                    self.snapshot,
                    PlanInputs::Dispatch(&self.snapshot.targets.selections),
                )
                .await;
                slot.insert(match result {
                    Ok(plan) => Ok(plan),
                    Err(error) if error.code == ErrorCode::EXECUTOR_UNAVAILABLE => Err(()),
                    Err(error) => return Err(error),
                })
            }
        };
        cached.as_ref().map_err(|()| {
            self.invocation_executor = None;
            executor_unavailable()
        })
    }

    async fn admitted_target(
        &mut self,
        context: &dyn LaunchContext,
        action_id: &str,
    ) -> Result<ResolvedTarget, DomainError> {
        let confirmed =
            self.snapshot.consent.bypass_confirmed || self.snapshot.chat_rights.is_some();
        let plan = self.verified_plan(context).await?;
        let action = plan
            .action(action_id)
            .ok_or_else(|| not_found("The workflow action is not declared by this run."))?;
        if action.requires_bypass && !confirmed {
            return Err(consent_required());
        }
        if !context.executor_ready(&action.target.executor_id) {
            return Err(executor_unavailable());
        }
        Ok(action.target.clone())
    }
}

pub(super) fn invocation_executor(
    snapshot: &RunSnapshot,
    action: &WorkflowAction,
    data: &WorkflowData,
) -> Result<String, DomainError> {
    Ok(requested_executor(&selections::invocation(action, data)?, &snapshot.target).to_owned())
}

pub(super) fn script_target<'a>(
    action: &'a WorkflowAction,
    target: &'a WorkflowTarget,
) -> Option<&'a str> {
    (launches(action) && !deferred(action) && needs_script(action))
        .then(|| requested_executor(action, target))
}

fn requested_executor<'a>(action: &'a WorkflowAction, target: &'a WorkflowTarget) -> &'a str {
    action
        .settings
        .executor_id
        .as_deref()
        .unwrap_or(&target.executor_id)
}

fn needs_script(action: &WorkflowAction) -> bool {
    !action.signals.is_empty()
        || action
            .settings
            .script_permissions
            .as_ref()
            .is_some_and(|profile| !profile.is_off())
}

pub(crate) struct WorkspaceLaunchAdmission {
    pub(crate) launch: Rc<dyn LaunchContext>,
}

impl ResolvedTarget {
    pub(super) fn approved_launch(self, generation: AdmissionGeneration) -> Option<ApprovedLaunch> {
        let agent = self.agent?;
        Some(ApprovedLaunch {
            provider_revision: agent.provider_revision,
            executor_id: self.executor_id,
            project_path: self.project_path,
            requested_project_path: self.requested_project_path,
            agent_id: agent.agent_id,
            selection: agent.selection,
            script_permissions: self.script_permissions,
            generation,
        })
    }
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

    async fn resolve_resume(
        &self,
        chat: &garcon_chats::registry_contracts::ChatRegistryEntry,
    ) -> Result<WorkflowSettings, DomainError> {
        selections::resolve_resume(self.launch.as_ref(), chat).await
    }

    async fn recheck(
        &self,
        batch: &mut LaunchBatch<'_>,
        check: &LaunchCheck<'_>,
    ) -> Result<ApprovedLaunch, DomainError> {
        batch.pending_bypass = None;
        batch.invocation_executor = None;
        let action = batch
            .snapshot
            .program
            .actions
            .iter()
            .find(|action| action.id == check.action.id)
            .filter(|action| launches(action))
            .ok_or_else(preview_changed)?;
        let dynamic = deferred(action);
        let target = if dynamic {
            batch
                .resolve_invocation(self.launch.as_ref(), action, check.data)
                .await?
        } else {
            batch
                .admitted_target(self.launch.as_ref(), &action.id)
                .await?
        };
        if needs_script(action) && !self.launch.script_ready(&target.executor_id) {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE,
                "Executor script evaluation is unavailable.",
                503,
                true,
            ));
        }
        if check
            .fork_source
            .is_some_and(|source| source.executor_id != target.executor_id)
        {
            return Err(conflict("A fork must run on the executor of its source."));
        }
        let approved = target
            .approved_launch(self.launch.generation())
            .ok_or_else(|| conflict("A user decision is not a launchable workflow action."))?;
        if approved.selection.permission_mode.is_bypass() {
            match check.origin {
                WorkflowRunOriginKind::Manual => {}
                WorkflowRunOriginKind::Schedule => {
                    return Err(conflict("Scheduled workflows cannot use bypass."));
                }
                WorkflowRunOriginKind::Chat if batch.snapshot.chat_rights.is_some() => {}
                WorkflowRunOriginKind::Chat => {
                    return Err(conflict("Workflows started by chats cannot use bypass."));
                }
            }
            if dynamic && check.origin == WorkflowRunOriginKind::Manual {
                let settings = approved_settings(&approved);
                let late = check
                    .approved_scopes
                    .iter()
                    .any(|scope| scope.covers_bypass(&settings));
                if !late {
                    let previewed = if batch.snapshot.consent.bypass_confirmed {
                        let plan = batch.verified_plan(self.launch.as_ref()).await?;
                        plan.preview
                            .actions
                            .iter()
                            .any(|item| item.settings.covers_bypass(&settings))
                    } else {
                        false
                    };
                    if !previewed {
                        batch.pending_bypass = Some(settings);
                        return Err(consent_required());
                    }
                }
            }
        }
        self.confirm(check, &approved)?;
        Ok(approved)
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

#[derive(Default)]
struct ProjectInspections {
    results: BTreeMap<(String, String), Result<String, ProjectLookupError>>,
}

impl ProjectInspections {
    async fn inspect(
        &mut self,
        context: &dyn LaunchContext,
        executor: &str,
        path: &str,
        remaining: Duration,
    ) -> Result<String, ProjectLookupError> {
        let key = (executor.to_owned(), path.to_owned());
        if let Some(result) = self.results.get(&key) {
            return result.clone();
        }
        let result = context.project_key(executor, path, remaining).await;
        self.results.insert(key, result.clone());
        result
    }
}

async fn resolve_project_keys(
    context: &dyn LaunchContext,
    folders: BTreeSet<(String, String)>,
    inspections: &mut ProjectInspections,
) -> ResolvedProjectKeys {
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
                Some(remaining) if !remaining.is_zero() => inspections
                    .inspect(context, &executor_id, &requested, remaining)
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

#[derive(Default)]
struct LaunchLookups {
    folders: BTreeSet<(String, String)>,
    agents: BTreeSet<(String, String)>,
    shell_executors: BTreeSet<String>,
}

impl LaunchRequest<'_> {
    fn lookups(&self) -> LaunchLookups {
        let mut lookups = LaunchLookups::default();
        for action in &self.program.actions {
            if executor_chosen_later(action) || incompatible_project_default(action, self.target) {
                continue;
            }
            let executor = requested_executor(action, self.target);
            let settings = &action.settings;
            match action.kind {
                WorkflowActionKind::UserDecision
                | WorkflowActionKind::ResumeAgent
                | WorkflowActionKind::GetTurn => continue,
                WorkflowActionKind::Shell => {
                    lookups.shell_executors.insert(executor.to_owned());
                }
                WorkflowActionKind::Agent if settings.dynamic_model => {}
                WorkflowActionKind::Agent => {
                    let agent = settings.agent_id.as_ref().unwrap_or(&self.target.agent_id);
                    lookups.agents.insert((executor.to_owned(), agent.clone()));
                }
            }
            if settings.dynamic_project {
                continue;
            }
            let folder = settings
                .project_path
                .as_ref()
                .unwrap_or(&self.target.project_path);
            lookups
                .folders
                .insert((executor.to_owned(), folder.clone()));
        }
        lookups
    }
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
    selections: &'a [SelectionBinding],
    deferred_actions: Vec<(&'a str, &'a WorkflowSettings)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_spec: Option<&'a garcon_contract::workflows::WorkflowModelSpec>,
    controller_actions: &'a garcon_contract::workflows::WorkflowControllerActions,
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
    script_permissions: Option<&'a garcon_contract::script_permissions::ScriptLimit>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IdentityScope {
    Full,
    Static,
}

fn launch_identity_digest(
    semantics: WorkflowSemanticsVersion,
    bundle_digest: &str,
    inputs_digest: Option<&str>,
    target: &WorkflowTarget,
    preview: &LaunchPreview,
    selections: &[SelectionBinding],
    scope: IdentityScope,
) -> Result<String, serde_json::Error> {
    let static_agents = preview
        .resolved
        .iter()
        .filter_map(|action| {
            let target = &action.target;
            Some((
                target.executor_id.as_str(),
                target.agent.as_ref()?.agent_id.as_str(),
            ))
        })
        .collect::<BTreeSet<_>>();
    let identity = LaunchIdentity {
        selections,
        semantics_version: semantics.as_str(),
        bundle_digest,
        inputs_digest,
        target_executor_id: &target.executor_id,
        target_agent_id: &target.agent_id,
        deferred_actions: preview
            .actions
            .iter()
            .filter(|a| {
                scope == IdentityScope::Full
                    && (a.settings.dynamic_model || a.settings.dynamic_project)
            })
            .map(|a| (a.action_id.as_str(), &a.settings))
            .collect(),
        model_spec: target.model_spec.as_ref(),
        controller_actions: &preview.controller_actions,
        actions: preview
            .resolved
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
        fork_capabilities: preview
            .fork_capabilities
            .iter()
            .filter(|((executor_id, agent_id), _)| {
                scope == IdentityScope::Full
                    || static_agents.contains(&(executor_id.as_str(), agent_id.as_str()))
            })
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
