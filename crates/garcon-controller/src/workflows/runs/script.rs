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

fn page<T>(items: Vec<T>, offset: u64, total: u64) -> WorkflowPage<T> {
    let end = offset + items.len() as u64;
    WorkflowPage {
        items,
        total,
        next_offset: (end < total).then_some(end),
    }
}

fn summary(run: &RunSummary, rights: &WorkflowChatRights) -> ExecutorResult<WorkflowSummary> {
    let view = run_view(run);
    Ok(WorkflowSummary {
        run_id: ChatId::parse_str(&run.id)?,
        name: view.name,
        workflow_id: run.definition_id.clone(),
        revision: run.revision,
        status: view.status,
        archived: view.archived,
        reference: rights.reference.clone(),
        created_at: view.created_at,
        updated_at: view.updated_at,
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
        for def in definitions
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
        {
            let bundle = self
                .journal
                .bundle(def.bundle_digest)
                .await
                .map_err(store_error)?
                .ok_or("Missing workflow source")?;
            let (program, _) = self.program(signal, bundle.bundle, None).await?;
            let inputs = program
                .program
                .ok_or("Cannot load saved workflow inputs")?
                .inputs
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
                workflow_id: def.id,
                name: def.name,
                revision: def.head_revision,
                inputs,
            });
        }
        Ok(page(items, offset, total))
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
        for id in ids {
            let run = self.run_detail_record(&id).await?;
            let rights = run
                .snapshot
                .chat_rights
                .as_ref()
                .filter(|r| &r.chat_id == chat && self.linked(chat, &id))
                .ok_or("Workflow parent changed")?;
            items.push(summary(&run.summary, rights)?);
        }
        Ok(page(items, offset, total))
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
    let summary = summary(&page.detail.summary, rights)?;
    let view = super::super::projection::run_page_view(page);
    let mut run = ScriptWorkflowRun {
        summary,
        result: None,
        text: None,
        next_offset: None,
        error: None,
        questions: Vec::new(),
        total_chats: ids.len(),
        chat_ids: ids.into_iter().take(100).collect(),
        launches: view.budget.launches_used,
        max_launches: view.budget.max_launches,
    };
    if disclose {
        fn short(mut text: String) -> String {
            text.truncate(text.floor_char_boundary(1024));
            text
        }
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
            if offset == 0 && text.len() <= limit.min(32768) as usize {
                run.result = Some(result);
            } else {
                let start = offset as usize;
                let end = text.floor_char_boundary(
                    text.len()
                        .min(start.saturating_add(limit.min(24 * 1024) as usize)),
                );
                if start == end && start < text.len() {
                    return Err("Increase limit_bytes to fit the next character.".into());
                }
                run.text = Some(
                    text.get(start..end)
                        .ok_or("Use next_offset from the preceding page.")?
                        .to_owned(),
                );
                run.next_offset = (end < text.len()).then_some(end as u32);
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

fn target(input: &ScriptStartWorkflow, source: &DelegatingChat) -> Result<WorkflowTarget, String> {
    let executor_id = input
        .executor_id
        .clone()
        .unwrap_or_else(|| source.executor_id.clone());
    let agent_id = input
        .agent_id
        .clone()
        .unwrap_or_else(|| source.agent_id.clone());
    let project_path = input
        .project_path
        .clone()
        .unwrap_or_else(|| source.project_path.clone());
    let inherited =
        agent_id == source.agent_id && input.model.is_none() && input.provider_id.is_none();
    let model = input
        .model
        .clone()
        .unwrap_or_else(|| source.route.model.clone());
    let thinking_mode = input
        .reasoning_effort
        .as_deref()
        .map(|s| serde_json::from_value(serde_json::json!(s)))
        .transpose()
        .map_err(|_| "Unknown reasoning_effort.")?;
    let model_spec = WorkflowModelSpec {
        executor_id: executor_id.clone(),
        agent_id: agent_id.clone(),
        model,
        api_provider_id: input.provider_id.clone().or_else(|| {
            inherited
                .then(|| source.route.api_provider_id.clone())
                .flatten()
        }),
        model_endpoint_id: input.endpoint_id.clone().or_else(|| {
            inherited
                .then(|| source.route.model_endpoint_id.clone())
                .flatten()
        }),
        thinking_mode,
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
        permission_mode: input.permission_mode.or(Some(source.permission_mode)),
        script_permissions: input.script_permissions.as_ref().map(|p| p.0.clone()),
    })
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
        let target = target(input, &stored.source)?;
        let mut rules = vec![Key::RunChildChats];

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
            rights.target(&target.executor_id)?;
            for (file, inspected) in inspection {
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
                }
            }
        }
        if let Some(d) = first_error(&validation.diagnostics) {
            return Err(diagnostic(d));
        }
        let program = validation.program.ok_or("Invalid workflow.")?;
        let inputs = inputs_for(input, &bundle, &program)
            .map_err(|msg| format!("{entry}:{registration}: {msg}"))?;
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
                location: at.clone(),
                command: action.kind == WorkflowActionKind::Shell,
                text: prompt.unwrap_or("Prompt resolved at runtime").to_owned(),
                executor: None,
                folder: None,
                agent: None,
                model: None,
                mode: None,
                outside: false,
            };
            let Some((dest, agent)) = plan
                .action(&action.id)
                .and_then(|a| a.target.agent.as_ref().map(|agent| (&a.target, agent)))
            else {
                if prompt.is_none() && rights.permission(&[Key::RunChildChats])? == Rule::Ask {
                    return Err(format!(
                        "{at}: The prompt is only known while the workflow runs. Write it out, or start the workflow from a chat that may send it without approval."
                    ));
                }
                steps.push(step);
                continue;
            };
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
            rights
                .launch_limits(&launch, rights.permissions())
                .map_err(|m| format!("{at}: {m}"))?;
            let needs = rights
                .needs_approval(&stored.source, &launch)
                .map_err(|m| format!("{at}: {m}"))?;
            exact |= needs;
            if needs || rights.permission(&rules)? == Rule::Ask {
                if prompt.is_none() {
                    return Err(format!(
                        "{at}: The prompt is only known while the workflow runs. Write it out, or start the workflow from a chat that may send it without approval."
                    ));
                }
                approvals.insert(approval_key(&action.id, &launch, prompt));
                approvals.insert(workflow_json_digest(serde_json::json!(DelegatingChat {
                    agent_id: launch.agent_id.clone(),
                    executor_id: launch.executor_id.clone(),
                    project_path: launch.project_path.clone(),
                    route: launch.selection.model_selection.clone(),
                    permission_mode: launch.selection.permission_mode
                })));
            }
            step.outside = garcon_execution::agent_start_selection_service::outside_project(
                &stored.source.executor_id,
                &stored.source.project_path,
                &launch.executor_id,
                &launch.project_path,
            );
            step.executor = Some(launch.executor_id);
            step.folder = Some(launch.project_path);
            if !step.command {
                step.agent = Some(launch.agent_id);
                step.model = Some(launch.selection.model_selection.model);
                step.mode = Some(launch.selection.permission_mode);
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
                    "{label} · {chats} chat{}, {commands} command{} · up to {} launch{}",
                    if chats == 1 { "" } else { "s" },
                    if commands == 1 { "" } else { "s" },
                    budget.max_launches,
                    if budget.max_launches == 1 { "" } else { "es" }
                )];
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

    pub(crate) async fn start_script(
        &self,
        plan: ScriptPlan,
        receipt: Receipt,
    ) -> ExecutorResult<WorkflowRun> {
        let consent = RunConsent {
            preview_digest: plan.prepared.plan.preview_digest(&plan.budget),
            bypass_confirmed: plan.prepared.plan.preview.requires_bypass_confirmation,
            confirmed_by: receipt.actor.clone(),
            confirmed_username: None,
            confirmed_at: self.now()?,
        };
        let (mut start, _reservation) = plan.prepared.request(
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
        let parent = plan.rights.chat_id.clone();
        start.snapshot.chat_rights = Some(plan.rights);
        self.start_registered(start, Some(parent)).await
    }
}
