use super::*;
use garcon_contract::chat_id::ChatId;
use garcon_contract::script::{SavedWorkflow, ScriptWorkflowRun, WorkflowPage, WorkflowSummary};
use garcon_contract::script_permissions::WorkflowApprovalStep;
use garcon_stores::workflows::records::{DefinitionSummary, RunSummary};
use std::collections::BTreeMap;

use super::super::driver::rights::{Rights, approval_key};
use garcon_contract::{
    script::ScriptStartWorkflow,
    script_permissions::{
        ScriptApprovalPresentation, ScriptPermissionKey as Key, ScriptPermissionValue as Rule,
        WorkflowApproval,
    },
    start_selection::DelegatingChat,
    workflows::{WorkflowModelSpec, check_workflow_record},
};
use garcon_stores::workflows::records::WorkflowChatRights;

impl WorkflowRunService {
    pub(crate) async fn stop_run(
        &self,
        run_id: String,
        receipt: Receipt,
    ) -> ExecutorResult<WorkflowRun> {
        let fence = self.driver.fence(&run_id);
        let stopped = self
            .journal
            .stop(StopRequest {
                receipt,
                run_id: run_id.clone(),
            })
            .await
            .map_err(store_error)?;
        self.driver.retire_evaluation(&run_id);
        self.driver.cancel_workspace_call(&run_id);
        self.driver
            .cancel_run(
                &run_id,
                stopped
                    .result
                    .claimed
                    .into_iter()
                    .chain(stopped.result.unknown)
                    .collect(),
            )
            .await;
        drop(fence);
        Ok(run_view(&stopped.run))
    }
}

pub(super) const PAGE_BYTES: usize = garcon_contract::script::SCRIPT_MAX_VALUE_BYTES - 256;

fn short(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(1024));
    text
}

pub(super) fn location(
    source: Option<&garcon_contract::workflows::WorkflowSourceRef>,
    entry: Option<&str>,
) -> String {
    let file = entry
        .map(|file| source.map_or(file, |s| s.relative_file.as_str()))
        .unwrap_or("source");
    format!("{file}:{}", source.map_or(1, |s| s.line))
}

pub(super) fn diagnostic(d: &WorkflowDiagnostic, entry: Option<&str>) -> String {
    format!("{}: {}", location(d.source.as_ref(), entry), d.message)
}

pub(crate) fn run_diagnostic(d: &WorkflowDiagnostic) -> String {
    match &d.source {
        Some(source) => format!("source:{}: {}", source.line, d.message),
        None => d.message.clone(),
    }
}

fn summary(
    run: &RunSummary,
    rights: &WorkflowChatRights,
    disclose: bool,
) -> ExecutorResult<WorkflowSummary> {
    let view = run_view(run);
    let mut summary = WorkflowSummary {
        run_id: ChatId::parse_str(&run.id)?,
        name: short(view.name),
        status: view.status,
        workflow_id: None,
        revision: None,
        archived: None,
        reference: None,
        created_at: None,
        updated_at: None,
    };
    if disclose {
        summary.workflow_id = run.definition_id.clone();
        summary.revision = run.revision;
        summary.archived = Some(view.archived);
        summary.reference = rights.reference.clone();
        summary.created_at = Some(view.created_at);
        summary.updated_at = Some(view.updated_at);
    }
    Ok(summary)
}

impl WorkflowRunService {
    pub(super) async fn saved(
        &self,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<DefinitionSummary>> {
        let mut items = Vec::new();
        let mut next = None;
        loop {
            if signal.is_cancelled() {
                return Err("Cancelled".into());
            }
            let batch = self.journal.definitions(next).await.map_err(store_error)?;
            items.extend(batch.items);
            next = batch.next_cursor;
            if next.is_none() {
                return Ok(items);
            }
        }
    }

    pub(crate) async fn list_saved(
        &self,
        limit: u32,
        offset: u64,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowPage<SavedWorkflow>> {
        let definitions = self.saved(signal).await?;
        let total = definitions.len() as u64;
        let mut items = Vec::new();
        let mut next = offset;
        for def in definitions.into_iter().skip(offset as usize) {
            if items.len() >= limit as usize {
                break;
            }
            if signal.is_cancelled() {
                return Err("Cancelled".into());
            }
            let schema = self.saved_inputs(&def.bundle_digest, signal).await.ok();
            let error = schema
                .is_none()
                .then(|| "The saved workflow could not be read.".to_owned());
            let inputs = input_types(schema.unwrap_or_default());
            items.push(SavedWorkflow {
                dropped_defaults: Vec::new(),
                error,
                workflow_id: def.id,
                name: short(def.name),
                revision: def.head_revision,
                inputs,
            });
            if !garcon_contract::script::script_fits_encoded(&items, PAGE_BYTES) {
                items.pop();
                if !items.is_empty() {
                    break;
                }
            }
            next += 1;
        }
        Ok(WorkflowPage {
            items,
            total,
            next_offset: (next < total).then_some(next),
        })
    }

    pub(super) async fn saved_inputs(
        &self,
        digest: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<garcon_contract::workflows::WorkflowSchema> {
        if let Some(schema) = self.programs.input_schemas.borrow().get(digest) {
            return Ok(schema.clone());
        }
        let bundle = self
            .journal
            .bundle(digest.to_owned())
            .await
            .map_err(store_error)?
            .ok_or("Missing workflow source")?;
        let (program, _) = self.program(signal, bundle.bundle, None).await?;
        let schema = program
            .program
            .ok_or("Cannot load saved workflow inputs")?
            .inputs;
        let mut cache = self.programs.input_schemas.borrow_mut();
        if cache.len() >= 256 {
            cache.clear()
        }
        cache.insert(digest.to_owned(), schema.clone());
        Ok(schema)
    }

    pub(crate) fn linked(&self, chat: &ChatId, id: &ChatId) -> bool {
        self.registry
            .snapshot()
            .workflow_runs
            .get(id)
            .and_then(|r| r.parent_chat_id.as_ref())
            == Some(chat)
    }

    pub(crate) async fn list_for_chat(
        &self,
        chat: &ChatId,
        disclose: impl Fn(&WorkflowChatRights) -> bool,
        limit: u32,
        offset: u64,
    ) -> ExecutorResult<WorkflowPage<WorkflowSummary>> {
        let (ids, total) = {
            let snapshot = self.registry.snapshot();
            let mut ids = Vec::new();
            let mut total = 0;
            for (id, entry) in snapshot.workflow_runs.iter().rev() {
                if entry.parent_chat_id.as_ref() != Some(chat) {
                    continue;
                }
                if total >= offset && ids.len() < limit as usize {
                    ids.push(id.clone())
                }
                total += 1;
            }
            (ids, total)
        };
        let mut items = Vec::new();
        let mut next = offset;
        for id in ids {
            next += 1;
            let Ok(run) = self.run_detail_record(&id).await else {
                continue;
            };
            let Some(rights) = run
                .snapshot
                .chat_rights
                .as_ref()
                .filter(|r| &r.chat_id == chat && self.linked(chat, &id))
            else {
                continue;
            };
            items.push(summary(&run.summary, rights, disclose(rights))?);
            if !garcon_contract::script::script_fits_encoded(&items, PAGE_BYTES) {
                items.pop();
                next -= 1;
                break;
            }
        }
        Ok(WorkflowPage {
            items,
            total,
            next_offset: (next < total).then_some(next),
        })
    }
}

pub(crate) fn child_summary(
    detail: &RunDetail,
    disclose: bool,
) -> ExecutorResult<ScriptWorkflowRun> {
    let rights = detail
        .snapshot
        .chat_rights
        .as_ref()
        .ok_or("Missing parent")?;
    Ok(ScriptWorkflowRun {
        redacted: !disclose,
        summary: summary(&detail.summary, rights, disclose)?,
        result: None,
        text: None,
        next_offset: None,
        error: None,
        questions: Vec::new(),
        steps: Vec::new(),
        total_chats: 0,
        chat_ids: Vec::new(),
        launches: 0,
        max_launches: 0,
    })
}

pub(crate) fn child_details(
    page: garcon_stores::workflows::records::RunPageRecord,
    ids: Vec<ChatId>,
    steps: Vec<garcon_contract::script::WorkflowStep>,
    offset: u32,
    limit: u32,
) -> ExecutorResult<ScriptWorkflowRun> {
    let mut run = child_summary(&page.detail, true)?;
    let view = super::super::projection::run_page_view(page);
    run.total_chats = ids.len();
    run.chat_ids = ids.into_iter().take(100).collect();
    run.launches = view.budget.launches_used;
    run.max_launches = view.budget.max_launches;
    run.error = view.diagnostic.as_ref().map(|d| short(run_diagnostic(d)));
    run.questions = view
        .pending
        .into_iter()
        .filter(|q| q.pending_bypass.is_none())
        .take(16)
        .map(|q| garcon_contract::script::WorkflowQuestion {
            question_id: q.operation_id,
            text: q.prompt.unwrap_or(q.action_id),
            choices: q.choices,
        })
        .collect();
    run.steps = steps;
    if !garcon_contract::script::script_fits_encoded(&run, PAGE_BYTES) {
        return Err("Workflow details exceed the result limit. Open the run view.".into());
    }
    if let Some(result) = view.result {
        let text = serde_json::to_string(&result)?;
        if offset == 0 && text.len() <= limit as usize {
            run.result = Some(result);
            if garcon_contract::script::script_fits_encoded(&run, PAGE_BYTES) {
                return Ok(run);
            }
            run.result = None;
        }
        let start = offset as usize;
        let remaining = text
            .get(start..)
            .ok_or("Use next_offset from the preceding page.")?;
        let mut bytes = remaining.floor_char_boundary(remaining.len().min(limit as usize));
        loop {
            if bytes == 0 && !remaining.is_empty() {
                return Err("Increase limit_bytes to fit the next character.".into());
            }
            run.text = Some(remaining[..bytes].to_owned());
            run.next_offset = (bytes < remaining.len()).then_some((start + bytes) as u32);
            if garcon_contract::script::script_fits_encoded(&run, PAGE_BYTES) {
                break;
            }
            if bytes == 0 {
                return Err("Workflow details exceed the result limit.".into());
            }
            bytes = remaining.floor_char_boundary(bytes / 2);
        }
    }
    Ok(run)
}

pub(crate) struct ScriptPlan {
    prepared: PreparedStart,
    pub(super) target: WorkflowTarget,
    inputs: WorkflowData,
    budget: WorkflowBudget,
    title: Option<String>,
    pub(super) rights: WorkflowChatRights,
    pub(crate) identity: String,
    pub(crate) presentation: ScriptApprovalPresentation,
    pub(crate) rules: Vec<Key>,
    pub(crate) exact: bool,
}

fn resolve_saved(
    definitions: Vec<DefinitionSummary>,
    name: &str,
) -> Result<DefinitionSummary, String> {
    if let Some(item) = definitions.iter().find(|item| item.id == name) {
        return Ok(item.clone());
    }
    let mut matches: Vec<_> = definitions
        .into_iter()
        .filter(|item| item.name == name)
        .collect();
    match matches.len() {
        0 => Err(format!(
            "No saved workflow matches {name:?}. Call list_saved_workflows() for the names and IDs."
        )),
        1 => Ok(matches.remove(0)),
        _ => Err(format!(
            "{name:?} matches several workflows. Pass one of these IDs: {}.",
            matches
                .iter()
                .map(|m| m.id.as_str())
                .take(10)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

impl WorkflowRunService {
    async fn script_target(
        &self,
        chat: &ChatId,
        input: &ScriptStartWorkflow,
        bundle: &WorkflowBundle,
        source: &DelegatingChat,
        rights: &Rights<'_>,
    ) -> Result<WorkflowTarget, String> {
        let defaults = bundle.run_defaults.clone().unwrap_or_default();
        let project = defaults.project_spec.as_ref();
        let model = defaults.model_spec.as_ref();
        let executor_id = script_executor(input, bundle, &source.executor_id).to_owned();
        rights.target(&executor_id)?;
        let project_path = input
            .project_path
            .clone()
            .or_else(|| project.map(|s| s.project_path.clone()))
            .unwrap_or_else(|| source.project_path.clone());
        let agent_id = input
            .agent_id
            .clone()
            .or_else(|| model.map(|s| s.agent_id.clone()))
            .unwrap_or_else(|| source.agent_id.clone());
        let permission_mode = input
            .permission_mode
            .or(defaults.permission_mode)
            .or(Some(source.permission_mode));
        let parent = self
            .registry
            .get_chat(chat)
            .ok_or("The starting chat no longer exists.")?;
        let moved = model.map_or(&source.executor_id, |spec| &spec.executor_id) != &executor_id;
        let explicit = moved
            || input.model.is_some()
            || input.agent_id.is_some()
            || input.provider_id.is_some()
            || input.endpoint_id.is_some()
            || input.reasoning_effort.is_some();
        let model_spec = if explicit {
            let catalog = self
                .launch
                .catalog(&executor_id, &agent_id)
                .await
                .ok_or("The selected agent is unavailable.")?;
            let selected =
                garcon_execution::agent_start_selection_service::resolve_workflow_selection(
                    &catalog,
                    input,
                    model,
                    &self.launch.execution_defaults(),
                    &parent,
                )
                .map_err(|e| e.message)?;
            let selection = selected.selection;
            WorkflowModelSpec {
                executor_id: executor_id.clone(),
                agent_id: agent_id.clone(),
                model: selection.model_selection.model,
                api_provider_id: selection.model_selection.api_provider_id,
                model_endpoint_id: selection.model_selection.model_endpoint_id,
                thinking_mode: Some(selection.thinking_mode),
            }
        } else {
            defaults.model_spec.unwrap_or_else(|| WorkflowModelSpec {
                executor_id: executor_id.clone(),
                agent_id: agent_id.clone(),
                model: source.route.model.clone(),
                api_provider_id: source.route.api_provider_id.clone(),
                model_endpoint_id: source.route.model_endpoint_id.clone(),
                thinking_mode: Some(parent.thinking_mode),
            })
        };
        Ok(WorkflowTarget {
            model_spec: Some(model_spec),
            project_spec: Some(WorkflowProjectSpec {
                executor_id: executor_id.clone(),
                project_path: project_path.clone(),
            }),
            executor_id,
            project_path,
            agent_id,
            permission_mode,
            script_permissions: input
                .script_permissions
                .as_ref()
                .map(|p| p.0.clone())
                .or(defaults.script_permissions),
        })
    }
}

fn expand_destinations<'a>(
    program: &WorkflowProgram,
    inputs: &WorkflowData,
    site: impl Fn(&WorkflowAction) -> Option<&'a garcon_contract::workflows::calls::WorkflowCall>,
    entry: Option<&str>,
) -> Result<(WorkflowProgram, BTreeMap<String, Vec<String>>), String> {
    let mut choices = BTreeMap::new();
    let mut expanded = WorkflowProgram {
        name: program.name.clone(),
        actions: vec![],
        inputs: Default::default(),
    };
    for action in &program.actions {
        if !super::super::preview::deferred(action) {
            continue;
        }
        for data in target_choices(action, site(action), inputs, &program.inputs)? {
            let mut resolved = super::super::launch::invocation(action, &data).map_err(|e| {
                format!("{}: {}", location(action.source.as_ref(), entry), e.message)
            })?;
            resolved.id = format!("choice_{}", expanded.actions.len());
            choices
                .entry(action.id.clone())
                .or_insert_with(Vec::new)
                .push(resolved.id.clone());
            expanded.actions.push(resolved);
            if expanded.actions.len() > 1024 {
                return Err(
                    "The workflow approval plan is too large. Use fewer destinations.".into(),
                );
            }
        }
    }
    Ok((expanded, choices))
}

fn show_destination(
    step: &mut WorkflowApprovalStep,
    launch: super::super::driver::ports::ApprovedLaunch,
    parent: &DelegatingChat,
    multiple: bool,
    different_scripts: bool,
) {
    step.outside |= garcon_execution::agent_start_selection_service::outside_project(
        &parent.executor_id,
        &parent.project_path,
        &launch.executor_id,
        &launch.project_path,
    );
    let model = &launch.selection.model_selection;
    let source = &parent.route;
    let route = [
        (&model.api_provider_id, &source.api_provider_id),
        (&model.model_endpoint_id, &source.model_endpoint_id),
    ]
    .into_iter()
    .filter(|(target, current)| target != current)
    .map(|(target, _)| target.as_deref().unwrap_or("Default"))
    .collect::<Vec<_>>()
    .join(" / ");
    if multiple {
        let label = if step.command {
            String::new()
        } else {
            format!("{} {} {} · ", launch.agent_id, model.model, route)
        };
        step.alternatives.push(format!(
            "{label}{} · {}",
            launch.executor_id, launch.project_path
        ));
    } else {
        if !step.command && !route.is_empty() {
            step.route = Some(route)
        }
        step.executor = Some(launch.executor_id);
        step.folder = Some(launch.project_path);
    }
    if !step.command {
        if different_scripts {
            step.scripts = launch
                .script_permissions
                .as_ref()
                .map(|s| serde_json::json!(s).to_string());
        }
        step.mode = Some(launch.selection.permission_mode);
        if !multiple {
            step.agent = Some(launch.agent_id);
            step.model = Some(launch.selection.model_selection.model);
        }
    }
}

fn target_choices(
    action: &WorkflowAction,
    site: Option<&garcon_contract::workflows::calls::WorkflowCall>,
    inputs: &WorkflowData,
    schema: &garcon_contract::workflows::WorkflowSchema,
) -> Result<Vec<WorkflowData>, String> {
    let mut choices = vec![WorkflowData::new()];
    for (key, dynamic, direct) in [
        (
            "project",
            action.settings.dynamic_project,
            site.and_then(|s| s.project_input.as_ref()),
        ),
        (
            "model",
            action.settings.dynamic_model,
            site.and_then(|s| s.model_input.as_ref()),
        ),
    ] {
        if !dynamic {
            continue;
        }
        let values = inputs
            .iter()
            .filter(|(name, _)| {
                direct.is_none_or(|n| *name == n)
                    && matches!(
                        (key, schema.get(*name)),
                        ("model", Some(WorkflowFieldType::Model))
                            | (
                                "project",
                                Some(
                                    WorkflowFieldType::Project | WorkflowFieldType::ProjectAllowNew
                                )
                            )
                    )
            })
            .map(|(_, v)| v)
            .collect::<Vec<_>>();
        let mut next = vec![];
        for choice in choices {
            for value in &values {
                let executor = &value["executorId"];
                if action
                    .settings
                    .executor_id
                    .as_ref()
                    .is_some_and(|id| executor != id)
                    || choice
                        .get("project")
                        .is_some_and(|p| &p["executorId"] != executor)
                {
                    continue;
                }
                if key == "model"
                    && action
                        .settings
                        .agent_id
                        .as_ref()
                        .is_some_and(|id| &value["agentId"] != id)
                {
                    continue;
                }
                if next.len() >= 1024 {
                    return Err(
                        "The workflow approval plan is too large. Use fewer destinations.".into(),
                    );
                }
                let mut item = choice.clone();
                item.insert(key.to_owned(), (*value).clone());
                next.push(item);
            }
        }
        choices = next;
    }
    Ok(choices)
}

fn script_executor<'a>(
    input: &'a ScriptStartWorkflow,
    bundle: &'a WorkflowBundle,
    chat: &'a str,
) -> &'a str {
    let defaults = bundle.run_defaults.as_ref();
    input
        .executor_id
        .as_deref()
        .or_else(|| Some(defaults?.project_spec.as_ref()?.executor_id.as_str()))
        .or_else(|| Some(defaults?.model_spec.as_ref()?.executor_id.as_str()))
        .unwrap_or(chat)
}

pub(super) fn inputs_for(
    input: &ScriptStartWorkflow,
    bundle: &WorkflowBundle,
    schema: &garcon_contract::workflows::WorkflowSchema,
    chat_executor: &str,
) -> Result<WorkflowData, String> {
    let mut data = bundle
        .run_defaults
        .as_ref()
        .map(|d| d.input_defaults.clone())
        .unwrap_or_default();
    merge_fields(&mut data, &input.inputs, schema);
    let executor = script_executor(input, bundle, chat_executor);
    for name in input.inputs.keys() {
        let Some(obj) = data.get_mut(name).and_then(Value::as_object_mut) else {
            continue;
        };
        let (required, optional): (&[(&str, &str)], &[&str]) = match schema.get(name) {
            Some(WorkflowFieldType::Project | WorkflowFieldType::ProjectAllowNew) => {
                (&[("projectPath", "project_path")], &[])
            }
            Some(WorkflowFieldType::Model) => (
                &[("agentId", "agent_id"), ("model", "model")],
                &["apiProviderId", "modelEndpointId", "thinkingMode"],
            ),
            _ => continue,
        };
        for key in obj.keys() {
            if !matches!(key.as_str(), "kind" | "executorId")
                && !required.iter().any(|(k, _)| key == *k)
                && !optional.contains(&key.as_str())
            {
                return Err(format!("Input {name:?} has an unknown field {key:?}."));
            }
        }
        for (key, field) in required {
            if !obj.contains_key(*key) {
                return Err(format!("Input {name:?} is missing field {field:?}."));
            }
        }
        obj.entry("executorId").or_insert_with(|| executor.into());
    }
    check_workflow_record(schema, &data, "input")?;
    Ok(data)
}

pub(super) fn merge_fields(
    data: &mut WorkflowData,
    fields: &garcon_contract::script::ScriptObject,
    schema: &garcon_contract::workflows::WorkflowSchema,
) {
    for (name, value) in fields {
        let mut value = serde_json::json!(value);
        if let Some(
            kind @ (WorkflowFieldType::Project
            | WorkflowFieldType::ProjectAllowNew
            | WorkflowFieldType::Model),
        ) = schema.get(name)
            && let Some(obj) = value.as_object_mut()
        {
            obj.insert(
                "kind".into(),
                Value::from(if *kind == WorkflowFieldType::Model {
                    "model"
                } else {
                    "project"
                }),
            );
            let mut rename = |from: &str, to: &str| {
                if let Some(value) = obj.remove(from) {
                    obj.insert(to.into(), value);
                }
            };
            rename("executor_id", "executorId");
            if *kind == WorkflowFieldType::Model {
                rename("agent_id", "agentId");
                rename("provider_id", "apiProviderId");
                rename("endpoint_id", "modelEndpointId");
                rename("reasoning_effort", "thinkingMode");
                for key in ["apiProviderId", "modelEndpointId", "thinkingMode"] {
                    obj.entry(key).or_insert(Value::Null);
                }
            } else {
                rename("project_path", "projectPath");
            }
        }
        data.insert(name.clone(), value);
    }
}

impl WorkflowRunService {
    pub(crate) async fn plan_script(
        &self,
        chat: &ChatId,
        input: &ScriptStartWorkflow,
        signal: &CancellationToken,
    ) -> Result<ScriptPlan, String> {
        if !self.registry.snapshot().can_start_workflow(chat) {
            return Err("A workflow chat or its descendant cannot start a workflow.".into());
        }
        let mut stored = self.driver.workflow_ceiling(chat)?;
        stored.reference = input.reference.clone();
        stored.approved.insert(Key::RunChildChats);
        let (source, bundle, label) = if let Some(text) = &input.source {
            let bundle = WorkflowBundle {
                run_defaults: None,
                entry: "main.py".into(),
                files: [("main.py".into(), text.clone())].into(),
                semantics_version: WorkflowSemanticsVersion::Monty,
            };
            (
                RunSource::Unsaved {
                    bundle: Box::new(PinnedBundle {
                        digest: bundle.digest(),
                        bundle: bundle.clone(),
                    }),
                },
                bundle,
                "Written by this chat".to_owned(),
            )
        } else {
            let def = resolve_saved(
                self.saved(signal)
                    .await
                    .map_err(|_| "Cannot list saved workflows.")?,
                input
                    .workflow
                    .as_deref()
                    .ok_or("Specify workflow or source.")?,
            )?;
            let label = format!("Saved workflow, version {}", def.head_revision);
            let (source, bundle) = self
                .source(WorkflowLaunchSource::Published {
                    definition_id: def.id,
                    revision: def.head_revision,
                })
                .await
                .map_err(|_| "The saved workflow is unavailable.")?;
            (source, bundle, label)
        };
        let filename = |file: &str| {
            if input.source.is_some() {
                "source".to_owned()
            } else {
                file.to_owned()
            }
        };
        let entry = filename(&bundle.entry);
        let saved_entry = input.source.is_none().then_some(entry.as_str());
        let diagnostic = |d: &WorkflowDiagnostic| diagnostic(d, saved_entry);
        let mut rules = vec![Key::RunChildChats];
        let mut sites = BTreeMap::new();

        let registration = bundle.files[&bundle.entry]
            .lines()
            .position(|line| line.trim_start().starts_with("workflow("))
            .unwrap_or(0)
            + 1;
        let (validation, bundle, inspection) = self
            .programs
            .validate(bundle, None, signal, true)
            .await
            .map_err(|_| "Workflow validation is unavailable.")?;
        let rights = self.driver.rights(&stored)?;
        for (file, inspected) in inspection {
            let path = file.clone();
            let file = filename(&file);
            for call in inspected.map_err(|(line, message)| format!("{file}:{line}: {message}"))? {
                if let Some(message) = call.refusal() {
                    return Err(format!("{file}:{}: {message}", call.line));
                }
                if let Some(key) = call.permission() {
                    if rights.permission(&[key]).is_err() {
                        let key = match key {
                            Key::ReadChats => "read_chats",
                            Key::ReadTickets => "read_tickets",
                            _ => "fork_chat",
                        };
                        return Err(format!(
                            "{file}:{}: wf.{} needs {key}, which this chat does not have.",
                            call.line, call.method
                        ));
                    }
                    if !rules.contains(&key) {
                        rules.push(key)
                    }
                }
                sites.insert((path.clone(), call.start), call);
            }
        }
        if let Some(d) = first_error(&validation.diagnostics) {
            return Err(diagnostic(d));
        }
        let program = validation.program.ok_or("Invalid workflow.")?;
        let inputs = inputs_for(input, &bundle, &program.inputs, &stored.source.executor_id)
            .map_err(|msg| format!("{entry}:{registration}: {msg}"))?;
        let check_inputs = |rights: &Rights<'_>| -> Result<(), String> {
            for (key, value) in &inputs {
                if matches!(
                    program.inputs.get(key),
                    Some(
                        WorkflowFieldType::Model
                            | WorkflowFieldType::Project
                            | WorkflowFieldType::ProjectAllowNew
                    )
                ) && let Some(executor) = value.get("executorId").and_then(Value::as_str)
                {
                    rights
                        .target(executor)
                        .map_err(|m| format!("{entry}:{registration}: {m}"))?;
                }
            }
            Ok(())
        };
        check_inputs(&rights)?;
        let target = self
            .script_target(chat, input, &bundle, &stored.source, &rights)
            .await
            .map_err(|msg| {
                let line = program
                    .actions
                    .iter()
                    .find_map(|a| a.source.as_ref())
                    .map_or(registration, |s| s.line as usize);
                format!("{entry}:{line}: {msg}")
            })?;
        let budget = WorkflowBudget {
            max_launches: input.max_launches.unwrap_or(100),
        };
        let (validation, bundle) = self
            .program(signal, bundle, Some((&target, &inputs)))
            .await
            .map_err(|_| "Workflow validation is unavailable.")?;
        if let Some(d) = first_error(&validation.diagnostics) {
            return Err(diagnostic(d));
        }
        let program = validation.program.ok_or("Invalid workflow.")?;
        let semantics = bundle.semantics_version;
        let bundle_digest = validation.bundle_digest;
        let location = |a: &WorkflowAction| location(a.source.as_ref(), saved_entry);
        let check_destinations = |program: &WorkflowProgram| -> Result<(), String> {
            let rights = self.driver.rights(&stored)?;
            check_inputs(&rights)?;
            for action in &program.actions {
                let executor = action
                    .settings
                    .executor_id
                    .as_ref()
                    .unwrap_or(&target.executor_id);
                rights
                    .target(executor)
                    .map_err(|m| format!("{}: {m}", location(action)))?;
            }
            Ok(())
        };
        check_destinations(&program)?;
        let plan = plan_launch(
            self.launch.as_ref(),
            &LaunchRequest {
                program: &program,
                semantics,
                bundle_digest: &bundle_digest,
                inputs_digest: &workflow_data_digest(&inputs),
                target: &target,
                inputs: &inputs,
                budget: &budget,
            },
        )
        .await
        .map_err(|_| "Cannot resolve workflow launch settings.")?;
        if let Some(d) = first_error(&plan.preview.diagnostics) {
            return Err(diagnostic(d));
        }
        let site = |action: &WorkflowAction| {
            let src = action.source.as_ref()?;
            sites.get(&(src.relative_file.clone(), src.range.as_ref()?.start))
        };
        let (expanded, choices) = expand_destinations(&program, &inputs, site, saved_entry)?;
        let alternatives = if expanded.actions.is_empty() {
            None
        } else {
            check_destinations(&expanded)?;
            let extra = plan_launch(
                self.launch.as_ref(),
                &LaunchRequest {
                    program: &expanded,
                    semantics,
                    bundle_digest: &bundle_digest,
                    inputs_digest: &workflow_data_digest(&WorkflowData::new()),
                    target: &target,
                    inputs: &WorkflowData::new(),
                    budget: &budget,
                },
            )
            .await
            .map_err(|e| e.message)?;
            if let Some(d) = first_error(&extra.preview.diagnostics) {
                return Err(diagnostic(d));
            }
            Some(extra)
        };
        let mut exact = false;
        let mut approvals = std::collections::BTreeSet::new();
        let mut steps = Vec::new();
        let rights = self.driver.rights(&stored)?;
        for action in &program.actions {
            if matches!(
                action.kind,
                WorkflowActionKind::GetTurn | WorkflowActionKind::UserDecision
            ) {
                continue;
            }
            let prompt = action.prompt.as_deref().or(action.script.as_deref());
            let at = location(action);
            let data = site(action).is_some_and(|c| c.data);
            let mut step = WorkflowApprovalStep {
                adds_data: data,
                resume: action.kind == WorkflowActionKind::ResumeAgent,
                alternatives: vec![],
                route: None,
                scripts: None,
                location: at.clone(),
                command: action.kind == WorkflowActionKind::Shell,
                text: prompt.unwrap_or("Written during the run").to_owned(),
                executor: None,
                folder: None,
                agent: None,
                model: None,
                mode: None,
                outside: false,
            };
            if step.resume {
                if rights.permission(&[Key::RunChildChats])? == Rule::Ask {
                    approvals.insert(super::super::driver::rights::resume_key(
                        &action.id, prompt, data,
                    ));
                }
                steps.push(step);
                continue;
            }
            let fork = site(action).is_some_and(|s| s.method == "fork");
            let asks = rights.asks_for_launch(fork)?;
            let targets = plan
                .action(&action.id)
                .into_iter()
                .chain(
                    choices
                        .get(&action.id)
                        .into_iter()
                        .flatten()
                        .filter_map(|id| alternatives.as_ref()?.action(id)),
                )
                .collect::<Vec<_>>();
            let executor = action
                .settings
                .executor_id
                .as_deref()
                .unwrap_or(&target.executor_id);
            let folder = action
                .settings
                .project_path
                .as_deref()
                .unwrap_or(&target.project_path);
            let outside = garcon_execution::agent_start_selection_service::outside_project(
                &stored.source.executor_id,
                &stored.source.project_path,
                executor,
                folder,
            );
            if targets.is_empty()
                && (asks || (step.command || outside)
                    && !garcon_execution::agent_start_selection_service::unrestricted_script_parent(
                        &stored.source.agent_id,
                        stored.source.permission_mode,
                        executor == stored.source.executor_id,
                    ))
            {
                return Err(format!(
                    "{at}: The destination is only known while the workflow runs. Declare the model or project as an input, or start from a chat that needs no approval for it."
                ));
            }
            let multiple = targets.len() > 1;
            for resolved in targets {
                let launch = resolved
                    .target
                    .clone()
                    .approved_launch(self.launch.generation())
                    .ok_or_else(|| format!("{at}: Cannot resolve the agent."))?;
                let child = rights
                    .launch_limits(&launch, rights.permissions())
                    .map_err(|m| format!("{at}: {m}"))?;
                let needs = rights
                    .needs_approval(&stored.source, &launch)
                    .map_err(|m| format!("{at}: {m}"))?;
                exact |= needs;
                if needs || asks {
                    approvals.insert(approval_key(&action.id, &launch, prompt, data, fork));
                    approvals.insert(workflow_json_digest(serde_json::json!(DelegatingChat {
                        agent_id: launch.agent_id.clone(),
                        executor_id: launch.executor_id.clone(),
                        project_path: launch.project_path.clone(),
                        route: launch.selection.model_selection.clone(),
                        permission_mode: launch.selection.permission_mode
                    })));
                }
                show_destination(
                    &mut step,
                    launch,
                    &stored.source,
                    multiple,
                    &child != rights.permissions(),
                );
            }
            steps.push(step);
        }
        stored.approved = rules
            .iter()
            .copied()
            .filter(|key| matches!(rights.permission(&[*key]), Ok(Rule::Ask)))
            .collect();
        stored.approved_launches = approvals;
        let title = input.title.clone();
        let presentation = ScriptApprovalPresentation {
            summary: format!("Start workflow “{}”?", program.name),
            details: {
                let commands = steps.iter().filter(|step| step.command).count();
                let chats = steps.len() - commands;
                let mut details = vec![format!(
                    "{label} · {chats} chat step{}, {commands} command step{} · up to {} launch{}",
                    if chats == 1 { "" } else { "s" },
                    if commands == 1 { "" } else { "s" },
                    budget.max_launches,
                    if budget.max_launches == 1 { "" } else { "es" }
                )];
                if let Some(title) = &title {
                    details.push(format!("Title: {title}"));
                }
                match (
                    rules.contains(&Key::ReadChats),
                    rules.contains(&Key::ReadTickets),
                ) {
                    (true, true) => details.push("Also reads chats and tickets.".into()),
                    (true, false) => details.push("Also reads chats.".into()),
                    (false, true) => details.push("Also reads tickets.".into()),
                    _ => {}
                }
                if rules.contains(&Key::ForkChat) {
                    details.push("Uses chat checkpoints or forks.".into());
                }
                details
            },
            workflow: Some(WorkflowApproval {
                version: None,
                previous_source: None,
                inputs: serde_json::to_string_pretty(&inputs).map_err(|e| e.to_string())?,
                steps,
                source: input.source.clone(),
            }),
        };
        if !garcon_contract::script::script_fits_encoded(&presentation.workflow, 256 * 1024) {
            return Err(
                "The workflow approval plan is too large. Use fewer steps or shorter inputs."
                    .into(),
            );
        }
        let identity = workflow_json_digest(serde_json::json!([
            bundle_digest,
            inputs,
            &target,
            &budget,
            plan.preview_digest(&budget),
            stored,
            presentation
        ]));
        Ok(ScriptPlan {
            prepared: PreparedStart {
                source,
                program,
                semantics,
                bundle_digest,
                plan,
                inspection: Vec::new(),
            },
            target,
            inputs,
            budget,
            title,
            rights: stored,
            identity,
            presentation,
            rules,
            exact,
        })
    }

    pub(crate) fn prepare_script_start(
        &self,
        plan: ScriptPlan,
        receipt: Receipt,
    ) -> ExecutorResult<(StartRunRequest, impl Drop + use<>)> {
        let consent = RunConsent {
            preview_digest: plan.prepared.plan.preview_digest(&plan.budget),
            bypass_confirmed: plan.prepared.plan.preview.requires_bypass_confirmation,
            confirmed_by: receipt.actor.clone(),
            confirmed_username: None,
            confirmed_at: self.now()?,
        };
        let (mut start, reservation) = plan.prepared.request(
            receipt,
            plan.target,
            plan.inputs,
            plan.budget,
            consent,
            self,
        )?;
        if let Some(name) = plan.title {
            start.snapshot.name = name;
        }
        start.snapshot.chat_rights = Some(plan.rights);
        Ok((start, reservation))
    }
}

pub(super) fn input_types(
    schema: garcon_contract::workflows::WorkflowSchema,
) -> BTreeMap<String, String> {
    schema
        .into_iter()
        .map(|(name, ty)| {
            (
                name,
                garcon_contract::workflows::field_type_name(ty).to_owned(),
            )
        })
        .collect()
}
