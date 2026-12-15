use garcon_chats::agent_start_controller::{
    AgentStartFailureKind, AgentStartRequest, AgentStartSnapshot,
};
use garcon_chats::{
    agent_delegation::is_direct_delegated_child,
    agent_resume_controller::{AgentResumeFailureKind, AgentResumeRequest},
};
use garcon_contract::script::{
    ScriptChatReceipt, ScriptChatTurn, ScriptResumeChat, ScriptStartChat,
};
use garcon_execution::{
    agent_start_selection_service::{
        DelegatedScriptCeiling, delegated_provider_mode_allowed,
        delegated_script_provider_mode_allowed, delegated_start_requires_change_target,
        provider_mode_is_narrower, resolve_script_start_selection,
    },
    control_state::ScriptControlCheck,
    interactive_read::read_before,
    managed_operation::ManagedStopOutcome,
};

use super::*;

impl Operations {
    pub(super) async fn start_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        start: &ScriptStartChat,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let refuse = || {
            delegation_error(
                request.index,
                "START_REFUSED",
                "The delegated launch is not available under the current selection.",
            )
        };
        let origin = &request.invocation.origin;
        let mut keys = vec![ScriptPermissionKey::StartChat];
        if start.copy_history {
            keys.push(ScriptPermissionKey::CopyHistory);
        }
        let source = self.preflight(request, &keys)?;
        let parent = self
            .scope
            .chats
            .get_chat(&source.chat_id)
            .ok_or_else(refuse)?;
        let target_executor = start
            .executor_id
            .as_deref()
            .unwrap_or(&origin.scope.executor_id);
        let target_agent = start.agent_id.as_deref().unwrap_or(&parent.agent_id);
        if target_executor != source.executor_id
            || target_agent != parent.agent_id
            || (start.provider_id.is_some() && parent.api_provider_id.is_none())
            || start
                .permission_mode
                .is_some_and(|mode| mode != parent.permission_mode)
            || start
                .reasoning_effort
                .as_deref()
                .is_some_and(|mode| mode != parent.thinking_mode.as_str())
        {
            keys.push(ScriptPermissionKey::ChangeTarget);
            self.preflight(request, &keys)?;
        }
        let notify = if start.notify {
            Some(self.children.reserve().ok_or_else(refuse)?)
        } else {
            None
        };
        let instance = self
            .scope
            .executors
            .ready_instance_id(target_executor)
            .map_err(|_| refuse())?;
        let catalog = tokio::time::timeout_at(
            request.budget.deadline(),
            self.selection.catalog(target_agent, Some(target_executor)),
        )
        .await;
        self.preflight(request, &keys)?;
        let catalog = catalog.map_err(|_| refuse())?.map_err(|_| refuse())?;
        let defaults = self.scope.settings.snapshot().execution_defaults.clone();
        let approved = resolve_script_start_selection(&catalog, start, &defaults, &parent)
            .map_err(|_| refuse())?;
        let selected = &approved.selection;
        let change_target = delegated_start_requires_change_target(
            &parent,
            &approved.agent_id,
            &approved.executor_id,
            selected,
        );
        if change_target && !keys.contains(&ScriptPermissionKey::ChangeTarget) {
            keys.push(ScriptPermissionKey::ChangeTarget);
            self.preflight(request, &keys)?;
        }
        let exact_target_approval = !delegated_provider_mode_allowed(
            &self.directory,
            &parent,
            &approved.agent_id,
            &approved.executor_id,
            selected,
        );
        if exact_target_approval
            && (origin.legacy
                || origin.profile != ScriptTurnProfile::Interactive
                || !change_target
                || !delegated_script_provider_mode_allowed(
                    &self.directory,
                    &parent,
                    &approved.agent_id,
                    &approved.executor_id,
                    selected,
                    true,
                ))
        {
            return Err(delegation_error(
                request.index,
                "PERMISSION_DENIED",
                "The delegated provider permission mode is broader than the parent's or cannot be compared.",
            ));
        }
        let model = &selected.model_selection;
        let provider_route = model
            .api_provider_id
            .as_ref()
            .map(|id| {
                let provider = catalog
                    .catalog
                    .api_providers
                    .iter()
                    .find(|provider| &provider.id == id)
                    .ok_or_else(refuse)?;
                let endpoint = provider
                    .endpoints
                    .iter()
                    .find(|endpoint| {
                        Some(&endpoint.id) == model.model_endpoint_id.as_ref()
                            && Some(endpoint.protocol) == model.model_protocol
                    })
                    .ok_or_else(refuse)?;
                Ok::<_, ScriptResultError>((id.clone(), endpoint.id.clone(), provider.revision))
            })
            .transpose()?;
        let route_current = {
            let providers = self.selection.api_providers.clone();
            let executor = approved.executor_id.clone();
            let route = provider_route.clone();
            Rc::new(move || {
                route.as_ref().is_none_or(|(provider, endpoint, revision)| {
                    providers.endpoint_revision_is_current(&executor, provider, endpoint, *revision)
                })
            })
        };
        let project = tokio::time::timeout_at(
            request.budget.deadline(),
            garcon_execution::command_project_path::resolve_start_project_path(
                &parent.project_path,
                |path| {
                    self.scope.executors.inspect_project(
                        path,
                        Some(target_executor),
                        Some(read_before(
                            Some(dispatch_deadline_ms(request.budget.deadline())),
                            Some(request.signal.clone()),
                        )),
                    )
                },
            ),
        )
        .await;
        self.check_request(request)?;
        let project = project.map_err(|_| refuse())?.map_err(|_| refuse())?;
        let (preamble_revision, requirements) = if start.preambles.is_empty() {
            (None, None)
        } else {
            let catalog = self.scope.preambles.snapshot();
            let selection = garcon_contract::preambles::ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: start.preambles.clone(),
            };
            let requirements = garcon_stores::preambles::selection::script_requirements(
                &selection,
                &catalog,
                &project,
                Some(target_executor),
            )
            .map_err(|_| refuse())?;
            (Some(catalog.revision), requirements)
        };
        let workspace = self.scope.policy(origin.legacy).ok_or_else(refuse)?;
        let child = start
            .script_permissions
            .clone()
            .unwrap_or_else(|| origin.permissions.clone());
        let requires_scripts = requirements.is_some();
        if let Some(requirements) = requirements {
            use garcon_contract::script_permissions::{
                ScriptPermissionMode, resolve_script_policy,
            };
            if child.mode() == ScriptPermissionMode::Off
                || !workspace.scripts_enabled
                || !self.scope.executors.is_script_ready(target_executor)
            {
                return Err(refuse());
            }
            if requirements.requires_persist {
                let (limits, _) = crate::script_permissions::executor_policy(
                    &self.scope.executors,
                    &workspace,
                    target_executor,
                )
                .ok_or_else(refuse)?;
                let effective = resolve_script_policy(
                    true,
                    &workspace.script_defaults,
                    &child,
                    limits,
                    ScriptTurnProfile::Unattended,
                );
                if required_script_permission(&effective, &[ScriptPermissionKey::Persist])
                    != ScriptPermissionValue::Allow
                {
                    return Err(refuse());
                }
            }
        }
        let source_ceiling =
            DelegatedScriptCeiling::capture(&self.scope.executors, &workspace, &source.executor_id)
                .ok_or_else(refuse)?;
        let target_ceiling =
            DelegatedScriptCeiling::capture(&self.scope.executors, &workspace, target_executor)
                .ok_or_else(refuse)?;
        if !source_ceiling.permits_child(
            &target_ceiling,
            &workspace,
            &origin.permissions,
            origin.profile,
            &child,
        ) {
            return Err(delegation_error(
                request.index,
                "PERMISSION_DENIED",
                "A child cannot have broader script permissions than its parent.",
            ));
        }
        let chat = self
            .ids
            .allocate(|chat| self.scope.chats.has_chat(chat))
            .map_err(|_| refuse())?;
        let mut details = vec![
            format!("{} on {}", approved.agent_id, approved.executor_id),
            project.clone(),
            format!("{} / {}", model.model, selected.permission_mode.as_str()),
        ];
        if change_target && let Some((provider, endpoint, _)) = &provider_route {
            details.push(format!("Provider {provider}, endpoint {endpoint}"));
        }
        details.push(if start.copy_history {
            format!(
                "Copy this chat through message {}",
                request.invocation.ordinal
            )
        } else {
            "Start without history".into()
        });
        if !start.preambles.is_empty() {
            details.push(workspace::approval_preview(format!(
                "Preambles: {}",
                start.preambles.join(", ")
            )));
        }
        details.push(workspace::approval_preview(start.prompt.clone()));
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules: keys,
            exact_digest: digest(&(
                start,
                &approved,
                &child,
                &project,
                &instance,
                &chat,
                &target_ceiling,
                &provider_route,
                preamble_revision,
            ))
            .map_err(|_| refuse())?,
            session_scope_digest: if exact_target_approval {
                None
            } else {
                Some(
                    digest(&(
                        "start_chat",
                        start,
                        &approved,
                        &child,
                        &project,
                        &instance,
                        start.copy_history.then_some(request.invocation.ordinal),
                        &target_ceiling,
                        &provider_route,
                        preamble_revision,
                    ))
                    .map_err(|_| refuse())?,
                )
            },
            presentation: ScriptApprovalPresentation {
                summary: "Start a delegated child".into(),
                details,
            },
        };
        if !route_current()
            || self.scope.chats.get_chat(&source.chat_id).as_ref() != Some(&parent)
            || self
                .scope
                .executors
                .ready_instance_id(target_executor)
                .as_ref()
                .ok()
                != Some(&instance)
        {
            return Err(refuse());
        }
        let approval_mode = if exact_target_approval {
            ScriptApprovalMode::ExactTarget
        } else {
            ScriptApprovalMode::Policy
        };
        let permit = self
            .ask_with_mode(request, &source, &operation, approval_mode)
            .await?;
        let deadline = request.budget.deadline();
        let source_key = format!("chat:{}", source.chat_id);
        let target_key = format!("chat:{chat}");
        self.chat_lock
            .run_exclusive_many(&[&source_key, &target_key], || async {
                self.check_request(request)?;
                let current = || {
                    self.scope.is_current(origin)
                        && (!requires_scripts
                            || self.scope.executors.is_script_ready(target_executor))
                        && preamble_revision
                            .is_none_or(|revision| self.scope.preambles.revision() == revision)
                        && route_current()
                        && self.scope.chats.get_chat(&source.chat_id).as_ref() == Some(&parent)
                        && self
                            .scope
                            .executors
                            .ready_instance_id(target_executor)
                            .as_ref()
                            .ok()
                            == Some(&instance)
                        && !self.scope.chats.has_chat(&chat)
                        && !request.signal.is_cancelled()
                        && Instant::now() < deadline
                        && DelegatedScriptCeiling::capture(
                            &self.scope.executors,
                            &workspace,
                            target_executor,
                        )
                        .as_ref()
                            == Some(&target_ceiling)
                };
                if !current() {
                    return Err(refuse());
                }
                let disclosure = Rc::new(
                    self.approvals
                        .recheck(permit, &operation)
                        .map_err(|error| policy_error(request.index, "start_chat", error))?,
                );
                let disclosed: ScriptDisclosureGuard = Rc::new({
                    let approvals = self.approvals.clone();
                    move || approvals.recheck_disclosure(&disclosure).is_ok()
                });
                let guard = ScriptControlCheck::new({
                    let scope = self.scope.clone();
                    let origin = origin.clone();
                    let parent = parent.clone();
                    let disclosed = disclosed.clone();
                    let target_executor = target_executor.to_owned();
                    let target = chat.clone();
                    let project = project.clone();
                    let agent = approved.agent_id.clone();
                    let selection = approved.selection.clone();
                    let child = child.clone();
                    let preambles = start.preambles.clone();
                    let directory = self.directory.clone();
                    let route_current = route_current.clone();
                    let prior = request.prior_disclosure.clone();
                    move || {
                        prior()
                            && disclosed()
                            && route_current()
                            && scope.is_current(&origin)
                            && Instant::now() < deadline
                            && scope.chats.get_chat(origin.ledger_key.chat_id()).as_ref()
                                == Some(&parent)
                            && (!requires_scripts
                                || scope.executors.is_script_ready(&target_executor))
                            && preamble_revision
                                .is_none_or(|revision| scope.preambles.revision() == revision)
                            && delegated_script_provider_mode_allowed(
                                &directory,
                                &parent,
                                &agent,
                                &target_executor,
                                &selection,
                                exact_target_approval,
                            )
                            && scope
                                .executors
                                .ready_instance_id(&target_executor)
                                .as_ref()
                                .ok()
                                == Some(&instance)
                            && DelegatedScriptCeiling::capture(
                                &scope.executors,
                                &workspace,
                                &target_executor,
                            )
                            .as_ref()
                                == Some(&target_ceiling)
                            && scope.chats.get_chat(&target).is_none_or(|entry| {
                                entry.parent_chat_id.as_deref() == Some(origin.ledger_key.chat_id())
                                    && effective_executor_id(entry.executor_id.as_deref())
                                        == target_executor
                                    && entry.project_path == project
                                    && entry.agent_id == agent
                                    && entry.model == selection.model_selection.model
                                    && entry.api_provider_id.as_deref()
                                        == selection.model_selection.api_provider_id.as_deref()
                                    && entry.model_endpoint_id.as_deref()
                                        == selection.model_selection.model_endpoint_id.as_deref()
                                    && entry.model_protocol
                                        == selection.model_selection.model_protocol
                                    && entry.permission_mode == selection.permission_mode
                                    && entry.thinking_mode == selection.thinking_mode
                                    && entry.agent_settings_by_id.get(&agent)
                                        == Some(&selection.agent_settings)
                                    && entry.preamble_selection.ordered_preamble_ids == preambles
                                    && entry.script_permissions == child
                            })
                    }
                });
                let outcome = self
                    .starts
                    .submit_script_start_locked(
                        AgentStartRequest {
                            selection: approved.selection,
                            agent_id: &approved.agent_id,
                            executor_id: &approved.executor_id,
                            chat_id: &chat,
                            parent_chat_id: &source.chat_id,
                            source_view_id: &origin.view_id,
                            client_request_id: uuid::Uuid::new_v4().to_string(),
                            client_message_id: uuid::Uuid::new_v4().to_string(),
                            command: &start.prompt,
                            project_path: &project,
                            title: start.title.as_deref(),
                            transcript_snapshot: start.copy_history.then_some(AgentStartSnapshot {
                                source_chat_id: &source.chat_id,
                                view_id: &origin.view_id,
                                ordinal: request.invocation.ordinal,
                            }),
                        },
                        garcon_execution::start_commands::ApprovedScriptStart {
                            scripted: !origin.legacy,
                            permissions: child,
                            guard,
                            preambles: start.preambles.clone(),
                            reference: start.reference.clone(),
                            exact_target_approval,
                        },
                        request.signal,
                        dispatch_deadline_ms(deadline),
                    )
                    .await;
                let mut after_result = None;
                let (answer, status, turn_id) = match outcome {
                    Ok(accepted) => {
                        let turn_id = accepted.turn_id;
                        if let Some(permit) = notify {
                            after_result = self.children.watch(
                                request,
                                garcon_contract::script_result::ScriptChildKind::StartChat,
                                &chat,
                                &turn_id,
                                start.reference.clone(),
                                disclosed.clone(),
                                permit,
                            );
                        }
                        (accepted.start)();
                        (
                            Ok(ScriptCallResult::StartChat(ScriptChatTurn {
                                delivery: None,
                                chat_id: chat.clone(),
                                turn_id: turn_id.clone(),
                            })),
                            ScriptEffectStatus::Accepted,
                            Some(turn_id),
                        )
                    }
                    Err(error) => {
                        let status = match error.kind {
                            AgentStartFailureKind::AggregateOrRenamed => {
                                ScriptEffectStatus::Unknown
                            }
                            AgentStartFailureKind::Preamble(_) => {
                                ScriptEffectStatus::PreambleRejected
                            }
                            _ => ScriptEffectStatus::Rejected,
                        };
                        let error = if status == ScriptEffectStatus::Unknown {
                            delegation_error(
                                request.index,
                                "START_UNKNOWN",
                                "The delegated child may have been created.",
                            )
                        } else {
                            refuse()
                        };
                        (Err(error), status, None)
                    }
                };
                let chat_id = (status == ScriptEffectStatus::Accepted
                    || status == ScriptEffectStatus::Unknown
                    || self.scope.chats.has_chat(&chat))
                .then_some(chat);
                Ok(ScriptHostOutcome {
                    answer,
                    effect: Some(ScriptEffect::StartChat {
                        call_index: request.index,
                        status,
                        reference: start.reference.clone(),
                        chat_id,
                        turn_id,
                    }),
                    disclosure: Some(disclosed),
                    after_result,
                })
            })
            .await
    }
}

fn delegation_error(index: u32, code: &str, message: &str) -> ScriptResultError {
    error(index, "start_chat", code, message)
}

fn dispatch_deadline_ms(deadline: Instant) -> f64 {
    garcon_base::performance_clock::performance_now_ms()
        + deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            * 1000.0
}

#[derive(Clone, Copy)]
pub(super) enum ChildControl<'a> {
    Resume(&'a ScriptResumeChat),
    Stop,
    Delete,
}

impl Operations {
    pub(super) async fn child_control(
        &self,
        request: &ScriptHostRequest<'_>,
        chat: &ChatId,
        control: ChildControl<'_>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let summary = match control {
            ChildControl::Resume(_) => "Resume a delegated child",
            ChildControl::Stop => "Stop a delegated child",
            ChildControl::Delete => "Delete a delegated child and stop any active turn",
        };
        let fail = |code, message| error(request.index, function, code, message);
        let refuse = || {
            fail(
                "CHILD_COMMAND_REFUSED",
                "The directly delegated child is unavailable.",
            )
        };
        let origin = &request.invocation.origin;
        let mut rules = vec![request.call.function().permission()];
        let source = self.preflight(request, &rules)?;
        let entry = self.scope.chats.get_chat(chat).ok_or_else(refuse)?;
        if !is_direct_delegated_child(&source.chat_id, chat, entry.parent_chat_id.as_deref()) {
            return Err(refuse());
        }
        let is_resume = matches!(control, ChildControl::Resume(_));
        if is_resume && self.scope.settings.is_archived(chat) {
            return Err(refuse());
        }
        let parent_revision = self.scope.chats.parent_revision(chat).ok_or_else(refuse)?;
        let launch = entry.script_launch.clone();
        if is_resume && effective_executor_id(entry.executor_id.as_deref()) != source.executor_id {
            rules.push(ScriptPermissionKey::ChangeTarget);
            self.preflight(request, &rules)?;
        }
        let source_target = capture_target(&self.scope, &source.chat_id).ok_or_else(refuse)?;
        let target = capture_target(&self.scope, chat).ok_or_else(refuse)?;
        if is_resume
            && !rules.contains(&ScriptPermissionKey::ChangeTarget)
            && (target.executor_id != source_target.executor_id
                || target.agent_id != source_target.agent_id
                || target.project != source_target.project
                || target.route != source_target.route
                || !provider_mode_is_narrower(
                    source_target.permission_mode,
                    target.permission_mode,
                ))
        {
            rules.push(ScriptPermissionKey::ChangeTarget);
            self.preflight(request, &rules)?;
        }
        if is_resume && !supports_conversation(&self.directory, &target) {
            return Err(refuse());
        }
        let stop_turn = match control {
            ChildControl::Stop | ChildControl::Delete => {
                self.coordinator.capture_script_stop_turn(chat)
            }
            ChildControl::Resume(_) => None,
        };
        let notify = if matches!(control, ChildControl::Resume(resume) if resume.notify) {
            Some(self.children.reserve().ok_or_else(refuse)?)
        } else {
            None
        };
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&(
                &request.call,
                &source_target,
                &target,
                &stop_turn,
                parent_revision,
                &launch,
            ))
            .map_err(|_| refuse())?,
            session_scope_digest: if matches!(control, ChildControl::Delete) {
                None
            } else {
                Some(
                    digest(&(
                        function,
                        &request.call,
                        &source_target,
                        &target,
                        parent_revision,
                        &launch,
                    ))
                    .map_err(|_| refuse())?,
                )
            },
            presentation: ScriptApprovalPresentation {
                summary: summary.into(),
                details: std::iter::once(format!(
                    "{} on {} ({}, {}, {})",
                    target.chat_id,
                    target.executor_id,
                    target.project,
                    target.route.model,
                    target.permission_mode.as_str()
                ))
                .chain(match control {
                    ChildControl::Resume(resume) => Some(resume.prompt.clone()),
                    ChildControl::Stop | ChildControl::Delete => None,
                })
                .collect(),
            },
        };
        let permit = self.ask(request, &source, &operation).await?;
        let deadline = request.budget.deadline();
        let (source_key, target_key) = (format!("chat:{}", source.chat_id), format!("chat:{chat}"));
        self.chat_lock.run_exclusive_many(&[&source_key, &target_key], || async {
            self.check_request(request)?;
            let target_current = move |scope: &Scope, target: &MessageTarget, parent: &ChatId| {
                scope.chats.parent_revision(&target.chat_id) == Some(parent_revision)
                    && (!is_resume || !scope.settings.is_archived(&target.chat_id))
                    && scope.chats.get_chat(&target.chat_id).is_some_and(|entry|
                        entry.script_launch == launch &&
                        is_direct_delegated_child(parent, &target.chat_id, entry.parent_chat_id.as_deref()))
                    && capture_target(scope, &target.chat_id).as_ref() == Some(target)
            };
            if !self.scope.is_current(origin) || !target_current(&self.scope, &target, &source.chat_id) {
                return Err(refuse());
            }
            let permit = Rc::new(self.approvals.recheck(permit, &operation).map_err(|error| policy_error(request.index, function, error))?);
            let disclosed: ScriptDisclosureGuard = Rc::new({
                let approvals = self.approvals.clone();
                move || approvals.recheck_disclosure(&permit).is_ok()
            });
            let guard = ScriptControlCheck::new({
                let scope = self.scope.clone();
                let directory = self.directory.clone();
                let origin = origin.clone();
                let disclosed = disclosed.clone();
                let parent = source.chat_id.clone();
                let prior = request.prior_disclosure.clone();
                move || prior() && disclosed() && scope.is_current(&origin) && Instant::now() < deadline
                    && capture_target(&scope, &parent).as_ref() == Some(&source_target)
                    && (!is_resume || supports_conversation(&directory, &target))
                    && target_current(&scope, &target, &parent)
            });
            let unknown = || fail("CHILD_OUTCOME_UNKNOWN", "The delegated child may have been affected.");
            let (answer, effect, after_result) = match control {
                ChildControl::Resume(resume) => {
                    let mut after_result = None;
                    let (answer, status, turn_id) = match self.sessions.submit_script_resume_locked(
                        AgentResumeRequest {
                            source_chat_id: &source.chat_id,
                            source_view_id: &origin.view_id,
                            chat_id: chat,
                            command: &resume.prompt,
                            client_request_id: uuid::Uuid::new_v4().to_string(),
                            client_message_id: uuid::Uuid::new_v4().to_string(),
                        },
                        request.signal,
                        dispatch_deadline_ms(deadline),
                        guard,
                        Box::new(|turn| {
                            if let Some(permit) = notify {
                                after_result = self.children.watch(
                                    request, garcon_contract::script_result::ScriptChildKind::ResumeChat,
                                    chat, turn, resume.reference.clone(), disclosed.clone(), permit,
                                );
                            }
                        }),
                    ).await {
                        Ok(turn) => (Ok(ScriptCallResult::ResumeChat(ScriptChatTurn {
                            delivery: None, chat_id: chat.clone(), turn_id: turn.clone() })), ScriptEffectStatus::Accepted, Some(turn)),
                        Err(error) => {
                            after_result = None;
                            let status = match error.kind {
                                AgentResumeFailureKind::Preamble(_) => ScriptEffectStatus::PreambleRejected,
                                AgentResumeFailureKind::Unknown => ScriptEffectStatus::Unknown,
                                _ => ScriptEffectStatus::Rejected,
                            };
                            (Err(if status == ScriptEffectStatus::Unknown { unknown() } else { refuse() }), status, None)
                        }
                    };
                    (answer, ScriptEffect::ResumeChat {
                        call_index: request.index, status, chat_id: chat.clone(),
                        reference: resume.reference.clone(), turn_id,
                    }, after_result)
                }
                ChildControl::Delete => {
                    if !guard.is_current() || self.coordinator.capture_script_stop_turn(chat) != stop_turn {
                        return Err(refuse());
                    }
                    self.handoffs.cancel_preparation(chat);
                    let deletion = self.sessions.delete_script_child_locked(
                        chat.clone(), &self.scope.ownership, &self.scope.settings, guard,
                    ).await;
                    let (answer, status) = match deletion {
                        Ok(_) => (Ok(ScriptCallResult::DeleteChat(ScriptChatReceipt {
                            chat_id: chat.clone(),
                        })), ScriptEffectStatus::Accepted),
                        Err(error) if stop_turn.is_none() && (
                            error.is::<garcon_base::keyed_lock::LockAborted>()
                            || error.is::<garcon_execution::command_validation_error::CommandValidationError>()
                        ) =>
                            (Err(refuse()), ScriptEffectStatus::Rejected),
                        Err(_) => (Err(unknown()), ScriptEffectStatus::Unknown),
                    };
                    (answer, ScriptEffect::DeleteChat { call_index: request.index, status, chat_id: chat.clone() }, None)
                }
                ChildControl::Stop => {
                    let stopped = self.coordinator.stop_script_child(chat, stop_turn, guard).await;
                    let (answer, status) = match stopped {
                        Ok(ManagedStopOutcome::InterruptRequested | ManagedStopOutcome::AlreadyIdle) => {
                            (Ok(ScriptCallResult::StopChat(ScriptChatReceipt { chat_id: chat.clone() })), ScriptEffectStatus::Accepted)
                        }
                        Ok(ManagedStopOutcome::NotCurrent) => (Err(refuse()), ScriptEffectStatus::Rejected),
                        Err(error) if error.is::<garcon_base::keyed_lock::LockAborted>() =>
                            (Err(refuse()), ScriptEffectStatus::Rejected),
                        _ => (Err(unknown()), ScriptEffectStatus::Unknown),
                    };
                    (answer, ScriptEffect::StopChat { call_index: request.index, status, chat_id: chat.clone() }, None)
                }
            };
            Ok(ScriptHostOutcome { answer, effect: Some(effect), disclosure: Some(disclosed), after_result })
        }).await
    }
}
