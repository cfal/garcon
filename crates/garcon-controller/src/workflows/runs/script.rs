use super::*;
use garcon_contract::chat_id::ChatId;
use garcon_contract::script::{SavedWorkflow, ScriptWorkflowRun, WorkflowPage, WorkflowSummary};
use garcon_contract::script_permissions::WorkflowApprovalStep;
use garcon_stores::workflows::records::{DefinitionSummary, RunSummary};

use super::super::driver::{ports::ApprovedLaunch, rights::approval_key};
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

const PAGE_BYTES: usize = garcon_contract::script::SCRIPT_MAX_VALUE_BYTES - 256;

fn short(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(1024));
    text
}

fn summary(
    run: &RunSummary,
    rights: &WorkflowChatRights,
    disclose: bool,
) -> ExecutorResult<WorkflowSummary> {
    let view = run_view(run);
    Ok(WorkflowSummary {
        run_id: ChatId::parse_str(&run.id)?,
        name: short(view.name),
        workflow_id: if disclose {
            run.definition_id.clone()
        } else {
            None
        },
        revision: if disclose { run.revision } else { None },
        status: view.status,
        archived: disclose.then_some(view.archived),
        reference: if disclose {
            rights.reference.clone()
        } else {
            None
        },
        created_at: disclose.then_some(view.created_at),
        updated_at: disclose.then_some(view.updated_at),
    })
}

impl WorkflowRunService {
    async fn saved(&self, signal: &CancellationToken) -> ExecutorResult<Vec<DefinitionSummary>> {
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
            let cached = self
                .programs
                .input_schemas
                .borrow()
                .get(&def.bundle_digest)
                .cloned();
            let schema = if let Some(schema) = cached {
                Some(schema)
            } else {
                self.saved_inputs(&def.bundle_digest, signal).await.ok()
            };
            let error = schema
                .is_none()
                .then(|| "The saved workflow could not be read.".to_owned());
            let inputs = schema
                .unwrap_or_default()
                .into_iter()
                .map(|(name, ty)| {
                    (
                        name,
                        serde_json::json!(ty)
                            .as_str()
                            .unwrap_or("project")
                            .to_owned(),
                    )
                })
                .collect();
            items.push(SavedWorkflow {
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

    async fn saved_inputs(
        &self,
        digest: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<garcon_contract::workflows::WorkflowSchema> {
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

pub(crate) fn child_details(
    page: garcon_stores::workflows::records::RunPageRecord,
    disclose: bool,
    ids: Vec<ChatId>,
    offset: u32,
    limit: u32,
) -> ExecutorResult<ScriptWorkflowRun> {
    let rights = page
        .detail
        .snapshot
        .chat_rights
        .as_ref()
        .ok_or("Missing parent")?;
    let summary = summary(&page.detail.summary, rights, disclose)?;
    let view = super::super::projection::run_page_view(page);
    let mut run = ScriptWorkflowRun {
        redacted: !disclose,
        summary,
        result: None,
        text: None,
        next_offset: None,
        error: None,
        questions: Vec::new(),
        total_chats: if disclose { ids.len() } else { 0 },
        chat_ids: ids
            .into_iter()
            .take(if disclose { 100 } else { 0 })
            .collect(),
        launches: if disclose {
            view.budget.launches_used
        } else {
            0
        },
        max_launches: if disclose {
            view.budget.max_launches
        } else {
            0
        },
    };
    if disclose {
        run.error = view.diagnostic.map(|d| short(d.message));
        run.questions = view
            .pending
            .into_iter()
            .filter_map(|q| q.prompt)
            .take(16)
            .map(short)
            .collect();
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
    }
    Ok(run)
}

pub(crate) struct ScriptPlan {
    prepared: PreparedStart,
    target: WorkflowTarget,
    inputs: WorkflowData,
    budget: WorkflowBudget,
    title: Option<String>,
    rights: WorkflowChatRights,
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
            "No saved workflow matches {name:?}. Call list_workflows() for the names and IDs."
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
    ) -> Result<WorkflowTarget, String> {
        let defaults = bundle.run_defaults.clone().unwrap_or_default();
        let project = defaults.project_spec.as_ref();
        let model = defaults.model_spec.as_ref();
        let executor_id = input
            .executor_id
            .clone()
            .or_else(|| project.map(|s| s.executor_id.clone()))
            .or_else(|| model.map(|s| s.executor_id.clone()))
            .unwrap_or_else(|| source.executor_id.clone());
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
        let explicit = input.model.is_some()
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

fn target_choices(
    action: &WorkflowAction,
    site: Option<&garcon_contract::workflows::calls::WorkflowCall>,
    target: &WorkflowTarget,
    inputs: &WorkflowData,
    schema: &garcon_contract::workflows::WorkflowSchema,
) -> Result<Vec<WorkflowData>, String> {
    let mut choices = vec![WorkflowData::new()];
    for (key, dynamic, direct, default) in [
        (
            "project",
            action.settings.dynamic_project,
            site.and_then(|s| s.project_input.as_ref()),
            serde_json::json!(target.project_spec),
        ),
        (
            "model",
            action.settings.dynamic_model,
            site.and_then(|s| s.model_input.as_ref()),
            serde_json::json!(target.model_spec),
        ),
    ] {
        if !dynamic {
            continue;
        }
        let mut values = inputs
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
        if values.is_empty() {
            return Ok(vec![]);
        }
        if direct.is_none() && !default.is_null() && !values.contains(&&default) {
            values.push(&default)
        }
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

fn inputs_for(
    input: &ScriptStartWorkflow,
    bundle: &WorkflowBundle,
    program: &WorkflowProgram,
) -> Result<WorkflowData, String> {
    let mut data = bundle
        .run_defaults
        .as_ref()
        .map(|d| d.input_defaults.clone())
        .unwrap_or_default();
    for (name, value) in &input.inputs {
        let mut value = serde_json::json!(value);
        if let Some(
            kind @ (WorkflowFieldType::Project
            | WorkflowFieldType::ProjectAllowNew
            | WorkflowFieldType::Model),
        ) = program.inputs.get(name)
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
            for (from, to) in [
                ("executor_id", "executorId"),
                ("project_path", "projectPath"),
                ("agent_id", "agentId"),
                ("provider_id", "apiProviderId"),
                ("endpoint_id", "modelEndpointId"),
                ("reasoning_effort", "thinkingMode"),
            ] {
                if let Some(v) = obj.remove(from) {
                    obj.insert(to.into(), v);
                }
            }
            if *kind == WorkflowFieldType::Model {
                for key in ["apiProviderId", "modelEndpointId", "thinkingMode"] {
                    obj.entry(key).or_insert(Value::Null);
                }
            }
        }
        data.insert(name.clone(), value);
    }
    check_workflow_record(&program.inputs, &data, "input")?;
    Ok(data)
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
        let diagnostic = |d: &WorkflowDiagnostic| {
            format!(
                "{}:{}: {}",
                d.source
                    .as_ref()
                    .map(|s| filename(&s.relative_file))
                    .unwrap_or_else(|| entry.clone()),
                d.source.as_ref().map_or(1, |s| s.line),
                d.message
            )
        };
        let mut rules = vec![Key::RunChildChats];
        let mut sites = std::collections::BTreeMap::new();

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
        {
            let rights = self.driver.rights(&stored)?;
            if let Some(executor) = &input.executor_id {
                rights.target(executor)?;
            }
            if let Some(defaults) = &bundle.run_defaults {
                if let Some(project) = &defaults.project_spec {
                    rights.target(&project.executor_id)?;
                }
                if let Some(model) = &defaults.model_spec {
                    rights.target(&model.executor_id)?;
                }
                for value in defaults.input_defaults.values() {
                    if let Some(executor) = value.get("executorId").and_then(Value::as_str) {
                        rights.target(executor)?;
                    }
                }
            }
            for (file, inspected) in inspection {
                let path = file.clone();
                let file = filename(&file);
                for call in
                    inspected.map_err(|(line, message)| format!("{file}:{line}: {message}"))?
                {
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
        }
        if let Some(d) = first_error(&validation.diagnostics) {
            return Err(diagnostic(d));
        }
        let program = validation.program.ok_or("Invalid workflow.")?;
        let inputs = inputs_for(input, &bundle, &program)
            .map_err(|msg| format!("{entry}:{registration}: {msg}"))?;
        let rights = self.driver.rights(&stored)?;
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
        let target = self
            .script_target(chat, input, &bundle, &stored.source)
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
        let location = |a: &WorkflowAction| {
            format!(
                "{}:{}",
                a.source
                    .as_ref()
                    .map(|s| filename(&s.relative_file))
                    .unwrap_or_else(|| entry.clone()),
                a.source.as_ref().map_or(1, |s| s.line)
            )
        };
        let rights = self.driver.rights(&stored)?;
        for a in &program.actions {
            if let Some(executor) = &a.settings.executor_id {
                rights
                    .target(executor)
                    .map_err(|m| format!("{}: {m}", location(a)))?;
            }
        }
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
        let mut choices = std::collections::BTreeMap::new();
        let mut expanded = WorkflowProgram {
            name: program.name.clone(),
            actions: vec![],
            inputs: Default::default(),
        };
        for action in &program.actions {
            if !super::super::preview::deferred(action) {
                continue;
            }
            for data in target_choices(action, site(action), &target, &inputs, &program.inputs)? {
                let mut resolved = super::super::launch::invocation(action, &data)
                    .map_err(|e| format!("{}: {}", location(action), e.message))?;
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
        let alternatives = if expanded.actions.is_empty() {
            None
        } else {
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
            let mut step = WorkflowApprovalStep {
                adds_data: site(action).is_some_and(|c| c.data),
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
                    approvals.insert(action.id.clone());
                    approvals.insert(super::super::driver::rights::resume_key(
                        &action.id,
                        prompt,
                        step.adds_data,
                    ));
                }
                steps.push(step);
                continue;
            }
            let fork = site(action).is_some_and(|s| s.method == "fork");
            let keys = if fork {
                &[Key::RunChildChats, Key::ForkChat][..]
            } else {
                &[Key::RunChildChats][..]
            };
            let asks = rights.permission(keys)? == Rule::Ask;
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
            if targets.is_empty()
                && (asks || step.command
                    && !garcon_execution::agent_start_selection_service::unrestricted_script_parent(
                        &stored.source.agent_id,
                        stored.source.permission_mode,
                        true,
                    ))
            {
                return Err(format!(
                    "{at}: The destination is only known while the workflow runs. Use a model or project input, or write the destination out."
                ));
            }
            let multiple = targets.len() > 1;
            for resolved in targets {
                let dest = &resolved.target;
                let agent = dest
                    .agent
                    .as_ref()
                    .ok_or_else(|| format!("{at}: Cannot resolve the agent."))?;
                let launch = ApprovedLaunch {
                    provider_revision: agent.provider_revision,
                    executor_id: dest.executor_id.clone(),
                    project_path: dest.project_path.clone(),
                    requested_project_path: dest.requested_project_path.clone(),
                    agent_id: agent.agent_id.clone(),
                    selection: agent.selection.clone(),
                    script_permissions: dest.script_permissions.clone(),
                    generation: self.launch.generation(),
                };
                let child = rights
                    .launch_limits(&launch, rights.permissions())
                    .map_err(|m| format!("{at}: {m}"))?;
                let needs = rights
                    .needs_approval(&stored.source, &launch)
                    .map_err(|m| format!("{at}: {m}"))?;
                exact |= needs;
                if needs || asks || super::super::preview::deferred(action) {
                    approvals.insert(action.id.clone());
                    approvals.insert(approval_key(
                        &action.id,
                        &launch,
                        prompt,
                        step.adds_data,
                        fork,
                    ));
                    if needs || asks {
                        approvals.insert(workflow_json_digest(serde_json::json!(DelegatingChat {
                            agent_id: launch.agent_id.clone(),
                            executor_id: launch.executor_id.clone(),
                            project_path: launch.project_path.clone(),
                            route: launch.selection.model_selection.clone(),
                            permission_mode: launch.selection.permission_mode
                        })));
                    }
                }
                step.outside |= garcon_execution::agent_start_selection_service::outside_project(
                    &stored.source.executor_id,
                    &stored.source.project_path,
                    &launch.executor_id,
                    &launch.project_path,
                );
                let model = &launch.selection.model_selection;
                let route = [
                    model.api_provider_id.as_deref(),
                    model.model_endpoint_id.as_deref(),
                ]
                .into_iter()
                .flatten()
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
                    if &child != rights.permissions() {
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
