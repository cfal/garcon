use garcon_chats::agent_start_controller::{
    AgentStartFailureKind, AgentStartRequest, AgentStartSnapshot,
};
use garcon_chats::{
    agent_delegation::is_direct_delegated_child,
    agent_resume_controller::{AgentResumeFailureKind, AgentResumeRequest},
};
use garcon_contract::{
    chat_stop::is_stop_satisfied,
    script::{
        ScriptAgentTurn, ScriptResumeAgent, ScriptStartAgent, ScriptStopAgent, ScriptStoppedAgent,
    },
    script_permissions::{
        ExecutorScriptLimits, ScriptTurnProfile, is_script_policy_narrower, resolve_script_policy,
    },
};
use garcon_execution::{
    agent_start_selection_service::resolve_script_start_selection,
    control_state::ScriptControlGuard,
};

use super::*;

impl Operations {
    pub(super) async fn start_agent(
        &self,
        request: &ScriptHostRequest<'_>,
        start: &ScriptStartAgent,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let refuse = || {
            delegation_error(
                request.index,
                "START_REFUSED",
                "The delegated launch is not available under the current selection.",
            )
        };
        let notify = if start.notify {
            Some(self.children.reserve().ok_or_else(refuse)?)
        } else {
            None
        };
        let origin = &request.invocation.origin;
        let source = to_policy_origin(origin).map_err(|_| refuse())?;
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
        let instance = self
            .scope
            .executors
            .ready_instance_id(target_executor)
            .map_err(|_| refuse())?;
        let catalog = self
            .selection
            .catalog(target_agent, Some(target_executor))
            .await
            .map_err(|_| refuse())?;
        let defaults = self.scope.settings.snapshot().execution_defaults.clone();
        let approved = resolve_script_start_selection(&catalog, start, &defaults, &parent)
            .map_err(|_| refuse())?;
        let selected = &approved.selection;
        let integration = self
            .directory
            .require(&approved.agent_id, Some(&approved.executor_id))
            .map_err(|_| refuse())?;
        if integration
            .literal_execution
            .as_ref()
            .is_some_and(|literal| literal.runs_commands(&selected.model_selection.model))
        {
            return Err(refuse());
        }
        let workspace = self.scope.policy().ok_or_else(refuse)?;
        let child = start
            .script_permissions
            .clone()
            .unwrap_or_else(|| origin.permissions.clone());
        let effective = |permissions| {
            resolve_script_policy(
                true,
                &workspace.script_defaults,
                permissions,
                ExecutorScriptLimits {
                    allow_workspace_reads: true,
                },
                ScriptTurnProfile::Interactive,
            )
        };
        if !is_script_policy_narrower(&effective(&origin.permissions), &effective(&child)) {
            return Err(delegation_error(
                request.index,
                "PERMISSION_DENIED",
                "A child cannot have broader script permissions than its parent.",
            ));
        }
        let mut keys = vec![ScriptPermissionKey::StartAgent];
        if start.fork {
            keys.push(ScriptPermissionKey::CopyHistory);
        }
        if approved.agent_id != parent.agent_id
            || approved.executor_id != origin.scope.executor_id
            || selected.model_selection.model != parent.model
            || selected.model_selection.api_provider_id != parent.api_provider_id
            || selected.model_selection.model_endpoint_id != parent.model_endpoint_id
            || selected.model_selection.model_protocol != parent.model_protocol
            || selected.permission_mode != parent.permission_mode
            || selected.thinking_mode != parent.thinking_mode
        {
            keys.push(ScriptPermissionKey::ChangeTarget);
        }
        let chat = self
            .ids
            .allocate(|chat| self.scope.chats.has_chat(chat))
            .map_err(|_| refuse())?;
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules: keys,
            exact_digest: digest(&(
                start,
                &approved,
                &child,
                &parent.project_path,
                &instance,
                &chat,
            ))
            .map_err(|_| refuse())?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                summary: "Start a delegated child".into(),
                details: vec![
                    format!("{} on {}", approved.agent_id, approved.executor_id),
                    parent.project_path.clone(),
                    format!(
                        "{} / {}",
                        selected.model_selection.model,
                        selected.permission_mode.as_str()
                    ),
                    if start.fork {
                        format!(
                            "Copy this chat through message {}",
                            request.invocation.ordinal
                        )
                    } else {
                        "Start without history".into()
                    },
                    start.prompt.clone(),
                ],
            },
        };
        let policy = self
            .approvals
            .snapshot(&source)
            .map_err(|error| policy_error(request.index, error))?;
        let approval_started = Instant::now();
        let permit = self
            .approvals
            .authorize(
                &policy,
                operation.clone(),
                request.approval_deadline,
                request.signal,
            )
            .await
            .map_err(|error| policy_error(request.index, error))?;
        let deadline =
            (request.deadline + approval_started.elapsed()).min(request.approval_deadline);
        let source_key = format!("chat:{}", source.chat_id);
        let target_key = format!("chat:{chat}");
        self.chat_lock
            .run_exclusive_many(&[&source_key, &target_key], || async {
                let current = || {
                    self.scope.is_current(origin)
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
                };
                if !current() {
                    return Err(refuse());
                }
                let disclosure = Rc::new(
                    self.approvals
                        .recheck(permit, &operation)
                        .map_err(|error| policy_error(request.index, error))?,
                );
                let disclosed: ScriptDisclosureGuard = Rc::new({
                    let approvals = self.approvals.clone();
                    move || approvals.recheck_disclosure(&disclosure).is_ok()
                });
                let guard = ScriptControlGuard::new({
                    let scope = self.scope.clone();
                    let origin = origin.clone();
                    let parent = parent.clone();
                    let disclosed = disclosed.clone();
                    let target_executor = target_executor.to_owned();
                    move || {
                        disclosed()
                            && scope.is_current(&origin)
                            && Instant::now() < deadline
                            && scope.chats.get_chat(origin.ledger_key.chat_id()).as_ref()
                                == Some(&parent)
                            && scope
                                .executors
                                .ready_instance_id(&target_executor)
                                .as_ref()
                                .ok()
                                == Some(&instance)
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
                            project_path: &parent.project_path,
                            title: start.title.as_deref(),
                            transcript_snapshot: start.fork.then_some(AgentStartSnapshot {
                                source_chat_id: &source.chat_id,
                                view_id: &origin.view_id,
                                ordinal: request.invocation.ordinal,
                            }),
                        },
                        child,
                        guard,
                        request.signal,
                        garcon_js::performance_now_ms()
                            + deadline
                                .saturating_duration_since(Instant::now())
                                .as_secs_f64()
                                * 1000.0,
                    )
                    .await;
                let mut after_result = None;
                let (answer, status, turn_id) = match outcome {
                    Ok(accepted) => {
                        let turn_id = accepted.turn_id;
                        if let Some(permit) = notify {
                            after_result = self.children.watch(
                                request,
                                garcon_contract::script_result::ScriptChildKind::StartAgent,
                                &chat,
                                &turn_id,
                                start.reference.clone(),
                                disclosed.clone(),
                                permit,
                            );
                        }
                        (accepted.start)();
                        (
                            Ok(ScriptCallResult::StartAgent(ScriptAgentTurn {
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
                    effect: Some(ScriptEffect::StartAgent {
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
    ScriptResultError {
        function: Some("start_agent".into()),
        ..error(index, code, message)
    }
}

#[derive(Clone, Copy)]
pub(super) enum ChildControl<'a> {
    Resume(&'a ScriptResumeAgent),
    Stop(&'a ScriptStopAgent),
}

impl Operations {
    pub(super) async fn child_control(
        &self,
        request: &ScriptHostRequest<'_>,
        chat: &ChatId,
        control: ChildControl<'_>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (function, key, summary) = match control {
            ChildControl::Resume(_) => (
                "resume_agent",
                ScriptPermissionKey::ResumeAgent,
                "Resume a delegated child",
            ),
            ChildControl::Stop(_) => (
                "stop_agent",
                ScriptPermissionKey::StopAgent,
                "Stop a delegated child",
            ),
        };
        let fail = |code, message| ScriptResultError {
            function: Some(function.into()),
            ..error(request.index, code, message)
        };
        let refuse = || {
            fail(
                "CHILD_COMMAND_REFUSED",
                "The directly delegated child is unavailable.",
            )
        };
        if matches!(control, ChildControl::Stop(stop) if stop.remove) {
            return Err(fail(
                "PERMISSION_DENIED",
                "Removing a delegated child is not enabled.",
            ));
        }
        let origin = &request.invocation.origin;
        let source = to_policy_origin(origin).map_err(|_| refuse())?;
        let target = capture_target(&self.scope, chat).ok_or_else(refuse)?;
        let parent_of = self
            .scope
            .chats
            .get_chat(chat)
            .and_then(|entry| entry.parent_chat_id);
        if !is_direct_delegated_child(&source.chat_id, chat, parent_of.as_deref()) {
            return Err(refuse());
        }
        let notify = if matches!(control, ChildControl::Resume(resume) if resume.notify) {
            Some(self.children.reserve().ok_or_else(refuse)?)
        } else {
            None
        };
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules: vec![key],
            exact_digest: digest(&(&request.call, &target)).map_err(|_| refuse())?,
            session_scope_digest: None,
            presentation: ScriptApprovalPresentation {
                summary: summary.into(),
                details: std::iter::once(format!("{} on {}", target.chat_id, target.executor_id))
                    .chain(match control {
                        ChildControl::Resume(resume) => Some(resume.prompt.clone()),
                        ChildControl::Stop(_) => None,
                    })
                    .collect(),
            },
        };
        let policy = self
            .approvals
            .snapshot(&source)
            .map_err(|error| policy_error(request.index, error))?;
        let approval_started = Instant::now();
        let permit = self
            .approvals
            .authorize(
                &policy,
                operation.clone(),
                request.approval_deadline,
                request.signal,
            )
            .await
            .map_err(|error| policy_error(request.index, error))?;
        let deadline =
            (request.deadline + approval_started.elapsed()).min(request.approval_deadline);
        let (source_key, target_key) = (format!("chat:{}", source.chat_id), format!("chat:{chat}"));
        self.chat_lock.run_exclusive_many(&[&source_key, &target_key], || async {
            let target_current = |scope: &Scope, target: &MessageTarget, parent: &ChatId| {
                let parent_of = scope.chats.get_chat(&target.chat_id).and_then(|entry| entry.parent_chat_id);
                is_direct_delegated_child(parent, &target.chat_id, parent_of.as_deref())
                    && capture_target(scope, &target.chat_id).as_ref() == Some(target)
            };
            if !self.scope.is_current(origin) || !target_current(&self.scope, &target, &source.chat_id) {
                return Err(refuse());
            }
            let permit = Rc::new(self.approvals.recheck(permit, &operation).map_err(|error| policy_error(request.index, error))?);
            let disclosed: ScriptDisclosureGuard = Rc::new({
                let approvals = self.approvals.clone();
                move || approvals.recheck_disclosure(&permit).is_ok()
            });
            let guard = ScriptControlGuard::new({
                let scope = self.scope.clone();
                let origin = origin.clone();
                let disclosed = disclosed.clone();
                let parent = source.chat_id.clone();
                move || disclosed() && scope.is_current(&origin) && Instant::now() < deadline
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
                        garcon_js::performance_now_ms() + deadline.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0,
                        guard,
                        Box::new(|turn| {
                            if let Some(permit) = notify {
                                after_result = self.children.watch(
                                    request, garcon_contract::script_result::ScriptChildKind::ResumeAgent,
                                    chat, turn, resume.reference.clone(), disclosed.clone(), permit,
                                );
                            }
                        }),
                    ).await {
                        Ok(turn) => (Ok(ScriptCallResult::ResumeAgent(ScriptAgentTurn { chat_id: chat.clone(), turn_id: turn.clone() })), ScriptEffectStatus::Accepted, Some(turn)),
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
                    (answer, ScriptEffect::ResumeAgent {
                        call_index: request.index, status, chat_id: chat.clone(),
                        reference: resume.reference.clone(), turn_id,
                    }, after_result)
                }
                ChildControl::Stop(_) => {
                    let stopped = self.coordinator.stop_script_child(chat, guard).await;
                    let accepted = stopped.is_ok_and(|result| is_stop_satisfied(result.outcome));
                    let (answer, status, removed) = if accepted {
                        (Ok(ScriptCallResult::StopAgent(ScriptStoppedAgent { chat_id: chat.clone(), removed: false })), ScriptEffectStatus::Accepted, Some(false))
                    } else {
                        (Err(unknown()), ScriptEffectStatus::Unknown, None)
                    };
                    (answer, ScriptEffect::StopAgent { call_index: request.index, status, chat_id: chat.clone(), removed }, None)
                }
            };
            Ok(ScriptHostOutcome { answer, effect: Some(effect), disclosure: Some(disclosed), after_result })
        }).await
    }
}
