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
        delegation_source, exact_target_approval, resolve_script_start_selection,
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

    pub(super) fn permits(&self, parent: &ScriptPermissions) -> bool {
        self.source
            .permits_child(&self.destination, parent, &self.child)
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
        self.matches_live(live, &origin.permissions)
    }

    fn matches_live(&self, live: Option<Self>, parent: &ScriptPermissions) -> bool {
        live.is_some_and(|policy| policy == *self && policy.permits(parent))
    }
}

pub(super) use garcon_execution::agent_start_selection_service::outside_project;

impl Operations {
    pub(super) async fn start_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        start: &ScriptStartChat,
        admission: &mut Option<AgentChildAdmissionOutcome>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let refuse = || {
            error(
                request.index,
                function,
                "START_REFUSED",
                "The delegated launch is not available under the current selection.",
            )
        };
        let origin = &request.invocation.origin;
        let mut keys = request
            .call
            .function()
            .permission()
            .into_iter()
            .collect::<Vec<_>>();
        if start.copy_history {
            keys.push(ScriptPermissionKey::ForkChat);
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
        let notify = if request
            .legacy_child
            .is_some_and(|legacy| !legacy.asynchronous)
        {
            Some(self.children.reserve().ok_or_else(refuse)?)
        } else {
            None
        };
        let instance = self
            .scope
            .executors
            .ready_instance_id(target_executor)
            .map_err(|_| {
                error(
                    request.index,
                    function,
                    "START_REFUSED",
                    "The selected executor is unavailable.",
                )
            })?;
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
                selection_error(
                    request.index,
                    function,
                    "START_REFUSED",
                    failure.code,
                    "The delegated launch is not available under the current selection.",
                )
            })?;
        let selected = &approved.selection;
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
        let authority = if permits(DelegatedAuthority::Policy) {
            DelegatedAuthority::Policy
        } else if origin.legacy
            && (origin.profile == ScriptTurnProfile::Interactive
                || parent.permission_mode
                    == garcon_contract::chat_modes::PermissionMode::BypassPermissions)
            && !start.copy_history
            && start.agent_id.as_ref() == Some(&approved.agent_id)
            && start.model.as_ref() == Some(&selected.model_selection.model)
            && permits(DelegatedAuthority::LegacyCommand)
        {
            DelegatedAuthority::LegacyCommand
        } else if !origin.legacy && permits(DelegatedAuthority::UnrestrictedParent) {
            DelegatedAuthority::UnrestrictedParent
        } else if !origin.legacy && permits(DelegatedAuthority::ExactTarget) {
            DelegatedAuthority::ExactTarget
        } else {
            return Err(error(
                request.index,
                function,
                "PERMISSION_DENIED",
                "The delegated provider permission mode is broader than the parent's or cannot be compared.",
            ));
        };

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
        let resolve_project = || {
            tokio::time::timeout_at(
                request.budget.deadline(),
                garcon_execution::command_project_path::resolve_start_project_path(
                    start
                        .project_path
                        .as_deref()
                        .unwrap_or(&parent.project_path),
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
        };
        let project = resolve_project().await;
        self.check_request(request)?;
        let project = project.map_err(|_| refuse())?.map_err(|_| {
            *admission = Some(AgentChildAdmissionOutcome::Rejected {
                reason: AgentChildRejectionReason::ProjectUnavailable,
                chat_id: None,
            });
            error(
                request.index,
                function,
                "START_REFUSED",
                "The project folder is unavailable on the target executor.",
            )
        })?;
        let outside = outside_project(
            &origin.scope.executor_id,
            &parent.project_path,
            target_executor,
            &project,
        );
        let different_target = outside || authority != DelegatedAuthority::Policy;
        let exact_target_approval = !origin.legacy
            && exact_target_approval(
                &delegation_source(&parent),
                target_executor,
                outside,
                authority,
            );
        let tags =
            garcon_contract::tags::normalize_tag_strings(start.tags.iter().map(String::as_str));
        let independent = matches!(request.call, ScriptCall::StartChat(_));
        let defaults = independent && start.preambles.is_none();
        let catalog = self.scope.preambles.snapshot();
        let preambles = if defaults {
            garcon_stores::preambles::selection::default_ordered_preamble_ids(
                &catalog,
                &garcon_stores::preambles::matching::NewChatPreambleContext {
                    executor_id: Some(target_executor),
                    canonical_project_path: &project,
                    agent_id: target_agent,
                    tags: &tags,
                },
            )
        } else {
            start
                .preambles
                .iter()
                .flatten()
                .map(|reference| {
                    garcon_stores::preambles::store::resolve_selection_in(
                        &catalog.preambles,
                        reference,
                    )
                })
                .collect::<Result<_, _>>()
                .map_err(|missing| {
                    error(
                        request.index,
                        function,
                        "PREAMBLE_NOT_FOUND",
                        &missing.message,
                    )
                })?
        };
        let (preamble_revision, requirements) = if !defaults && preambles.is_empty() {
            (None, None)
        } else {
            let selection = garcon_contract::preambles::ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: preambles.clone(),
            };
            let requirements =
                garcon_stores::preambles::selection::script_requirements(&selection, &catalog)
                    .map_err(|_| refuse())?;
            (Some(catalog.revision), requirements)
        };
        let workspace = self.scope.policy().ok_or_else(refuse)?;
        let (caller, _) = crate::script_permissions::executor_policy(
            &self.scope.executors,
            &workspace,
            &source.executor_id,
        )
        .ok_or_else(refuse)?;
        let ceiling = caller.chat_limits(&origin.permissions);
        let child = match &start.script_permissions {
            Some(request) => ceiling.intersect(&request.0.clone().into()),
            None => ceiling,
        };
        let requires_scripts = requirements.is_some();
        if requires_scripts {
            let (limits, _) = crate::script_permissions::executor_policy(
                &self.scope.executors,
                &workspace,
                target_executor,
            )
            .ok_or_else(refuse)?;
            if child.is_off()
                || limits.limit.is_off()
                || !self.scope.executors.is_script_ready(target_executor)
            {
                return Err(refuse());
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
        if !policy.permits(&origin.permissions) {
            return Err(error(
                request.index,
                function,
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
        if let Some((provider, endpoint, _)) = &provider_route {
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
        if !preambles.is_empty() {
            let mut titles = Vec::new();
            for reference in &preambles {
                let (id, group) = garcon_contract::preambles::split_preamble_selection(reference)
                    .ok_or_else(refuse)?;
                let entry = catalog
                    .preambles
                    .iter()
                    .find(|p| p.id == id)
                    .ok_or_else(refuse)?;
                let title = &entry.definition.title;
                let name = entry.definition.snippet_short_name.as_deref().unwrap_or(id);
                titles.push(if group == "default" {
                    format!("{title} ({name})")
                } else {
                    format!("{title} ({name}:{group})")
                });
            }
            details.push(workspace::approval_preview(format!(
                "Snippets: {}",
                titles.join(", ")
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
            session_scope_digest: if different_target {
                None
            } else {
                Some(
                    digest(&(
                        function,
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
                snippet: None,
                workflow: None,
                summary: if independent {
                    "Start an independent chat"
                } else {
                    "Start a delegated child"
                }
                .into(),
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
            return Err(error(
                request.index,
                function,
                "START_REFUSED",
                "The caller or target changed before approval.",
            ));
        }
        let approval_mode = if exact_target_approval {
            ScriptApprovalMode::ExactTarget
        } else {
            ScriptApprovalMode::Policy
        };
        let permit = self
            .authorize_and_save_chat_data(request, &source, &operation, approval_mode)
            .await?;
        if start.project_path.is_some()
            && resolve_project()
                .await
                .map_err(|_| refuse())?
                .map_err(|_| refuse())?
                != project
        {
            return Err(refuse());
        }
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
                    let preambles = preambles.clone();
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
                                entry.parent_chat_id.as_deref()
                                    == (!independent).then_some(origin.ledger_key.chat_id())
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
                            presentation: start.style.presentation(),
                            independent,
                            tags,
                            scripted: !origin.legacy && !independent,
                            permissions: child,
                            guard,
                            preambles: preambles.clone(),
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
                                super::super::legacy::LegacyChild::Start,
                                &chat,
                                &turn_id,
                                disclosed.clone(),
                                permit,
                            );
                        }
                        (accepted.start)();
                        (
                            Ok((if independent {
                                ScriptCallResult::StartChat
                            } else {
                                ScriptCallResult::StartChildChat
                            })(ScriptChatTurn {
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
                            super::error(
                                request.index,
                                function,
                                "START_UNKNOWN",
                                if independent {
                                    "The chat may have been created."
                                } else {
                                    "The delegated child may have been created."
                                },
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
                    effect: Some(if independent {
                        ScriptEffect::StartChat {
                            call_index: request.index,
                            status,
                            chat_id,
                            turn_id,
                        }
                    } else {
                        ScriptEffect::StartChildChat {
                            call_index: request.index,
                            status,
                            reference: start.reference.clone(),
                            chat_id,
                            turn_id,
                        }
                    }),
                    disclosure: Some(disclosed),
                    after_result,
                })
            })
            .await
    }
}

#[derive(Clone, Copy)]
pub(super) enum ChildControl {
    Stop,
    Delete,
}

fn can_stop_chat(
    caller: &ChatId,
    target: &ChatId,
    parent: impl Fn(&ChatId) -> Option<ChatId>,
) -> bool {
    let mut current = Some(caller.clone());
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = current {
        if &id == target || !seen.insert(id.clone()) {
            return false;
        }
        current = parent(&id);
    }
    true
}

impl Operations {
    pub(super) async fn child_control(
        &self,
        request: &ScriptHostRequest<'_>,
        chat: &ChatId,
        control: ChildControl,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let function = function_name(&request.call);
        let any_chat = matches!(&request.call, ScriptCall::StopChat(_));
        let summary = match control {
            ChildControl::Stop if any_chat => "Stop a chat",
            ChildControl::Stop => "Stop a delegated child",
            ChildControl::Delete => "Delete a delegated child",
        };
        let fail = |code, message| error(request.index, function, code, message);
        let refuse = || {
            fail(
                "CHILD_COMMAND_REFUSED",
                if any_chat {
                    "The target is unavailable or is the calling chat or one of its ancestors."
                } else {
                    "The directly delegated child is unavailable."
                },
            )
        };
        let busy = || {
            fail(
                "CHILD_COMMAND_REFUSED",
                "The child is still working. Stop it first.",
            )
        };
        let origin = &request.invocation.origin;
        let rules = request
            .call
            .function()
            .permission()
            .into_iter()
            .collect::<Vec<_>>();
        let source = self.preflight(request, &rules)?;
        let entry = self.scope.chats.get_chat(chat).ok_or_else(refuse)?;
        if any_chat {
            if !can_stop_chat(&source.chat_id, chat, |id| {
                self.scope.chats.get_chat(id)?.parent_chat_id
            }) {
                return Err(refuse());
            }
        } else if !is_direct_delegated_child(&source.chat_id, chat, entry.parent_chat_id.as_deref())
        {
            return Err(refuse());
        }
        let parent_revision = self.scope.chats.parent_revision(chat).ok_or_else(refuse)?;
        let launch = entry.script_launch.clone();
        let source_target = capture_target(&self.scope, &source.chat_id).ok_or_else(refuse)?;
        let target = capture_target(&self.scope, chat).ok_or_else(refuse)?;
        let target_epoch = target.ownership_epoch.clone();
        let stop_turn = self.coordinator.capture_script_stop_turn(chat);
        let working = || {
            matches!(control, ChildControl::Delete)
                && !origin.legacy
                && self.coordinator.owns_execution(chat)
        };
        if working() {
            return Err(busy());
        }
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
                snippet: None,
                workflow: None,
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
                        if any_chat {
                            can_stop_chat(parent, &target.chat_id, |id|scope.chats.get_chat(id)?.parent_chat_id)
                        } else {
                            is_direct_delegated_child(parent, &target.chat_id, entry.parent_chat_id.as_deref())
                        })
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
            let unknown = || fail("CHILD_OUTCOME_UNKNOWN", if any_chat { "The chat may have been affected." } else { "The delegated child may have been affected." });
            let (answer, effect) = match control {
                ChildControl::Delete => {
                    if !guard.is_current() {
                        return Err(refuse());
                    }
                    if working() {
                        return Err(busy());
                    }
                    if self.coordinator.capture_script_stop_turn(chat) != stop_turn {
                        return Err(refuse());
                    }
                    self.handoffs.cancel_preparation(chat);
                    let deletion = self.sessions.delete_script_child_locked(
                        chat.clone(), &self.scope.ownership, &self.scope.settings, guard,
                    ).await;
                    let (answer, status) = match deletion {
                        Ok(_) => (Ok(ScriptCallResult::DeleteChildChat(ScriptChatReceipt {
                            chat_id: chat.clone(),
                        })), ScriptEffectStatus::Accepted),
                        Err(error) if stop_turn.is_none() && (
                            error.is::<garcon_base::keyed_lock::LockAborted>()
                            || error.is::<garcon_execution::command_validation_error::CommandValidationError>()
                        ) =>
                            (Err(refuse()), ScriptEffectStatus::Rejected),
                        Err(_) => (Err(unknown()), ScriptEffectStatus::Unknown),
                    };
                    if status != ScriptEffectStatus::Rejected && !self.scope.chats.has_chat(chat) {
                        request.replaced.deleted(chat, &target_epoch);
                    }
                    (answer, ScriptEffect::DeleteChildChat { call_index: request.index, status, chat_id: chat.clone() })
                }
                ChildControl::Stop => {
                    let stopped = self.coordinator.stop_script_child(chat, stop_turn, guard).await;
                    let (answer, status) = match stopped {
                        Ok(ManagedStopOutcome::InterruptRequested | ManagedStopOutcome::AlreadyIdle) => {
                            let receipt = ScriptChatReceipt { chat_id: chat.clone() };
                            let result = if any_chat { ScriptCallResult::StopChat(receipt) } else { ScriptCallResult::StopChildChat(receipt) };
                            (Ok(result), ScriptEffectStatus::Accepted)
                        }
                        Ok(ManagedStopOutcome::NotCurrent) => (Err(refuse()), ScriptEffectStatus::Rejected),
                        Err(error) if error.is::<garcon_base::keyed_lock::LockAborted>() =>
                            (Err(refuse()), ScriptEffectStatus::Rejected),
                        _ => (Err(unknown()), ScriptEffectStatus::Unknown),
                    };
                    let effect = if any_chat {
                        ScriptEffect::StopChat { call_index: request.index, status, chat_id: chat.clone() }
                    } else {
                        ScriptEffect::StopChildChat { call_index: request.index, status, chat_id: chat.clone() }
                    };
                    (answer, effect)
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

    #[test]
    fn identical_paths_on_different_executors_are_outside_the_project() {
        assert!(outside_project("local", "/work", "remote", "/work"));
        assert!(!outside_project("local", "/work", "local", "/work/subdir"));
    }

    #[test]
    fn stop_refuses_the_caller_and_every_ancestor() {
        let [caller, parent, root, other] = [
            "1796000000000001",
            "1796000000000002",
            "1796000000000003",
            "1796000000000004",
        ]
        .map(|id| ChatId::parse_str(id).unwrap());
        let lookup = |id: &ChatId| {
            if id == &caller {
                Some(parent.clone())
            } else if id == &parent {
                Some(root.clone())
            } else {
                None
            }
        };
        for target in [&caller, &parent, &root] {
            assert!(!can_stop_chat(&caller, target, lookup));
        }
        assert!(can_stop_chat(&caller, &other, lookup));
        assert!(!can_stop_chat(&caller, &other, |_| Some(caller.clone())));
    }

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
        use garcon_contract::script_permissions::{ScriptLimit, ScriptPreset};

        tokio::task::LocalSet::new()
            .run_until(async {
                let (_root, executors, _runtime) = fixture().await;
                let mut rules = ExecutorScriptRules {
                    scope: ExecutorScope::Direct,
                    ..Default::default()
                };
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
                        pending.matches_live(Some(capture(workspace, &inherited)), &inherited)
                    };
                let pending = capture(&workspace, &inherited);
                assert!(current(&pending, &workspace));
                assert!(!pending.matches_live(None, &inherited));

                workspace.local_script.limit = ScriptLimit::Preset(ScriptPreset::ReadOnly);
                workspace.policy_revision = "narrower".into();
                assert!(!current(&pending, &workspace));
                assert!(!capture(&workspace, &inherited).permits(&inherited));
                let restricted = ScriptPermissions::from(ScriptPreset::ReadOnly);
                assert!(capture(&workspace, &restricted).permits(&inherited));

                workspace.local_script.limit = ScriptLimit::Preset(ScriptPreset::Privileged);
                workspace.policy_revision = "restored".into();
                assert!(!current(&pending, &workspace));
                let restored = capture(&workspace, &inherited);
                assert!(restored.permits(&inherited));
                assert!(!restored.permits(&restricted));

                rules.limit = ScriptLimit::Preset(ScriptPreset::ReadOnly);
                set_remote(&executors, rules).await;
                assert!(!current(&restored, &workspace));
                assert!(capture(&workspace, &inherited).permits(&restricted));
                executors.dispose().await.unwrap();
            })
            .await;
    }
}
