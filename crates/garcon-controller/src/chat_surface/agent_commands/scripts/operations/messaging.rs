use super::{delegation::DelegationPolicy, *};
use garcon_chats::{
    agent_delegation::is_direct_delegated_child,
    agent_resume_controller::{AgentResumeFailureKind, AgentResumeRequest},
    registry_contracts::ScriptLaunch,
};
use garcon_contract::{
    run_or_steer::RunOrSteerRoute,
    script::{
        ScriptChatTurn, ScriptFunction, ScriptReplyParent, ScriptReplyParentResult,
        ScriptResumeChat,
    },
    script_result::ScriptChildKind,
    start_selection::ResolvedModelSelection,
};
use garcon_execution::{
    agent_start_selection_service::provider_mode_is_narrower,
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
) -> Option<Membership> {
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
    Membership::capture(
        mode,
        parent,
        child,
        entry.parent_chat_id.as_deref(),
        scope.chats.parent_revision(child)?,
        entry.script_launch,
    )
}

fn delivery_presentation(
    summary: &str,
    target: String,
    command: &str,
) -> ScriptApprovalPresentation {
    ScriptApprovalPresentation {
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
        Some(input) => ScriptEffect::ResumeChat {
            call_index: index,
            status,
            chat_id: input.chat_id.clone(),
            reference: input.reference.clone(),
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

impl Operations {
    pub(super) async fn reply_parent(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptReplyParent,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.deliver_message(request, &input.body, None, &mut None)
            .await
    }

    pub(super) async fn resume_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ScriptResumeChat,
        admission: &mut Option<AgentChildAdmissionOutcome>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.deliver_message(request, &input.prompt, Some(input), admission)
            .await
    }

    async fn deliver_message(
        &self,
        request: &ScriptHostRequest<'_>,
        body: &str,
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
                    "The directly delegated child is unavailable.",
                )
            } else {
                fail(
                    "DELIVERY_REFUSED",
                    "The recipient or its authority is unavailable.",
                )
            }
        };
        let mut rules = vec![request.call.function().permission()];
        let source = self.preflight(request, &rules)?;
        let sender = &source.chat_id;
        let (chat, command, summary) = match resume {
            Some(input) => (
                input.chat_id.clone(),
                body.to_owned(),
                if mode == DeliveryMode::Resume {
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
                (
                    parent,
                    format!("Reply from child chat {sender}:\n{body}"),
                    "Reply to the parent chat",
                )
            }
        };
        let binding = membership(&self.scope, sender, &chat, mode).ok_or_else(|| {
            *admission = Some(AgentChildAdmissionOutcome::Rejected {
                reason: AgentChildRejectionReason::NotDelegated,
                chat_id: None,
            });
            refuse()
        })?;
        if mode == DeliveryMode::Resume {
            let entry = self.scope.chats.get_chat(&chat).ok_or_else(refuse)?;
            if effective_executor_id(entry.executor_id.as_deref()) != source.executor_id {
                rules.push(ScriptPermissionKey::ChangeTarget);
                self.preflight(request, &rules)?;
            }
        }
        let from = capture_target(&self.scope, sender).ok_or_else(refuse)?;
        let to = capture_target(&self.scope, &chat).ok_or_else(refuse)?;
        if mode != DeliveryMode::Parent
            && !rules.contains(&ScriptPermissionKey::ChangeTarget)
            && (from.executor_id != to.executor_id
                || from.agent_id != to.agent_id
                || from.project != to.project
                || from.route != to.route
                || !provider_mode_is_narrower(from.permission_mode, to.permission_mode))
        {
            rules.push(ScriptPermissionKey::ChangeTarget);
            self.preflight(request, &rules)?;
        }
        if !supports_delivery(&self.directory, &to, &request.invocation.origin) {
            return Err(refuse());
        }
        let origin = &request.invocation.origin;
        let delegation = if mode == DeliveryMode::Parent {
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
        let notify = if resume.is_some_and(|input| input.notify) {
            Some(self.children.reserve().ok_or_else(refuse)?)
        } else {
            None
        };
        let providers = self.selection.api_providers.clone();
        let provider =
            ProviderBinding::capture(&providers, &to.executor_id, &to.route).ok_or_else(refuse)?;
        let mut presentation = delivery_presentation(summary, to.summary(), &command);
        provider.describe(&mut presentation);
        let exact_digest = digest(&(&request.call, &from, &to, &binding, &provider, &delegation))
            .map_err(|_| refuse())?;
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: index,
            rules,
            exact_digest,
            session_scope_digest: Some(digest(&(function, exact_digest)).map_err(|_| refuse())?),
            presentation,
        };
        let permit = self.ask(request, &source, &operation).await?;
        let deadline = request.budget.deadline();
        let keys = [format!("chat:{sender}"), format!("chat:{chat}")];
        self.chat_lock
            .run_exclusive_many(&[&keys[0], &keys[1]], || async {
                self.check_request(request)?;
                if let Some(policy) = &delegation
                    && (!policy.is_current(&self.scope, origin, &to.executor_id)
                        || !self.scope.is_current(origin)
                        || membership(&self.scope, sender, &chat, mode).as_ref() != Some(&binding)
                        || capture_target(&self.scope, &chat).as_ref() != Some(&to))
                {
                    return Err(refuse());
                }
                let disclosed = self.recheck_approval(request, permit, &operation)?;
                let view = to.view_id.clone();
                let guard = ScriptControlCheck::new({
                    let scope = self.scope.clone();
                    let directory = self.directory.clone();
                    let origin = origin.clone();
                    let prior = request.prior_disclosure.clone();
                    let signal = request.signal.clone();
                    let disclosed = disclosed.clone();
                    move || {
                        !signal.is_cancelled()
                            && Instant::now() < deadline
                            && prior()
                            && disclosed()
                            && scope.is_current(&origin)
                            && membership(&scope, &from.chat_id, &to.chat_id, mode).as_ref()
                                == Some(&binding)
                            && capture_target(&scope, &from.chat_id).as_ref() == Some(&from)
                            && capture_target(&scope, &to.chat_id).as_ref() == Some(&to)
                            && delegation.as_ref().is_none_or(|policy| {
                                policy.is_current(&scope, &origin, &to.executor_id)
                            })
                            && provider.is_current(&providers)
                            && supports_delivery(&directory, &to, &origin)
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
                    delivery_route(&control, self.coordinator.owns_execution(&chat), || {
                        self.scope.chats.get_chat(&chat).is_some_and(|entry| {
                            self.directory
                                .require(&entry.agent_id, entry.executor_id.as_deref())
                                .is_ok_and(|agent| agent.steering.is_some())
                        })
                    })
                };
                let mut after_result = None;
                let before_dispatch: Box<dyn FnOnce(&str) + '_> = Box::new(|turn| {
                    if let (Some(permit), Some(input)) = (notify, resume) {
                        after_result = self.children.watch(
                            request,
                            ScriptChildKind::ResumeChat,
                            &chat,
                            turn,
                            input.reference.clone(),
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
                    client_request_id: uuid::Uuid::new_v4().to_string(),
                    client_message_id: uuid::Uuid::new_v4().to_string(),
                };
                let until = dispatch_deadline_ms(deadline);
                let unknown = || {
                    (
                        ScriptEffectStatus::Unknown,
                        if mode == DeliveryMode::Resume {
                            fail(
                                "CHILD_OUTCOME_UNKNOWN",
                                "The delegated child may have been affected.",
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
                    Ok(RunOrSteerRoute::Steer) => self
                        .coordinator
                        .steer_script_message_locked(input, &view, until, guard, before_dispatch)
                        .await
                        .map(|turn| (turn, "steered"))
                        .map_err(steer_failure),
                    Ok(RunOrSteerRoute::Run) => match mode {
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
                                garcon_contract::error_codes::ErrorCode::SESSION_BUSY,
                            ) if mode != DeliveryMode::Resume => busy(),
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
                                ScriptCallResult::ResumeChat(ScriptChatTurn {
                                    chat_id: chat.clone(),
                                    turn_id,
                                    delivery: (mode != DeliveryMode::Resume).then_some(delivery),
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
                let effect = delivery_effect(index, resume, status, turn_id);
                Ok(ScriptHostOutcome {
                    answer,
                    effect: Some(effect),
                    disclosure: Some(disclosed),
                    after_result,
                })
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            ScriptCall::ResumeChat(ScriptResumeChat {
                chat_id: ChatId::parse_str("1700000000000002").unwrap(),
                prompt,
                allow_steer: false,
                notify: false,
                reference: None,
            })
        };
        assert_ne!(
            digest(&plain(first.clone())).unwrap(),
            digest(&plain(second.clone())).unwrap()
        );
        let call = |body| ScriptCall::ReplyParent(ScriptReplyParent { body });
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
                call_index: 1,
                operation: ScriptFunction::ReplyParent,
                status: Rejected,
            }
        );
        assert_eq!(delivery_effect(1, None, Unknown, None).status(), Unknown);
        let resume = ScriptResumeChat {
            chat_id: ChatId::parse_str("1700000000000002").unwrap(),
            prompt: "Continue".into(),
            allow_steer: true,
            notify: false,
            reference: Some("follow-up".into()),
        };
        assert_eq!(
            delivery_effect(1, Some(&resume), PreambleRejected, None),
            ScriptEffect::ResumeChat {
                call_index: 1,
                status: PreambleRejected,
                chat_id: resume.chat_id,
                reference: resume.reference,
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
