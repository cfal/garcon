use super::super::preview::model_route;
use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    executors::effective_executor_id,
    workflows::{
        WorkflowFieldType, WorkflowModelSpec, WorkflowProjectSpec, WorkflowSchema, WorkflowSettings,
    },
};

use super::*;

fn require_executor(settings: &mut WorkflowSettings, executor: String) -> Result<(), DomainError> {
    if executor.trim().is_empty()
        || settings
            .executor_id
            .as_ref()
            .is_some_and(|id| id != &executor)
    {
        return Err(conflict(
            "The model and project must use the same executor.",
        ));
    }
    settings.executor_id = Some(executor);
    Ok(())
}

pub(in crate::workflows) fn invocation(
    action: &WorkflowAction,
    data: &WorkflowData,
) -> Result<WorkflowAction, DomainError> {
    let mut action = action.clone();
    let settings = &mut action.settings;
    if settings.dynamic_model {
        let model: WorkflowModelSpec = data
            .get("model")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .ok_or_else(|| conflict("A workflow model selection is required."))?;
        if settings
            .agent_id
            .as_ref()
            .is_some_and(|id| id != &model.agent_id)
        {
            return Err(conflict(
                "The selected model conflicts with the declared agent.",
            ));
        }
        require_executor(settings, model.executor_id)?;
        settings.agent_id = Some(model.agent_id);
        settings.model = Some(model.model);
        settings.api_provider_id = model.api_provider_id;
        settings.model_endpoint_id = model.model_endpoint_id;
        settings.thinking_mode = model.thinking_mode;
        settings.dynamic_model = false;
    }
    if settings.dynamic_project {
        let project: WorkflowProjectSpec = data
            .get("project")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .ok_or_else(|| conflict("A workflow project selection is required."))?;
        require_executor(settings, project.executor_id)?;
        settings.project_path = Some(project.project_path);
        settings.dynamic_project = false;
    }
    Ok(action)
}

pub(crate) fn approved_settings(approved: &ApprovedLaunch) -> WorkflowSettings {
    let selection = &approved.selection;
    let model = &selection.model_selection;
    WorkflowSettings {
        executor_id: Some(approved.executor_id.clone()),
        project_path: Some(approved.project_path.clone()),
        agent_id: Some(approved.agent_id.clone()),
        model: Some(model.model.clone()),
        api_provider_id: model.api_provider_id.clone(),
        model_endpoint_id: model.model_endpoint_id.clone(),
        provider_revision: approved.provider_revision,
        thinking_mode: Some(selection.thinking_mode),
        permission_mode: Some(selection.permission_mode),
        script_permissions: approved.script_permissions.clone(),
        ..Default::default()
    }
}

pub(crate) fn resume_settings(chat: &ChatRegistryEntry) -> WorkflowSettings {
    WorkflowSettings {
        executor_id: Some(effective_executor_id(chat.executor_id.as_deref())),
        project_path: Some(chat.project_path.clone()),
        agent_id: Some(chat.agent_id.clone()),
        model: Some(chat.model.clone()),
        api_provider_id: chat
            .api_provider_id
            .as_ref()
            .map(|id| id.as_str().to_owned()),
        model_endpoint_id: chat
            .model_endpoint_id
            .as_ref()
            .map(|id| id.as_str().to_owned()),
        permission_mode: Some(chat.permission_mode),
        thinking_mode: Some(chat.thinking_mode),
        script_permissions: {
            use garcon_contract::script_permissions::{ScriptLimit, ScriptPermissions};
            match chat
                .script_permissions
                .intersect(&chat.chat_script_permissions)
            {
                ScriptPermissions::Executor => None,
                ScriptPermissions::Preset(preset) => Some(ScriptLimit::Preset(preset)),
                ScriptPermissions::Custom(rules) => Some(ScriptLimit::Custom(rules)),
            }
        },
        ..Default::default()
    }
}

pub(crate) fn resume_bypass_allowed(
    unattended: bool,
    owned: Option<&WorkflowSettings>,
    current: &WorkflowSettings,
) -> bool {
    !unattended && owned.is_some_and(|scope| scope.covers_bypass(current))
}

async fn validate_model(
    context: &dyn LaunchContext,
    model: &WorkflowModelSpec,
) -> Result<Option<i64>, DomainError> {
    let executor = &model.executor_id;
    if !context.executor_ready(executor) {
        return Err(executor_unavailable());
    }
    if context
        .literal_commands(executor, &model.agent_id)
        .is_some()
    {
        return Err(conflict("A conversational model is required."));
    }
    let catalog = context
        .catalog(executor, &model.agent_id)
        .await
        .ok_or_else(|| conflict("The selected agent is unavailable."))?;
    let settings = WorkflowSettings {
        model: Some(model.model.clone()),
        api_provider_id: model.api_provider_id.clone(),
        model_endpoint_id: model.model_endpoint_id.clone(),
        thinking_mode: model.thinking_mode,
        ..Default::default()
    };
    model_route(
        &catalog,
        &context.execution_defaults(),
        &model.agent_id,
        model.model.clone(),
        &settings,
    )
    .map(|(_, revision)| revision)
    .map_err(DomainError::new_validation)
}

pub(crate) async fn resolve_resume(
    context: &dyn LaunchContext,
    chat: &ChatRegistryEntry,
) -> Result<WorkflowSettings, DomainError> {
    let generation = context.generation();
    let mut settings = resume_settings(chat);
    let executor = effective_executor_id(chat.executor_id.as_deref());
    let model = WorkflowModelSpec {
        executor_id: executor.clone(),
        agent_id: chat.agent_id.clone(),
        model: chat.model.clone(),
        api_provider_id: settings.api_provider_id.clone(),
        model_endpoint_id: settings.model_endpoint_id.clone(),
        thinking_mode: Some(chat.thinking_mode),
    };
    settings.provider_revision = validate_model(context, &model).await?;
    let canonical = context
        .project_key(&executor, &chat.project_path, PROJECT_LOOKUP_BUDGET)
        .await
        .map_err(|_| conflict("The chat folder is unavailable."))?;
    if canonical != chat.project_path || generation != context.generation() {
        return Err(preview_changed());
    }
    Ok(settings)
}

pub(crate) async fn validate_selections(
    context: &dyn LaunchContext,
    schema: &WorkflowSchema,
    values: &WorkflowData,
) -> Result<Vec<SelectionBinding>, DomainError> {
    selected_targets(
        context,
        schema,
        values,
        &mut ProjectInspections::default(),
        PlanInputs::Live,
    )
    .await
    .map(|targets| targets.selections)
}

pub(super) async fn selected_targets(
    context: &dyn LaunchContext,
    schema: &WorkflowSchema,
    values: &WorkflowData,
    inspections: &mut ProjectInspections,
    inputs: PlanInputs<'_>,
) -> Result<RunTargets, DomainError> {
    let mut targets = RunTargets::default();
    let generation = context.generation();
    let deadline = Instant::now() + PROJECT_LOOKUP_BUDGET;
    for (field, kind) in schema {
        let Some(value) = values.get(field) else {
            continue;
        };
        match kind {
            WorkflowFieldType::Model => {
                let model: WorkflowModelSpec = serde_json::from_value(value.clone())
                    .map_err(|_| conflict("Invalid model selection."))?;
                targets.executors.insert(model.executor_id.clone());
                targets.api_providers.extend(model.api_provider_id.clone());
                if let PlanInputs::Dispatch(bindings) = inputs {
                    let binding = bindings
                        .iter()
                        .find(|binding| {
                            matches!(binding, SelectionBinding::Model { spec, .. } if spec == &model)
                        })
                        .ok_or_else(preview_changed)?;
                    targets.selections.push(binding.clone());
                    continue;
                }
                let provider_revision =
                    tokio::time::timeout_at(deadline, validate_model(context, &model))
                        .await
                        .map_err(|_| executor_unavailable())??;
                targets.selections.push(SelectionBinding::Model {
                    spec: model,
                    provider_revision,
                });
            }
            WorkflowFieldType::Project | WorkflowFieldType::ProjectAllowNew => {
                let project: WorkflowProjectSpec = serde_json::from_value(value.clone())
                    .map_err(|_| conflict("Invalid project selection."))?;
                targets.executors.insert(project.executor_id.clone());
                if let PlanInputs::Dispatch(bindings) = inputs {
                    let binding = bindings
                        .iter()
                        .find(|binding| {
                            matches!(binding, SelectionBinding::Project { spec, .. } if spec == &project)
                        })
                        .ok_or_else(preview_changed)?;
                    targets.selections.push(binding.clone());
                    continue;
                }
                if !context.executor_ready(&project.executor_id) {
                    return Err(executor_unavailable());
                }
                let remaining = deadline
                    .checked_duration_since(Instant::now())
                    .ok_or_else(executor_unavailable)?;
                let canonical_path = match inspections
                    .inspect(
                        context,
                        &project.executor_id,
                        &project.project_path,
                        remaining,
                    )
                    .await
                {
                    Ok(path) => Some(path),
                    Err(ProjectLookupError::InvalidFolder(reason))
                        if *kind == WorkflowFieldType::ProjectAllowNew && reason == "not-found" =>
                    {
                        None
                    }
                    Err(ProjectLookupError::InvalidFolder(reason)) => {
                        return Err(DomainError::new_validation(format!(
                            "Project {field} is unavailable: {reason}."
                        )));
                    }
                    Err(ProjectLookupError::ExecutorUnavailable(_)) => {
                        return Err(executor_unavailable());
                    }
                };
                targets.selections.push(SelectionBinding::Project {
                    spec: project,
                    canonical_path,
                });
            }
            _ => {}
        }
    }
    if generation != context.generation() {
        return Err(preview_changed());
    }
    Ok(targets)
}

fn prospective(binding: &SelectionBinding, requested: &WorkflowProjectSpec) -> bool {
    matches!(binding, SelectionBinding::Project {spec, canonical_path: None} if spec == requested)
}

pub(super) fn routes_match(approved: &[SelectionBinding], current: &[SelectionBinding]) -> bool {
    current.iter().all(|route| match route {
        SelectionBinding::Project { spec: requested, .. } => approved
            .iter()
            .rev()
            .find(|binding| matches!(binding, SelectionBinding::Project { spec, .. } if spec == requested))
            .is_some_and(|binding| prospective(binding, requested) || binding == route),
        SelectionBinding::Model { .. } => approved.contains(route),
    })
}

pub(super) fn verify_launch_inputs(
    approved: &[SelectionBinding],
    current: &mut [SelectionBinding],
) -> Result<(), DomainError> {
    if !routes_match(approved, current) {
        return Err(preview_changed());
    }
    for route in current {
        if let SelectionBinding::Project {
            spec,
            canonical_path,
        } = route
            && approved.iter().any(|binding| prospective(binding, spec))
        {
            *canonical_path = None;
        }
    }
    Ok(())
}

pub(super) fn route_bindings(
    request: &LaunchRequest<'_>,
    preview: &LaunchPreview,
) -> Vec<SelectionBinding> {
    let mut bindings = Vec::new();
    let actions = request
        .program
        .actions
        .iter()
        .map(|action| (action.id.as_str(), action))
        .collect::<BTreeMap<_, _>>();
    for shown in &preview.actions {
        let Some(action) = actions
            .get(shown.action_id.as_str())
            .filter(|action| launches(action))
        else {
            continue;
        };
        let settings = &action.settings;
        let Some(executor_id) = &shown.settings.executor_id else {
            continue;
        };
        if let Some(canonical) = &shown.settings.project_path
            && (settings.project_path.is_some() || settings.dynamic_model)
        {
            bindings.push(SelectionBinding::Project {
                spec: WorkflowProjectSpec {
                    executor_id: executor_id.clone(),
                    project_path: settings
                        .project_path
                        .clone()
                        .unwrap_or_else(|| request.target.project_path.clone()),
                },
                canonical_path: Some(canonical.clone()),
            });
        }
        if let (Some(model), Some(agent_id)) = (&settings.model, &shown.settings.agent_id) {
            bindings.push(SelectionBinding::Model {
                spec: WorkflowModelSpec {
                    executor_id: executor_id.clone(),
                    agent_id: agent_id.clone(),
                    model: model.clone(),
                    api_provider_id: settings.api_provider_id.clone(),
                    model_endpoint_id: settings.model_endpoint_id.clone(),
                    thinking_mode: settings.thinking_mode,
                },
                provider_revision: shown.settings.provider_revision,
            });
        }
    }
    bindings
}
