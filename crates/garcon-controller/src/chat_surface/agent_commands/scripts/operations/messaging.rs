use super::super::legacy::LegacyChild;
use super::{delegation::DelegationPolicy, *};
use garcon_chats::{
    agent_delegation::is_direct_delegated_child,
    agent_resume_controller::{AgentResumeFailureKind, AgentResumeRequest},
    inter_agent_message_controller::{CheckedMessage, CheckedMessageOrigin},
    registry_contracts::ScriptLaunch,
};
use garcon_contract::{
    agents::direct_api_agent_protocol,
    chat_command_contracts::{
        AgentHandoffRequest, AgentHandoffTarget, AgentRunCommandRequest, CommandRoutingOverrides,
    },
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
    run_or_steer::RunOrSteerRoute,
    script::{
        ScriptChatTurn, ScriptFunction, ScriptReplyParent, ScriptReplyParentResult,
        ScriptResumeChat,
    },
    start_selection::{
        RequestedModelSelection, ResolvedModelSelection, StartSelectionError,
        StartSelectionErrorCode, resolve_model_selection,
    },
    transcript_notice_details::{InterAgentMessageFailureReason, InterAgentMessageResult},
    user_message_presentation::UserMessagePresentation,
};
use garcon_execution::{
    agent_start_selection_service::{provider_mode_is_narrower, unrestricted_script_parent},
    chat_execution_coordinator::ScriptSteerFailure,
    control_state::{ScriptControlCheck, StoredChatExecutionControlState, has_pending_turn_input},
};
use garcon_stores::api_providers::service::ApiProviderService;

#[derive(serde::Serialize)]
pub(super) enum ProviderBinding {
    Native,
    Assigned {
        executor: String,
        provider: String,
        endpoint: String,
        revision: i64,
    },
}

impl ProviderBinding {
    fn capture(
        providers: &ApiProviderService,
        executor: &str,
        route: &ResolvedModelSelection,
    ) -> Option<Self> {
        if route.api_provider_id.is_none() {
            return Some(Self::Native);
        }
        Self::from_catalog(&providers.get_catalog(executor).ok()?, executor, route)
    }

    pub(super) fn route(&self) -> Option<(String, String, i64)> {
        match self {
            Self::Native => None,
            Self::Assigned {
                provider,
                endpoint,
                revision,
                ..
            } => Some((provider.clone(), endpoint.clone(), *revision)),
        }
    }

    pub(super) fn from_catalog(
        catalog: &[garcon_contract::api_providers::ApiProviderCatalogEntry],
        executor: &str,
        route: &ResolvedModelSelection,
    ) -> Option<Self> {
        let Some(id) = &route.api_provider_id else {
            return Some(Self::Native);
        };
        let profile = catalog.iter().find(|profile| &profile.id == id)?;
        let endpoint = profile.endpoints.iter().find(|entry| {
            Some(&entry.id) == route.model_endpoint_id.as_ref()
                && Some(entry.protocol) == route.model_protocol
        })?;
        Some(Self::Assigned {
            executor: executor.into(),
            provider: profile.id.clone(),
            endpoint: endpoint.id.clone(),
            revision: profile.revision,
        })
    }

    pub(super) fn is_current(&self, providers: &ApiProviderService) -> bool {
        match self {
            Self::Native => true,
            Self::Assigned {
                executor,
                provider,
                endpoint,
                revision,
            } => providers.endpoint_revision_is_current(executor, provider, endpoint, *revision),
        }
    }

    fn describe(&self, presentation: &mut ScriptApprovalPresentation) {
        if let Self::Assigned {
            executor,
            provider,
            endpoint,
            revision,
        } = self
        {
            presentation.details.push(format!("Provider {provider}, revision {revision}, endpoint {endpoint}, assigned to {executor}"));
        }
    }
}

fn delivery_route(
    control: &StoredChatExecutionControlState,
    active: bool,
    supports_steering: impl FnOnce() -> bool,
) -> Result<RunOrSteerRoute, ScriptSteerFailure> {
    if control.pause.is_some() {
        return Err(ScriptSteerFailure::Paused);
    }
    if active {
        return supports_steering()
            .then_some(RunOrSteerRoute::Steer)
            .ok_or(ScriptSteerFailure::Busy);
    }
    if has_pending_turn_input(control) {
        return Err(ScriptSteerFailure::Busy);
    }
    Ok(RunOrSteerRoute::Run)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeliveryMode {
    Parent,
    Resume,
    ResumeOrSteer,
}

struct ParentDelivery {
    guard: ScriptControlCheck,
    turn: tokio::sync::oneshot::Receiver<String>,
    _subscription: garcon_base::subscription::Subscription,
}

enum DeliveryDispatch {
    Complete(Box<ScriptHostOutcome>),
    Parent {
        result: Result<ParentDelivery, (ScriptEffectStatus, ScriptResultError)>,
        disclosed: ScriptDisclosureGuard,
    },
}

#[derive(PartialEq, Eq, serde::Serialize)]
struct Membership {
    parent_revision: u64,
    launch: Option<ScriptLaunch>,
}

impl Membership {
    fn capture(
        mode: DeliveryMode,
        parent: &ChatId,
        child: &ChatId,
        current_parent: Option<&str>,
        parent_revision: u64,
        launch: Option<ScriptLaunch>,
    ) -> Option<Self> {
        if !is_direct_delegated_child(parent, child, current_parent)
            || (mode == DeliveryMode::Parent
                && launch
                    .as_ref()
                    .is_none_or(|record| &record.parent_chat_id != parent))
        {
            return None;
        }
        Some(Self {
            parent_revision,
            launch,
        })
    }
}

fn membership(
    scope: &Scope,
    sender: &ChatId,
    target: &ChatId,
    mode: DeliveryMode,
    any_chat: bool,
) -> Option<Membership> {
    if target == sender {
        return None;
    }
    let (parent, child) = match mode {
        DeliveryMode::Parent => (target, sender),
        DeliveryMode::Resume | DeliveryMode::ResumeOrSteer => (sender, target),
    };
    if scope.settings.is_archived(child)
        || (mode != DeliveryMode::Resume && scope.settings.is_archived(parent))
    {
        return None;
    }
    let entry = scope.chats.get_chat(child)?;
    if any_chat {
        return Some(Membership {
            parent_revision: scope.chats.parent_revision(child)?,
            launch: entry.script_launch,
        });
    }
    Membership::capture(
        mode,
        parent,
        child,
        entry.parent_chat_id.as_deref(),
        scope.chats.parent_revision(child)?,
        entry.script_launch,
    )
}

fn needs_resume_approval(
    from: &MessageTarget,
    to: &MessageTarget,
    selected: &MessageTarget,
) -> bool {
    if unrestricted_script_parent(
        &from.agent_id,
        from.permission_mode,
        from.executor_id == to.executor_id,
    ) {
        return false;
    }
    if delegation::outside_project(
        &from.executor_id,
        &from.project,
        &to.executor_id,
        &to.project,
    ) {
        return true;
    }
    let direct_default = [from, to, selected].into_iter().all(|chat| {
        chat.permission_mode == PermissionMode::Default
            && direct_api_agent_protocol(&chat.agent_id).is_some()
    });
    let change = selected.agent_id != to.agent_id;
    let raise = selected.agent_id != from.agent_id
        && !provider_mode_is_narrower(to.permission_mode, selected.permission_mode);
    !direct_default && (change || raise)
}

fn record_handoff(
    scope: &Scope,
    replaced: &ReplacedOwners,
    (from, selected): &(MessageTarget, MessageTarget),
) -> bool {
    let Some(current) = capture_target(scope, &from.chat_id).filter(|current| {
        current.ownership_epoch != from.ownership_epoch
            && current.ledger_key == from.ledger_key
            && current.agent_id == selected.agent_id
            && current.worker_instance_id == selected.worker_instance_id
            && current.project == selected.project
            && current.route == selected.route
            && current.permission_mode == selected.permission_mode
    }) else {
        return false;
    };
    replaced.handed_off(
        &from.chat_id,
        &from.ownership_epoch,
        SuccessorOwner {
            epoch: current.ownership_epoch,
            policy_revision: current.settings_revision,
        },
    );
    true
}

fn delivery_presentation(
    summary: &str,
    target: String,
    command: &str,
) -> ScriptApprovalPresentation {
    ScriptApprovalPresentation {
        workflow: None,
        summary: summary.into(),
        details: vec![target, workspace::approval_preview(command.to_owned())],
    }
}

fn delivery_effect(
    index: u32,
    resume: Option<&ScriptResumeChat>,
    status: ScriptEffectStatus,
    turn_id: Option<String>,
) -> ScriptEffect {
    match resume {
        Some(input) => ScriptEffect::ResumeChildChat {
            call_index: index,
            status,
            chat_id: input.chat_id.clone(),
            turn_id,
        },
        None => workspace::workspace_effect(
            index,
            ScriptFunction::ReplyParent,
            match status {
                ScriptEffectStatus::PreambleRejected => ScriptEffectStatus::Rejected,
                other => other,
            },
        ),
    }
}

async fn dispatch_delivery<T>(
    lock: &garcon_base::keyed_lock::KeyedLock,
    keys: &[&str],
    signal: &tokio_util::sync::CancellationToken,
    deadline: Instant,
    dispatch: impl FnOnce() -> T,
) -> Option<T::Output>
where
    T: Future,
{
    let entered = std::cell::Cell::new(false);
    let work = lock.run_exclusive_many(keys, || {
        entered.set(true);
        dispatch()
    });
    tokio::pin!(work);
    tokio::select! {
        biased;
        () = signal.cancelled() => {}
        () = tokio::time::sleep_until(deadline) => {}
        answer = &mut work => return Some(answer),
    }
    if entered.get() {
        Some(work.await)
    } else {
        None
    }
}

pub(super) fn caller_mode_error(
    scope: &Scope,
    request: &ScriptHostRequest<'_>,
) -> Option<ScriptResultError> {
    let input = match &request.call {
        ScriptCall::ResumeChat(input) | ScriptCall::ResumeChildChat(input)
            if !request.invocation.origin.legacy =>
        {
            input
        }
        _ => return None,
    };
    let mode = input.settings.permission_mode?;
    let caller = scope
        .chats
        .get_chat(request.invocation.origin.ledger_key.chat_id())?;
    if provider_mode_is_narrower(caller.permission_mode, mode) {
        return None;
    }
    Some(selection_error(
        request.index,
        function_name(&request.call),
        "CHILD_COMMAND_REFUSED",
        StartSelectionErrorCode::UnsupportedPermissionMode,
        if matches!(request.call, ScriptCall::ResumeChat(_)) {
            "The requested chat or its settings are unavailable."
        } else {
            "The directly delegated child is unavailable."
        },
    ))
}

impl Operations {
    async fn resume_run(
        &self,
        input: &ScriptResumeChat,
        to: &mut MessageTarget,
        caller_mode: PermissionMode,
        command: &str,
    ) -> Result<AgentRunCommandRequest, StartSelectionError> {
        let settings = &input.settings;
        let agent = settings.agent_id.as_deref().unwrap_or(&to.agent_id);
        let change = agent != to.agent_id;
        let select = change
            || settings.model.is_some()
            || settings.provider_id.is_some()
            || settings.endpoint_id.is_some();
        let mut routing = CommandRoutingOverrides {
            api_provider_id: garcon_js::OptionalNullable::ABSENT,
            model_endpoint_id: garcon_js::OptionalNullable::ABSENT,
            model_protocol: garcon_js::OptionalNullable::ABSENT,
        };
        let mut model = None;
        let mut handoff = None;
        if select {
            let catalog = self
                .selection
                .catalog(agent, Some(&to.executor_id))
                .await
                .map_err(|_| {
                    StartSelectionError::new(StartSelectionErrorCode::InvalidCatalog, "")
                })?;
            let descriptor = catalog.catalog.agents.first().ok_or_else(|| {
                StartSelectionError::new(StartSelectionErrorCode::UnknownAgent, "")
            })?;
            if change {
                to.permission_mode =
                    garcon_execution::agent_handoff_target::script_handoff_permission_mode(
                        settings.permission_mode,
                        to.permission_mode,
                        &descriptor.supported_permission_modes,
                        caller_mode,
                    )
                    .ok_or_else(|| {
                        StartSelectionError::new(
                            StartSelectionErrorCode::UnsupportedPermissionMode,
                            "",
                        )
                    })?;
            }
            let saved_effort = garcon_contract::execution_defaults::is_thinking_mode_supported(
                to.thinking_mode,
                &descriptor.supported_thinking_modes,
            )
            .then_some(to.thinking_mode);
            let inherit = !change && settings.provider_id.is_none();
            let selection = resolve_model_selection(
                &serde_json::to_value(catalog).map_err(|_| {
                    StartSelectionError::new(StartSelectionErrorCode::InvalidCatalog, "")
                })?,
                agent,
                &RequestedModelSelection {
                    provider_id: if inherit {
                        to.route.api_provider_id.clone().into()
                    } else {
                        settings
                            .provider_id
                            .clone()
                            .map_or(garcon_js::OptionalNullable::ABSENT, |v| Some(v).into())
                    },
                    endpoint_id: settings.endpoint_id.clone().or_else(|| {
                        if inherit {
                            to.route.model_endpoint_id.clone()
                        } else {
                            None
                        }
                    }),
                    model: settings
                        .model
                        .clone()
                        .unwrap_or_else(|| to.route.model.clone()),
                },
            )?;
            to.route = selection.clone();
            if change {
                handoff = Some(AgentHandoffRequest {
                    expected_agent_ownership_epoch: to.ownership_epoch.clone(),
                    target: AgentHandoffTarget {
                        executor_id: None,
                        project_path: None,
                        agent_id: agent.to_owned(),
                        model: selection.model,
                        api_provider_id: selection.api_provider_id.into(),
                        model_endpoint_id: selection.model_endpoint_id.into(),
                        model_protocol: selection.model_protocol.into(),
                        permission_mode: Some(to.permission_mode),
                        thinking_mode: settings.reasoning_effort.or(saved_effort),
                        agent_settings: None,
                    },
                });
            } else {
                model = Some(selection.model);
                routing = CommandRoutingOverrides {
                    api_provider_id: selection.api_provider_id.into(),
                    model_endpoint_id: selection.model_endpoint_id.into(),
                    model_protocol: selection.model_protocol.into(),
                };
            }
        }
        if let Some(agent) = &settings.agent_id {
            to.agent_id.clone_from(agent);
        }
        if !change && let Some(mode) = settings.permission_mode {
            let integration = self
                .directory
                .require(&to.agent_id, Some(&to.executor_id))
                .map_err(|_| {
                    StartSelectionError::new(StartSelectionErrorCode::InvalidCatalog, "")
                })?;
            if !garcon_contract::execution_defaults::is_permission_mode_supported(
                mode,
                &integration.descriptor.supported_permission_modes,
            ) {
                return Err(StartSelectionError::new(
                    StartSelectionErrorCode::UnsupportedPermissionMode,
                    "",
                ));
            }
            to.permission_mode = mode;
        }
        if let Some(effort) = settings.reasoning_effort {
            let integration = self
                .directory
                .require(&to.agent_id, Some(&to.executor_id))
                .map_err(|_| {
                    StartSelectionError::new(StartSelectionErrorCode::InvalidCatalog, "")
                })?;
            if !garcon_contract::execution_defaults::is_thinking_mode_supported(
                effort,
                &integration.descriptor.supported_thinking_modes,
            ) || garcon_contract::models::validate_model_effort(&to.route.model, effort).is_err()
            {
                return Err(StartSelectionError::new(
                    StartSelectionErrorCode::UnsupportedReasoningEffort,
                    "",
                ));
            }
        }
        to.thinking_mode = settings.reasoning_effort.unwrap_or(to.thinking_mode);
        Ok(AgentRunCommandRequest {
            client_request_id: uuid::Uuid::new_v4().to_string(),
            client_message_id: uuid::Uuid::new_v4().to_string(),
            chat_id: to.chat_id.clone(),
            transcript_view_id: to.view_id.clone(),
            command: command.to_owned(),
            images: Some(vec![]),
            excluded_resend_ordinals: None,
            permission_mode: if change {
                None
            } else {
                settings.permission_mode
            },
            thinking_mode: if change {
                None
            } else {
                settings.reasoning_effort
            },
            agent_settings: None,
            model,
            routing,
            expected_agent_id: (!change).then(|| to.agent_id.clone()),
            expected_agent_ownership_epoch: (!change).then(|| to.ownership_epoch.clone()),
            tags_to_add: None,
            permission_fallback_policy: None,
            handoff,
            user_message_presentation: input.style.presentation(),
            question_reply: None,
        })
    }

    pub(super) async fn reply_parent(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptReplyParent,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.deliver_message(
            request,
            &input.body,
            input.user_message_presentation(),
            None,
            &mut None,
        )
        .await
    }

    pub(super) async fn resume_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptResumeChat,
        admission: &mut Option<AgentChildAdmissionOutcome>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.deliver_message(
            request,
            &input.prompt,
            input.style.presentation(),
            Some(input),
            admission,
        )
        .await
    }

    async fn deliver_message(
        &self,
        request: &ScriptHostRequest<'_>,
        body: &str,
        user_message_presentation: Option<UserMessagePresentation>,
        resume: Option<&ScriptResumeChat>,
        admission: &mut Option<AgentChildAdmissionOutcome>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let index = request.index;
        let function = function_name(&request.call);
        let fail = |code, message| error(index, function, code, message);
        let mode = match resume {
            Some(input) if input.allow_steer => DeliveryMode::ResumeOrSteer,
            Some(_) => DeliveryMode::Resume,
            None => DeliveryMode::Parent,
        };
        let refuse = || {
            if mode == DeliveryMode::Resume {
                fail(
                    "CHILD_COMMAND_REFUSED",
                    if matches!(request.call, ScriptCall::ResumeChat(_)) {
                        "The requested chat or its settings are unavailable."
                    } else {
                        "The directly delegated child is unavailable."
                    },
                )
            } else {
                fail(
                    "DELIVERY_REFUSED",
                    "The recipient or its authority is unavailable.",
                )
            }
        };
        let rules = request
            .call
            .function()
            .permission()
            .into_iter()
            .collect::<Vec<_>>();
        let source = self.preflight(request, &rules)?;
        let target_reasons = !matches!(request.call, ScriptCall::ResumeChat(_))
            || self
                .approvals
                .snapshot(&source)
                .ok()
                .and_then(|policy| script_policy_permission(&policy.effective, &rules).ok())
                == Some(ScriptPermissionValue::Allow);
        let selection_refuse = |failure| {
            if !target_reasons {
                return refuse();
            }
            if mode == DeliveryMode::Resume {
                selection_error(
                    index,
                    function,
                    "CHILD_COMMAND_REFUSED",
                    failure,
                    if matches!(request.call, ScriptCall::ResumeChat(_)) {
                        "The requested chat or its settings are unavailable."
                    } else {
                        "The directly delegated child is unavailable."
                    },
                )
            } else {
                selection_error(
                    index,
                    function,
                    "DELIVERY_REFUSED",
                    failure,
                    "The recipient or its authority is unavailable.",
                )
            }
        };
        let sender = &source.chat_id;
        let (chat, command, summary) = match resume {
            Some(input) => (
                input.chat_id.clone(),
                if request.invocation.origin.legacy {
                    body.to_owned()
                } else {
                    format!("Message from chat {sender}:\n{body}")
                },
                if matches!(request.call, ScriptCall::ResumeChat(_)) {
                    "Resume a chat"
                } else if mode == DeliveryMode::Resume {
                    "Resume a delegated child"
                } else {
                    "Resume or steer a delegated child"
                },
            ),
            None => {
                let parent = self
                    .scope
                    .chats
                    .get_chat(sender)
                    .and_then(|entry| entry.parent_chat_id)
                    .ok_or_else(refuse)?;
                (parent, body.to_owned(), "Reply to the parent chat")
            }
        };
        let any_chat = matches!(request.call, ScriptCall::ResumeChat(_));
        let origin = &request.invocation.origin;
        let from = capture_target(&self.scope, sender).ok_or_else(refuse)?;
        let binding = membership(&self.scope, sender, &chat, mode, any_chat).ok_or_else(|| {
            *admission = Some(AgentChildAdmissionOutcome::Rejected {
                reason: AgentChildRejectionReason::NotDelegated,
                chat_id: None,
            });
            refuse()
        })?;
        let to = capture_target(&self.scope, &chat).ok_or_else(refuse)?;
        if mode == DeliveryMode::Resume
            && self
                .scope
                .executors
                .ready_instance_id(&to.executor_id)
                .is_err()
        {
            if !target_reasons {
                return Err(refuse());
            }
            return Err(error(
                index,
                function,
                "CHILD_COMMAND_REFUSED",
                "The chat's executor is unavailable. Resume it when the executor is available, or choose another chat.",
            ));
        }
        let delegation = if mode == DeliveryMode::Parent || !origin.legacy {
            None
        } else {
            let child = self.scope.chats.script_policy(&chat).ok_or_else(refuse)?;
            let policy = DelegationPolicy::capture(
                &self.scope.executors,
                &self.scope.policy().ok_or_else(refuse)?,
                &source.executor_id,
                &to.executor_id,
                &child.script_permissions,
            )
            .ok_or_else(refuse)?;
            if !policy.permits(&origin.permissions, origin.profile) {
                return Err(fail(
                    "PERMISSION_DENIED",
                    "A child cannot have broader script permissions than its parent.",
                ));
            }
            Some(policy)
        };
        let notify = request
            .legacy_child
            .is_some_and(|legacy| !legacy.asynchronous)
            .then(|| self.children.reserve().ok_or_else(refuse))
            .transpose()?;
        let mut selected = to.clone();
        let mut exact = false;
        let run = if let Some(input) = resume.filter(|_| !origin.legacy) {
            let settings = &input.settings;
            let run = tokio::time::timeout_at(
                request.budget.deadline(),
                self.resume_run(input, &mut selected, from.permission_mode, &command),
            )
            .await
            .map_err(|_| refuse())?
            .map_err(|failure| selection_refuse(failure.code))?;
            if *settings != Default::default() {
                exact = needs_resume_approval(&from, &to, &selected);
            }
            Some(run)
        } else {
            None
        };
        if !supports_delivery(&self.scope, &self.directory, &selected, origin) {
            return Err(refuse());
        }
        let providers = self.selection.api_providers.clone();
        let provider = ProviderBinding::capture(&providers, &selected.executor_id, &selected.route)
            .ok_or_else(refuse)?;
        let mut presentation = delivery_presentation(summary, selected.summary(), &command);
        if let Some(input) = resume
            && input.settings != Default::default()
        {
            presentation
                .details
                .push(serde_json::to_string(&input.settings).map_err(|_| refuse())?);
        }
        provider.describe(&mut presentation);
        let exact_digest = digest(&(
            &request.call,
            &from,
            &to,
            &selected,
            &binding,
            &provider,
            &delegation,
        ))
        .map_err(|_| refuse())?;
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: index,
            rules,
            exact_digest,
            session_scope_digest: if exact {
                None
            } else {
                Some(digest(&(function, exact_digest)).map_err(|_| refuse())?)
            },
            presentation,
        };
        let permit = self
            .ask_with_mode(
                request,
                &source,
                &operation,
                if exact {
                    ScriptApprovalMode::ExactTarget
                } else {
                    ScriptApprovalMode::Policy
                },
            )
            .await?;
        let deadline = request.budget.deadline();
        let keys = [format!("chat:{sender}"), format!("chat:{chat}")];
        let notify = std::cell::RefCell::new(notify);
        let unknown = || {
            (
                ScriptEffectStatus::Unknown,
                if mode == DeliveryMode::Resume {
                    fail(
                        "CHILD_OUTCOME_UNKNOWN",
                        if any_chat {
                            "The chat may have been affected."
                        } else {
                            "The delegated child may have been affected."
                        },
                    )
                } else {
                    fail(
                        "DELIVERY_UNKNOWN",
                        "Delivery could not be confirmed. The message may have been sent.",
                    )
                },
            )
        };
        let busy = || {
            (
                ScriptEffectStatus::Rejected,
                fail(
                    "BUSY",
                    "The recipient has pending work or cannot accept steering.",
                ),
            )
        };
        let dispatch = || async {
            self.check_request(request)?;
            if capture_target(&self.scope, &chat).as_ref() != Some(&to)
                || delegation
                    .as_ref()
                    .is_some_and(|policy| !policy.is_current(&self.scope, origin, &to.executor_id))
            {
                return Err(refuse());
            }
            let disclosed = self.recheck_approval(request, permit, &operation)?;
            let view = to.view_id.clone();
            let handoff = run
                .as_ref()
                .is_some_and(|run| run.handoff.is_some())
                .then(|| (to.clone(), selected.clone()));
            let guard = ScriptControlCheck::new({
                let scope = self.scope.clone();
                let directory = self.directory.clone();
                let origin = origin.clone();
                let prior = request.prior_disclosure.clone();
                let replaced = request.replaced.clone();
                let handoff = handoff.clone();
                let signal = request.signal.clone();
                let disclosed = disclosed.clone();
                move || {
                    !signal.is_cancelled()
                        && Instant::now() < deadline
                        && disclosed()
                        && scope.is_current(&origin)
                        && membership(&scope, &from.chat_id, &to.chat_id, mode, any_chat).as_ref()
                            == Some(&binding)
                        && capture_target(&scope, &from.chat_id).as_ref() == Some(&from)
                        && (capture_target(&scope, &to.chat_id).as_ref() == Some(&to)
                            || handoff
                                .as_ref()
                                .is_some_and(|plan| record_handoff(&scope, &replaced, plan)))
                        && prior()
                        && delegation.as_ref().is_none_or(|policy| {
                            policy.is_current(&scope, &origin, &to.executor_id)
                        })
                        && provider.is_current(&providers)
                        && supports_delivery(&scope, &directory, &selected, &origin)
                }
            });
            let route = if mode == DeliveryMode::Resume {
                guard
                    .is_current()
                    .then_some(RunOrSteerRoute::Run)
                    .ok_or(ScriptSteerFailure::Refused)
            } else {
                if !guard.is_current() {
                    return Err(refuse());
                }
                let control = self
                    .coordinator
                    .read_chat_execution_control(&chat)
                    .await
                    .map_err(|_| refuse())?;
                if !guard.is_current() {
                    return Err(refuse());
                }
                if mode == DeliveryMode::Parent && control.pause.is_some() {
                    return Ok(DeliveryDispatch::Parent {
                        result: Err((
                            ScriptEffectStatus::Rejected,
                            fail("PAUSED", "The recipient is paused."),
                        )),
                        disclosed,
                    });
                }
                if mode == DeliveryMode::Parent && has_pending_turn_input(&control) {
                    return Ok(DeliveryDispatch::Parent {
                        result: Err(busy()),
                        disclosed,
                    });
                }
                delivery_route(&control, self.coordinator.owns_execution(&chat), || {
                    self.scope.chats.get_chat(&chat).is_some_and(|entry| {
                        self.directory
                            .require(&entry.agent_id, entry.executor_id.as_deref())
                            .is_ok_and(|agent| agent.steering.is_some())
                    })
                })
            };
            if mode == DeliveryMode::Parent {
                let (turn_sender, turn_receiver) = tokio::sync::oneshot::channel();
                let turn_sender = std::cell::RefCell::new(Some(turn_sender));
                let turn_chat = chat.clone();
                let turn_subscription = self.coordinator.on_turn_started(move |source, turn| {
                    if source == turn_chat.as_str()
                        && let Some(sender) = turn_sender.borrow_mut().take()
                    {
                        let _ = sender.send(turn.to_owned());
                    }
                    Ok(())
                });
                return Ok(DeliveryDispatch::Parent {
                    result: Ok(ParentDelivery {
                        guard,
                        turn: turn_receiver,
                        _subscription: turn_subscription,
                    }),
                    disclosed,
                });
            }
            let mut after_result = None;
            let before_dispatch: Box<dyn FnOnce(&str) + '_> = Box::new(|turn| {
                if let Some(permit) = notify.borrow_mut().take() {
                    after_result = self.children.watch(
                        request,
                        LegacyChild::Resume,
                        &chat,
                        turn,
                        disclosed.clone(),
                        permit,
                    );
                }
            });
            let input = AgentResumeRequest {
                source_chat_id: sender,
                source_view_id: &origin.view_id,
                chat_id: &chat,
                command: &command,
                user_message_presentation: user_message_presentation.clone(),
                client_request_id: uuid::Uuid::new_v4().to_string(),
                client_message_id: uuid::Uuid::new_v4().to_string(),
            };
            let until = dispatch_deadline_ms(deadline);
            let steer_failure = |cause| match cause {
                ScriptSteerFailure::Unknown => unknown(),
                ScriptSteerFailure::Busy => busy(),
                ScriptSteerFailure::Paused => (
                    ScriptEffectStatus::Rejected,
                    fail("PAUSED", "The recipient is paused."),
                ),
                ScriptSteerFailure::Refused => (ScriptEffectStatus::Rejected, refuse()),
            };
            let result = match route {
                Err(cause) => {
                    drop(before_dispatch);
                    Err(steer_failure(cause))
                }
                Ok(RunOrSteerRoute::Steer) => {
                    self.coordinator
                        .steer_script_message_locked(input, &view, until, guard, before_dispatch)
                        .await
                }
                .map(|turn| (turn, "steered"))
                .map_err(steer_failure),
                Ok(RunOrSteerRoute::Run) => if let Some(run) = run {
                    drop(before_dispatch);
                    self.runs.submit_script_run_locked(run, guard, until).await
                } else {
                    match mode {
                        DeliveryMode::Parent => {
                            drop(before_dispatch);
                            self.sessions
                                .submit_script_parent_reply_locked(
                                    input,
                                    request.signal,
                                    until,
                                    guard,
                                )
                                .await
                        }
                        DeliveryMode::Resume | DeliveryMode::ResumeOrSteer => {
                            self.sessions
                                .submit_script_resume_locked(
                                    input,
                                    request.signal,
                                    until,
                                    guard,
                                    before_dispatch,
                                )
                                .await
                        }
                    }
                }
                .map(|turn| (turn, "started"))
                .map_err(|cause| {
                    if mode == DeliveryMode::Resume {
                        *admission = Some(
                            garcon_chats::agent_resume_controller::resume_failure_outcome(
                                &cause.kind,
                                Some(chat.to_string()),
                            ),
                        );
                    }
                    match cause.kind {
                        AgentResumeFailureKind::Unknown => unknown(),
                        AgentResumeFailureKind::DomainOrValidation(
                            ErrorCode::SESSION_BUSY | ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE,
                        ) => busy(),
                        AgentResumeFailureKind::Preamble(_) => {
                            (ScriptEffectStatus::PreambleRejected, refuse())
                        }
                        _ => (ScriptEffectStatus::Rejected, refuse()),
                    }
                }),
            };
            let (answer, status, turn_id) = match result {
                Ok((turn, delivery)) => {
                    let delivery = delivery.to_owned();
                    let turn_id = turn.clone();
                    let result = match mode {
                        DeliveryMode::Parent => {
                            ScriptCallResult::ReplyParent(ScriptReplyParentResult {
                                turn_id,
                                delivery,
                            })
                        }
                        DeliveryMode::Resume | DeliveryMode::ResumeOrSteer => {
                            (if any_chat {
                                ScriptCallResult::ResumeChat
                            } else {
                                ScriptCallResult::ResumeChildChat
                            })(ScriptChatTurn {
                                chat_id: chat.clone(),
                                turn_id,
                                delivery: Some(delivery),
                            })
                        }
                    };
                    (Ok(result), ScriptEffectStatus::Accepted, Some(turn))
                }
                Err((status, error)) => {
                    after_result = None;
                    (Err(error), status, None)
                }
            };
            if let Some(plan) = &handoff {
                record_handoff(&self.scope, &request.replaced, plan);
            }
            let effect = if any_chat {
                ScriptEffect::ResumeChat {
                    call_index: index,
                    status,
                    chat_id: chat.clone(),
                    turn_id,
                }
            } else {
                delivery_effect(index, resume, status, turn_id)
            };
            Ok(DeliveryDispatch::Complete(Box::new(ScriptHostOutcome {
                answer,
                effect: Some(effect),
                disclosure: Some(disclosed),
                after_result,
            })))
        };
        let dispatched = dispatch_delivery(
            &self.chat_lock,
            &[&keys[0], &keys[1]],
            request.signal,
            deadline,
            dispatch,
        )
        .await
        .ok_or_else(refuse)??;
        let (result, disclosed) = match dispatched {
            DeliveryDispatch::Complete(outcome) => return Ok(*outcome),
            DeliveryDispatch::Parent { result, disclosed } => (result, disclosed),
        };
        let result = match result {
            Ok(delivery) => {
                let ParentDelivery {
                    guard,
                    turn,
                    _subscription,
                } = delivery;
                let receipts = self
                    .messages
                    .send_checked(
                        CheckedMessage {
                            origin: CheckedMessageOrigin::Chat {
                                chat_id: sender,
                                hide_sender: false,
                            },
                            recipients: std::slice::from_ref(&chat),
                            body,
                            at: &request.invocation.at,
                            presentation: user_message_presentation,
                        },
                        request.signal,
                        Rc::new(move || guard.is_current()),
                    )
                    .await;
                match receipts {
                    Ok(results) => match results.as_slice() {
                        [InterAgentMessageResult::Delivered { .. }] => {
                            match self.coordinator.active_turn_id(&chat) {
                                Some(turn) => Ok((turn, "steered")),
                                None => Err(unknown()),
                            }
                        }
                        [InterAgentMessageResult::Queued { .. }] => {
                            match tokio::time::timeout_at(deadline, turn).await {
                                Ok(Ok(turn)) => Ok((turn, "started")),
                                _ => Err(unknown()),
                            }
                        }
                        [
                            InterAgentMessageResult::Failed {
                                reason: InterAgentMessageFailureReason::DeliveryUnknown,
                                ..
                            },
                        ] => Err(unknown()),
                        _ => Err((ScriptEffectStatus::Rejected, refuse())),
                    },
                    Err(_) => Err((ScriptEffectStatus::Rejected, refuse())),
                }
            }
            Err(error) => Err(error),
        };
        let mut after_result = None;
        let (answer, status, turn_id) = match result {
            Ok((turn, delivery)) => {
                if let Some(permit) = notify.borrow_mut().take() {
                    after_result = self.children.watch(
                        request,
                        LegacyChild::Resume,
                        &chat,
                        &turn,
                        disclosed.clone(),
                        permit,
                    );
                }
                (
                    Ok(ScriptCallResult::ReplyParent(ScriptReplyParentResult {
                        turn_id: turn.clone(),
                        delivery: delivery.to_owned(),
                    })),
                    ScriptEffectStatus::Accepted,
                    Some(turn),
                )
            }
            Err((status, error)) => (Err(error), status, None),
        };
        Ok(ScriptHostOutcome {
            answer,
            effect: Some(delivery_effect(index, None, status, turn_id)),
            disclosure: Some(disclosed),
            after_result,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resume_selects_delivery_under_lock_and_cancels_while_waiting() {
        let lock = garcon_base::keyed_lock::KeyedLock::new();
        let signal = tokio_util::sync::CancellationToken::new();
        let keys = ["chat:1", "chat:2"];
        let active = std::cell::Cell::new(true);
        let choose = || async { active.get() };
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let mut waiting = Box::pin(dispatch_delivery(&lock, &keys, &signal, deadline, choose));
        lock.run_exclusive_many(&keys, || async {
            assert!(futures::poll!(&mut waiting).is_pending());
            active.set(false);
            let cancel = signal.child_token();
            let mut stopped = Box::pin(dispatch_delivery(&lock, &keys, &cancel, deadline, choose));
            assert!(futures::poll!(&mut stopped).is_pending());
            cancel.cancel();
            assert_eq!(stopped.await, None);
            assert_eq!(
                dispatch_delivery(&lock, &keys, &signal, Instant::now(), choose).await,
                None
            );
        })
        .await;
        assert_eq!(waiting.await, Some(false));
    }

    #[test]
    fn pause_precedes_busy_and_queued_messages_block_idle_starts() {
        use garcon_contract::queue_state::{QueueEntryKind, QueuePause, QueuePauseKind};
        use garcon_execution::control_state::{
            StoredQueueEntry, StoredQueueEntryStatus, empty_stored_chat_execution_control,
        };
        let mut control = empty_stored_chat_execution_control("fixture");
        assert_eq!(
            delivery_route(&control, false, || unreachable!()),
            Ok(RunOrSteerRoute::Run)
        );
        assert_eq!(
            delivery_route(&control, true, || false),
            Err(ScriptSteerFailure::Busy)
        );
        assert_eq!(
            delivery_route(&control, true, || true),
            Ok(RunOrSteerRoute::Steer)
        );
        control.entries.push(StoredQueueEntry {
            owner: None,
            id: "waiting".into(),
            content: "Queued task".into(),
            kind: QueueEntryKind::Turn,
            images: vec![],
            revision: 1,
            status: StoredQueueEntryStatus::Queued,
            created_at: "2030-01-01T00:00:00Z".into(),
            updated_at: "2030-01-01T00:00:00Z".into(),
            submission: None,
        });
        assert_eq!(
            delivery_route(&control, false, || unreachable!()),
            Err(ScriptSteerFailure::Busy)
        );
        control.pause = Some(QueuePause {
            id: "pause".into(),
            kind: QueuePauseKind::Manual {
                paused_at: "2030-01-01T00:00:01Z".into(),
            },
        });
        for active in [false, true] {
            assert_eq!(
                delivery_route(&control, active, || unreachable!()),
                Err(ScriptSteerFailure::Paused)
            );
        }
    }

    #[tokio::test]
    async fn provider_edit_or_assignment_loss_invalidates_pending_delivery_approval() {
        use garcon_base::reference_retention::ReferenceLease;
        use garcon_stores::api_providers::{
            access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
            store::ApiProviderStore,
        };
        use serde_json::json;
        tokio::task::LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            ApiProviderAssignmentStore::initialize_fresh_workspace(root.path()).await.unwrap();
            let profiles = ApiProviderStore::open(root.path(), Rc::new(garcon_js::SystemClock)).await.unwrap();
            let assignments = ApiProviderAssignmentStore::open(root.path()).await.unwrap();
            assignments.bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {})))).unwrap();
            let service = ApiProviderService::new(ApiProviderAccess::new(profiles, assignments, Rc::new(|id| id == "local")));
            let profile = service.create(json!({
                "templateId":"custom","label":"Synthetic","endpoint":{
                    "protocol":"openai-compatible","baseUrl":"https://provider.example.invalid/v1",
                    "apiKey":"synthetic-key","capabilities":{"chatCompletions":true,"responses":true},
                    "defaultModel":"fixture","models":[{"value":"fixture","label":"Fixture"}]
                }
            }), "local").await.unwrap().entry;
            let endpoint = &profile.endpoints[0];
            let route = ResolvedModelSelection {
                model:"fixture".into(),
                api_provider_id:Some(profile.id.clone()),
                model_endpoint_id:Some(endpoint.id.clone()),
                model_protocol:Some(endpoint.protocol),
            };
            let capture = || ProviderBinding::capture(&service, "local", &route);
            let pending = capture().unwrap();
            let catalog = service.get_catalog("local").unwrap();
            let selected = ProviderBinding::from_catalog(&catalog, "local", &route).unwrap();
            assert_eq!(selected.route(), Some((profile.id.clone(), endpoint.id.clone(), profile.revision)));
            assert_eq!(digest(&pending).unwrap(), digest(&selected).unwrap());
            assert!(ProviderBinding::from_catalog(&[], "local", &route).is_none());
            assert!(pending.is_current(&service));
            let mut presentation = delivery_presentation("Reply", "Parent".into(), "Message");
            pending.describe(&mut presentation);
            let detail = presentation.details.last().unwrap();
            assert!(detail.contains(&profile.id));
            assert!(detail.contains(&endpoint.id));
            assert!(detail.contains(&format!("revision {}", profile.revision)));
            assert!(detail.contains("assigned to local"));
            service.update(profile.id.clone(), json!({"revision":profile.revision,"endpoint":{"clearApiKey":true}})).await.unwrap();
            assert!(!pending.is_current(&service));
            assert!(!selected.is_current(&service));
            let refreshed = capture().unwrap();
            assert_ne!(digest(&pending).unwrap(),digest(&refreshed).unwrap());
            assert!(refreshed.is_current(&service));
            service.unassign("local".into(),profile.id.clone(),None).await.unwrap();
            assert!(!refreshed.is_current(&service));
            assert!(capture().is_none());
        }).await;
    }

    #[test]
    fn long_commands_only_truncate_the_approval_preview() {
        let prefix = "界".repeat(4500);
        let first = format!("{prefix}A");
        let second = format!("{prefix}B");
        let present = |body: &str| delivery_presentation("Reply", "Parent".into(), body);
        let preview = present(&first);
        assert!(preview.details[1].len() <= 3000);
        assert!(preview.details[1].contains("preview truncated"));
        assert_eq!(preview.details, present(&second).details);
        assert_eq!(present("short").details[1], "short");
        let plain = |prompt| {
            ScriptCall::ResumeChildChat(ScriptResumeChat {
                settings: Default::default(),
                style: Default::default(),
                chat_id: ChatId::parse_str("1700000000000002").unwrap(),
                prompt,
                allow_steer: false,
            })
        };
        assert_ne!(
            digest(&plain(first.clone())).unwrap(),
            digest(&plain(second.clone())).unwrap()
        );
        let call = |body| {
            ScriptCall::ReplyParent(ScriptReplyParent {
                body,
                ..Default::default()
            })
        };
        assert_eq!(first.len(), 13501);
        assert_ne!(
            digest(&call(first)).unwrap(),
            digest(&call(second)).unwrap()
        );
    }

    #[test]
    fn preamble_refusal_is_a_workspace_rejection_only_for_parent_replies() {
        use ScriptEffectStatus::{PreambleRejected, Rejected, Unknown};
        assert_eq!(
            delivery_effect(1, None, PreambleRejected, None),
            ScriptEffect::Workspace {
                run_id: None,
                call_index: 1,
                operation: ScriptFunction::ReplyParent,
                status: Rejected,
            }
        );
        assert_eq!(delivery_effect(1, None, Unknown, None).status(), Unknown);
        let resume = ScriptResumeChat {
            settings: Default::default(),
            style: Default::default(),
            chat_id: ChatId::parse_str("1700000000000002").unwrap(),
            prompt: "Continue".into(),
            allow_steer: true,
        };
        assert_eq!(
            delivery_effect(1, Some(&resume), PreambleRejected, None),
            ScriptEffect::ResumeChildChat {
                call_index: 1,
                status: PreambleRejected,
                chat_id: resume.chat_id,
                turn_id: None,
            }
        );
    }

    #[test]
    fn replies_require_the_same_launch_and_current_direct_parent() {
        let parent = ChatId::parse_str("1700000000000001").unwrap();
        let child = ChatId::parse_str("1700000000000002").unwrap();
        let launch = |turn: &str| ScriptLaunch {
            parent_chat_id: parent.clone(),
            reference: None,
            turn_id: turn.into(),
        };
        let capture = |current: Option<&str>, record| {
            Membership::capture(DeliveryMode::Parent, &parent, &child, current, 1, record)
        };
        let current = Some(parent.as_str());
        let approved = capture(current, Some(launch("original")));
        assert!(approved.is_some());
        assert!(capture(None, Some(launch("original"))).is_none());
        assert!(capture(Some("1700000000000003"), Some(launch("original"))).is_none());
        assert!(capture(current, None).is_none());
        assert!(capture(current, Some(launch("replacement"))) != approved);
        let attachment = |revision| {
            Membership::capture(
                DeliveryMode::ResumeOrSteer,
                &parent,
                &child,
                current,
                revision,
                None,
            )
        };
        let before = attachment(1).unwrap();
        let reattached = attachment(3).unwrap();
        assert!(before != reattached);
        assert_ne!(digest(&before).unwrap(), digest(&reattached).unwrap());
    }
}
