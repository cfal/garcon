use garcon_chats::agent_delegation::is_direct_delegated_child;
use garcon_chats::agent_start_controller::{
    AgentStartFailureKind, AgentStartRequest, AgentStartSnapshot,
};
use garcon_contract::{
    script::{ScriptChatReceipt, ScriptChatTurn, ScriptStartChat},
    script_permissions::{ScriptPermissions, WorkspaceScriptPolicySnapshot},
};
use garcon_execution::{
    agent_start_selection_service::{
        DelegatedAuthority, DelegatedScriptCeiling, delegated_script_provider_mode_allowed,
        delegated_start_requires_change_target, resolve_script_start_selection,
    },
    control_state::ScriptControlCheck,
    interactive_read::read_before,
    managed_operation::ManagedStopOutcome,
};
use garcon_remote_client::executor_manager::ExecutorManager;

use super::*;

#[derive(PartialEq, Eq, serde::Serialize)]
pub(super) struct DelegationPolicy {
    source: DelegatedScriptCeiling,
    destination: DelegatedScriptCeiling,
    child: ScriptPermissions,
}

impl DelegationPolicy {
    pub(super) fn capture(
        executors: &ExecutorManager,
        workspace: &WorkspaceScriptPolicySnapshot,
        source: &str,
        destination: &str,
        child: &ScriptPermissions,
    ) -> Option<Self> {
        Some(Self {
            source: DelegatedScriptCeiling::capture(executors, workspace, source)?,
            destination: DelegatedScriptCeiling::capture(executors, workspace, destination)?,
            child: child.clone(),
        })
    }

    pub(super) fn permits(&self, parent: &ScriptPermissions, profile: ScriptTurnProfile) -> bool {
        self.source
            .permits_child(&self.destination, parent, profile, &self.child)
    }

    pub(super) fn is_current(
        &self,
        scope: &Scope,
        origin: &ScriptInvocationOrigin,
        destination: &str,
    ) -> bool {
        let live = scope.policy().and_then(|workspace| {
            Self::capture(
                &scope.executors,
                &workspace,
                &origin.scope.executor_id,
                destination,
                &self.child,
            )
        });
        self.matches_live(live, &origin.permissions, origin.profile)
    }

    fn matches_live(
        &self,
        live: Option<Self>,
        parent: &ScriptPermissions,
        profile: ScriptTurnProfile,
    ) -> bool {
        live.is_some_and(|policy| policy == *self && policy.permits(parent, profile))
    }
}

impl Operations {
    pub(super) async fn start_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        start: &ScriptStartChat,
        admission: &mut Option<AgentChildAdmissionOutcome>,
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
            .map_err(|failure| {
                *admission = Some(AgentChildAdmissionOutcome::Rejected {
                    reason: garcon_chats::agent_start_controller::selection_failure_reason(
                        failure.code,
                    ),
                    chat_id: None,
                });
                refuse()
            })?;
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
        let permits = |authority| {
            delegated_script_provider_mode_allowed(
                &self.directory,
                &parent,
                &approved.agent_id,
                &approved.executor_id,
                selected,
                authority,
            )
        };
        let interactive_change = origin.profile == ScriptTurnProfile::Interactive && change_target;
        let authority = if permits(DelegatedAuthority::Policy) {
            DelegatedAuthority::Policy
        } else if interactive_change
            && origin.legacy
            && !start.copy_history
            && start.agent_id.as_ref() == Some(&approved.agent_id)
            && start.model.as_ref() == Some(&selected.model_selection.model)
            && permits(DelegatedAuthority::LegacyCommand)
        {
            DelegatedAuthority::LegacyCommand
        } else if change_target && !origin.legacy && permits(DelegatedAuthority::UnrestrictedParent)
        {
            DelegatedAuthority::UnrestrictedParent
        } else if interactive_change && !origin.legacy && permits(DelegatedAuthority::ExactTarget) {
            DelegatedAuthority::ExactTarget
        } else {
            return Err(delegation_error(
                request.index,
                "PERMISSION_DENIED",
                "The delegated provider permission mode is broader than the parent's or cannot be compared.",
            ));
        };
        let exact_target_approval = authority == DelegatedAuthority::ExactTarget;
        let model = &selected.model_selection;
        let binding = messaging::ProviderBinding::from_catalog(
            &catalog.catalog.api_providers,
            &approved.executor_id,
            model,
        )
        .ok_or_else(refuse)?;
        let provider_route = binding.route();
        let route_current = {
            let providers = self.selection.api_providers.clone();
            Rc::new(move || binding.is_current(&providers))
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
        let project = project.map_err(|_| refuse())?.map_err(|_| {
            *admission = Some(AgentChildAdmissionOutcome::Rejected {
                reason: AgentChildRejectionReason::ProjectUnavailable,
                chat_id: None,
            });
            refuse()
        })?;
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
        let workspace = self.scope.policy().ok_or_else(refuse)?;
        let child = start.script_permissions.clone().map_or_else(
            || origin.permissions.clone(),
            |child| origin.permissions.intersect(&child),
        );
        let requires_scripts = requirements.is_some();
        if let Some(requirements) = requirements {
            use garcon_contract::script_permissions::{
                ScriptPermissionMode, resolve_script_policy,
            };
            if child.mode() == ScriptPermissionMode::Off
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
                let effective =
                    resolve_script_policy(&limits, &child, ScriptTurnProfile::Unattended);
                if required_script_permission(&effective, &[ScriptPermissionKey::Persist])
                    != ScriptPermissionValue::Allow
                {
                    return Err(refuse());
                }
            }
        }
        let policy = DelegationPolicy::capture(
            &self.scope.executors,
            &workspace,
            &source.executor_id,
            target_executor,
            &child,
        )
        .ok_or_else(refuse)?;
        if !policy.permits(&origin.permissions, origin.profile) {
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
                &project,
                &instance,
                &chat,
                &policy,
                &provider_route,
                preamble_revision,
            ))
            .map_err(|_| refuse())?,
            session_scope_digest: if exact_target_approval
                || authority == DelegatedAuthority::UnrestrictedParent
            {
                None
            } else {
                Some(
                    digest(&(
                        "start_chat",
                        start,
                        &approved,
                        &project,
                        &instance,
                        start.copy_history.then_some(request.invocation.ordinal),
                        &policy,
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
                        && policy.is_current(&self.scope, origin, target_executor)
                };
                if !current() {
                    return Err(refuse());
                }
                let disclosed = self.recheck_approval(request, permit, &operation)?;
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
                                authority,
                            )
                            && scope
                                .executors
                                .ready_instance_id(&target_executor)
                                .as_ref()
                                .ok()
                                == Some(&instance)
                            && policy.is_current(&scope, &origin, &target_executor)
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
                            authority,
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
                        *admission = Some(
                            garcon_chats::agent_start_controller::admission_failure_outcome(
                                &error.kind,
                                &chat,
                                self.scope.chats.has_chat(&chat),
                            ),
                        );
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

#[derive(Clone, Copy)]
pub(super) enum ChildControl {
    Stop,
    Delete,
}

impl Operations {
    pub(super) async fn child_control(
        &self,
        request: &ScriptHostRequest<'_>,
        chat: &ChatId,
        control: ChildControl,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let summary = match control {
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
        let rules = vec![request.call.function().permission()];
        let source = self.preflight(request, &rules)?;
        let entry = self.scope.chats.get_chat(chat).ok_or_else(refuse)?;
        if !is_direct_delegated_child(&source.chat_id, chat, entry.parent_chat_id.as_deref()) {
            return Err(refuse());
        }
        let parent_revision = self.scope.chats.parent_revision(chat).ok_or_else(refuse)?;
        let launch = entry.script_launch.clone();
        let source_target = capture_target(&self.scope, &source.chat_id).ok_or_else(refuse)?;
        let target = capture_target(&self.scope, chat).ok_or_else(refuse)?;
        let stop_turn = self.coordinator.capture_script_stop_turn(chat);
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
                details: vec![target.summary()],
            },
        };
        let permit = self.ask(request, &source, &operation).await?;
        let deadline = request.budget.deadline();
        let (source_key, target_key) = (format!("chat:{}", source.chat_id), format!("chat:{chat}"));
        self.chat_lock.run_exclusive_many(&[&source_key, &target_key], || async {
            self.check_request(request)?;
            let target_current = move |scope: &Scope, target: &MessageTarget, parent: &ChatId| {
                scope.chats.parent_revision(&target.chat_id) == Some(parent_revision)
                    && scope.chats.get_chat(&target.chat_id).is_some_and(|entry|
                        entry.script_launch == launch &&
                        is_direct_delegated_child(parent, &target.chat_id, entry.parent_chat_id.as_deref()))
                    && capture_target(scope, &target.chat_id).as_ref() == Some(target)
            };
            if !self.scope.is_current(origin) || !target_current(&self.scope, &target, &source.chat_id) {
                return Err(refuse());
            }
            let disclosed = self.recheck_approval(request, permit, &operation)?;
            let guard = ScriptControlCheck::new({
                let scope = self.scope.clone();
                let origin = origin.clone();
                let disclosed = disclosed.clone();
                let parent = source.chat_id.clone();
                let prior = request.prior_disclosure.clone();
                move || prior() && disclosed() && scope.is_current(&origin) && Instant::now() < deadline
                    && capture_target(&scope, &parent).as_ref() == Some(&source_target)
                    && target_current(&scope, &target, &parent)
            });
            let unknown = || fail("CHILD_OUTCOME_UNKNOWN", "The delegated child may have been affected.");
            let (answer, effect) = match control {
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
                    (answer, ScriptEffect::DeleteChat { call_index: request.index, status, chat_id: chat.clone() })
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
                    (answer, ScriptEffect::StopChat { call_index: request.index, status, chat_id: chat.clone() })
                }
            };
            Ok(ScriptHostOutcome { answer, effect: Some(effect), disclosure: Some(disclosed), after_result: None })
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{
        executors::LOCAL_EXECUTOR_ID,
        script_permissions::{ExecutorScriptRules, SetExecutorScriptPermissionsRequest},
    };
    use garcon_remote_client::executor_manager_fixture::{ID, fixture};

    async fn set_remote(executors: &ExecutorManager, script: ExecutorScriptRules) {
        let config = executors.config.require(ID).unwrap().into_script_policy();
        let request = SetExecutorScriptPermissionsRequest {
            policy_revision: config.policy_revision,
            script,
            cli_permissions: config.cli_permissions,
            allow_executor_management: config.allow_executor_management,
        };
        executors
            .config
            .set_script_policy(ID.into(), request)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn cross_executor_delegation_rechecks_both_policies_before_dispatch() {
        use ScriptPermissionKey::{ChangeTarget, ReadChat, ResumeChat, StartChat};
        use ScriptPermissionValue::{Allow, Deny};
        use ScriptTurnProfile::Interactive;

        tokio::task::LocalSet::new()
            .run_until(async {
                let (_root, executors, _runtime) = fixture().await;
                let mut rules = ExecutorScriptRules::preset(|_| Allow);
                rules.scope = ExecutorScope::Direct;
                set_remote(&executors, rules.clone()).await;
                let mut workspace = WorkspaceScriptPolicySnapshot {
                    policy_revision: "initial".into(),
                    local_script: rules.clone(),
                    initial_script: Default::default(),
                    initial_cli: Default::default(),
                };
                let inherited = ScriptPermissions::default();
                let capture = |workspace: &WorkspaceScriptPolicySnapshot,
                               child: &ScriptPermissions| {
                    DelegationPolicy::capture(&executors, workspace, LOCAL_EXECUTOR_ID, ID, child)
                        .unwrap()
                };
                let current =
                    |pending: &DelegationPolicy, workspace: &WorkspaceScriptPolicySnapshot| {
                        pending.matches_live(
                            Some(capture(workspace, &inherited)),
                            &inherited,
                            Interactive,
                        )
                    };
                let pending = capture(&workspace, &inherited);
                assert!(current(&pending, &workspace));
                assert!(!pending.matches_live(None, &inherited, Interactive));

                workspace.local_script.rules.insert(ReadChat, Deny);
                workspace.policy_revision = "narrower".into();
                for key in [StartChat, ResumeChat, ChangeTarget] {
                    assert_eq!(workspace.local_script.rules[&key], Allow);
                }
                assert!(!current(&pending, &workspace));
                assert!(!capture(&workspace, &inherited).permits(&inherited, Interactive));
                let restricted: ScriptPermissions = serde_json::from_value(serde_json::json!({
                    "mode": "custom", "rules": {"read_chat": "deny"}
                }))
                .unwrap();
                assert!(capture(&workspace, &restricted).permits(&inherited, Interactive));

                workspace.local_script.rules.insert(ReadChat, Allow);
                workspace.policy_revision = "restored".into();
                assert!(!current(&pending, &workspace));
                let restored = capture(&workspace, &inherited);
                assert!(restored.permits(&inherited, Interactive));
                assert!(!restored.permits(&restricted, Interactive));

                rules.rules.insert(ReadChat, Deny);
                set_remote(&executors, rules).await;
                assert!(!current(&restored, &workspace));
                assert!(capture(&workspace, &inherited).permits(&restricted, Interactive));
                executors.dispose().await.unwrap();
            })
            .await;
    }
}
