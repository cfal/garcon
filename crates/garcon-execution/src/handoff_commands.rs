use std::rc::Rc;

use async_trait::async_trait;
use futures::FutureExt;
use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_ownership_journal_format::AgentHandoffIntent, registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::{
        AgentHandoffCommandRequest, AgentHandoffCommandResponse, AgentHandoffRequest,
        AgentHandoffTarget, AgentRunCommandRequest, AgentTurnAcknowledgement,
        AgentTurnCommandResponse, CommandStatus, PermissionFallbackPolicy,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    queue_state::QueueEntryKind,
    script_permissions::ScriptTurnProfile,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_js::OptionalNullable;
use garcon_ledger::store::TranscriptReadSignal;
use tokio_util::sync::CancellationToken;

use crate::{
    agent_handoff_command::{
        AgentHandoffReplayDisposition, PrepareHandoffCommand, agent_handoff_replay_disposition,
        assert_direct_handoff_idle, prepare_agent_handoff_command,
    },
    agent_handoff_service::{
        AgentHandoffService, DecideHandoffWork, HandoffDecisionGuard, HandoffPreparationInput,
        verify_replay,
    },
    agent_handoff_target::{HandoffKind, ResolveHandoffTarget},
    agent_run_command_input::{agent_run_command_payload, run_exclusions},
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_chat_projection::CommandChatProjection,
    command_ledger::{
        CommandLedgerRecord, CommandLedgerStatus, LedgerAcceptInput,
        PRE_SCHEDULE_FAILURE_ERROR_CODE, command_ledger_key, command_payload_hash,
    },
    command_support::{
        CommandSupport, QuestionReplyInput, assert_content, assert_question_reply,
        idempotency_conflict, require_message_id, require_request_id, validation,
    },
    control_state::{QueueSelection, StoredChatExecutionControlState, next_queued_turn},
    native_session_status::SessionBinding,
    selection_snapshot::SelectionSnapshot,
    session_commands::{
        RunDispatchFence, ScheduleAcceptedHttpRun, SessionCommands, with_current_execution_control,
    },
    session_loss_retry::{SessionLossRetrySignal, retry_after_session_loss},
    session_types::RunAgentTurnOptions,
    turn_identity::TurnCommandType,
    types::{ChatExecutionCommands, DirectInputPreparationContext, ExecutionOperationResult},
};

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreshSessionRequest {
    chat_id: ChatId,
    client_request_id: String,
    binding: SessionBinding,
}

pub(crate) enum SelectionRequest {
    Switch(Box<AgentHandoffRequest>),
    Fresh(SessionBinding),
}

fn fresh_handoff(source: &ChatRegistryEntry) -> AgentHandoffRequest {
    AgentHandoffRequest {
        expected_agent_ownership_epoch: source.agent_ownership_epoch.clone(),
        target: AgentHandoffTarget {
            executor_id: source.executor_id.as_option().cloned(),
            project_path: Some(source.project_path.clone()),
            agent_id: source.agent_id.clone(),
            model: source.model.clone(),
            api_provider_id: source
                .api_provider_id
                .clone()
                .map(NonEmptyTrimmedString::into_string)
                .into(),
            model_endpoint_id: source
                .model_endpoint_id
                .clone()
                .map(NonEmptyTrimmedString::into_string)
                .into(),
            model_protocol: source.model_protocol.into(),
            permission_mode: Some(source.permission_mode),
            thinking_mode: Some(source.thinking_mode),
            agent_settings: source.agent_settings_by_id.get(&source.agent_id).cloned(),
        },
    }
}

pub struct HandoffCommands {
    pub session: Rc<SessionCommands>,
    pub coordinator: Rc<ChatExecutionCoordinator>,
    pub service: Rc<AgentHandoffService>,
    pub projector: Rc<CommandChatProjection>,
}

impl HandoffCommands {
    pub async fn fresh_session(
        self: &Rc<Self>,
        input: FreshSessionRequest,
        signal: CancellationToken,
    ) -> ExecutionOperationResult<AgentHandoffCommandResponse> {
        self.select(
            input.chat_id,
            input.client_request_id,
            SelectionRequest::Fresh(input.binding),
            signal,
        )
        .await
    }

    pub async fn submit_selection(
        self: &Rc<Self>,
        input: AgentHandoffCommandRequest,
        signal: CancellationToken,
    ) -> ExecutionOperationResult<AgentHandoffCommandResponse> {
        self.select(
            input.chat_id,
            input.client_request_id,
            SelectionRequest::Switch(Box::new(input.handoff)),
            signal,
        )
        .await
    }

    fn pending_handoff(
        &self,
        chat: &str,
        request: &str,
    ) -> ExecutionOperationResult<Option<AgentHandoffIntent>> {
        self.session.support.require_chat(chat)?;
        self.service.pending_request(chat, request)
    }

    async fn select(
        self: &Rc<Self>,
        chat_id: ChatId,
        client_request_id: String,
        request: SelectionRequest,
        signal: CancellationToken,
    ) -> ExecutionOperationResult<AgentHandoffCommandResponse> {
        require_request_id(&client_request_id)?;
        if let Some(intent) = self.pending_handoff(&chat_id, &client_request_id)?
            && let SelectionRequest::Switch(handoff) = &request
        {
            verify_replay(&intent, handoff)?;
        }
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_lock(chat_id.clone(), move |deadline| async move {
                this.submit_selection_locked(chat_id, client_request_id, request, signal, deadline)
                    .await
            })
            .await
    }

    async fn submit_selection_locked(
        &self,
        chat_id: ChatId,
        client_request_id: String,
        request: SelectionRequest,
        signal: CancellationToken,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentHandoffCommandResponse> {
        let chat = &chat_id;
        let queue = self.coordinator.as_ref();
        let check = || TranscriptReadSignal::new(&signal).check();
        let mut reservation = None;
        let result = async {
            check()?;
            self.pending_handoff(chat, &client_request_id)?;
            reservation = Some(queue.reserve_transcript_snapshot(chat)?);
            commit_promptless_handoff(PromptlessHandoff {
                support: &self.session.support,
                coordinator: &self.coordinator,
                service: &self.service,
                chat_id: chat.clone(),
                client_request_id,
                request,
                signal: signal.clone(),
                deadline,
                queue_entry: None,
                queue_selection: None,
            })
            .await?;
            Ok(AgentHandoffCommandResponse {
                success: true,
                chat_id: chat.clone(),
                chat: self.projector.require_chat(chat).await?.0,
            })
        }
        .await;
        let result = match result {
            Ok(response) => Ok(response),
            Err(error) => Err(with_current_execution_control(queue, chat, error, true).await),
        };
        if let Some(reservation) = reservation {
            queue.release_transcript_snapshot(&reservation).await?;
        }
        result
    }

    pub async fn submit_run_with_authority(
        self: &Rc<Self>,
        input: AgentRunCommandRequest,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        self.submit_run_with_profile(input, authority, ScriptTurnProfile::Unattended)
            .await
    }

    pub async fn submit_script_run_locked(
        &self,
        input: AgentRunCommandRequest,
        guard: crate::control_state::ScriptControlCheck,
        deadline: f64,
    ) -> Result<String, garcon_chats::agent_resume_controller::AgentResumeFailure> {
        use garcon_chats::agent_resume_controller::AgentResumeFailureKind;
        let handoff = input.handoff.as_ref().map(|handoff| {
            (
                input.chat_id.clone(),
                handoff.expected_agent_ownership_epoch.clone(),
            )
        });
        let check = guard.clone();
        let authority: AssertAuthority = Rc::new(move || {
            check
                .check()
                .map_err(|_| DomainError::new_validation("Script authority expired"))
        });
        self.submit_run_locked(
            input,
            deadline,
            Some(authority),
            ScriptTurnProfile::Unattended,
            Some(guard),
        )
        .await
        .map(|response| response.accepted.turn_id)
        .map_err(|cause| {
            let mut error = crate::delegated_resume_commands::resume_failure(cause);
            if matches!(
                error.kind,
                AgentResumeFailureKind::DomainOrValidation(ErrorCode::OWNERSHIP_TRANSFER_PENDING)
            ) || handoff.is_some_and(|(chat, epoch)| {
                self.session
                    .support
                    .chats
                    .get_chat(&chat)
                    .is_none_or(|current| current.agent_ownership_epoch != epoch)
            }) {
                error.kind = AgentResumeFailureKind::Unknown;
            }
            error
        })
    }

    pub async fn submit_browser_run(
        self: &Rc<Self>,
        input: AgentRunCommandRequest,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        self.submit_run_with_profile(input, None, ScriptTurnProfile::Interactive)
            .await
    }

    async fn pending_run(
        &self,
        input: &AgentRunCommandRequest,
        handoff: &AgentHandoffRequest,
    ) -> ExecutionOperationResult<Option<AgentHandoffIntent>> {
        let chat = &input.chat_id;
        let request = &input.client_request_id;
        let pending = self.pending_handoff(chat, request)?;
        if let Some(intent) = &pending {
            verify_replay(intent, handoff)?;
            if self
                .session
                .ledger
                .get_record(&command_ledger_key("agent-run", chat, request))
                .await
                .is_none()
            {
                return Err(DomainError::new_ownership_transfer_pending().into());
            }
        }
        Ok(pending)
    }

    async fn submit_run_with_profile(
        self: &Rc<Self>,
        input: AgentRunCommandRequest,
        authority: Option<AssertAuthority>,
        profile: ScriptTurnProfile,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        if let Some(handoff) = &input.handoff
            && self.service.has_pending(&input.chat_id)
        {
            if let Some(check) = &authority {
                check()?;
            }
            self.pending_run(&input, handoff).await?;
        }
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                this.submit_run_locked(input, deadline, authority, profile, None)
                    .await
            })
            .await
    }

    async fn submit_run_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
        authority: Option<AssertAuthority>,
        profile: ScriptTurnProfile,
        script_guard: Option<crate::control_state::ScriptControlCheck>,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        let session = &self.session;
        let Some(handoff) = &input.handoff else {
            if let Some(guard) = script_guard {
                return session
                    .submit_direct_script_run_locked(input, deadline, guard, Box::new(|_| {}))
                    .await;
            }
            return match authority {
                Some(check) => session.submit_cli_run_locked(input, deadline, &check).await,
                None if profile == ScriptTurnProfile::Interactive => {
                    session.submit_browser_run_locked(input, deadline).await
                }
                None => session.submit_direct_run_locked(input, deadline).await,
            };
        };
        let pending = self.pending_run(&input, handoff).await?;
        let chat = &input.chat_id;
        let support = &session.support;
        let browser = profile == ScriptTurnProfile::Interactive;
        let validate_view = || async {
            support
                .assert_current_transcript_view(chat, &input.transcript_view_id)
                .await?;
            assert_question_reply(
                &support.chats,
                &session.transcripts,
                QuestionReplyInput {
                    chat_id: chat,
                    transcript_view_id: &input.transcript_view_id,
                    content: &input.command,
                    expected_agent_id: input.expected_agent_id.as_deref(),
                    expected_epoch: input.expected_agent_ownership_epoch.as_deref(),
                    reply: input.question_reply.as_ref(),
                },
            )
            .await
        };
        if !browser {
            validate_view().await?;
        }
        let request = require_request_id(&input.client_request_id)?;
        let message = require_message_id(&input.client_message_id)?;
        let payload = agent_run_command_payload(&input, message)?;
        if let Some(record) = session
            .ledger
            .get_record(&command_ledger_key("agent-run", chat, request))
            .await
        {
            if record.payload_hash != command_payload_hash(&payload) {
                return Err(idempotency_conflict().into());
            }
            let current = support.chats.get_chat(chat);
            let disposition = agent_handoff_replay_disposition(
                Some(handoff),
                current.as_ref().map(|entry| entry.agent_id.as_str()),
                current
                    .as_ref()
                    .map(|entry| entry.agent_ownership_epoch.as_str()),
                record.status,
                record.status == CommandLedgerStatus::Failed
                    && record
                        .error_code()
                        .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
                    && record.public_terminal_at().is_none(),
            );
            if disposition != AgentHandoffReplayDisposition::Retry {
                if disposition == AgentHandoffReplayDisposition::Continue
                    && record.public_terminal_at().is_none()
                {
                    support.throw_recorded_execution_failure(&record)?;
                }
                let reply = agent_turn_duplicate(record, chat)?;
                return self.project_and_apply_tags(reply, &input, authority).await;
            }
        } else if pending.is_some() {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        if browser {
            validate_view().await?;
        }
        let source = support
            .chats
            .get_chat(chat)
            .ok_or_else(|| validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404))?;
        assert_content(&input.command, input.images.as_deref())?;
        if input
            .expected_agent_ownership_epoch
            .as_ref()
            .is_some_and(|epoch| epoch != &source.agent_ownership_epoch)
        {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Chat ownership changed while selecting execution settings",
                409,
            )
            .into());
        }
        if let Some(expected) = &input.expected_agent_id
            && expected != &source.agent_id
        {
            return Err(validation(
                ErrorCode::EXPECTED_AGENT_MISMATCH,
                format!(
                    "Expected agent {expected}, but chat uses {}",
                    source.agent_id
                ),
                409,
            )
            .into());
        }
        let mut run_dispatch_fence = None;
        let prepared = prepare_agent_handoff_command(
            PrepareHandoffCommand {
                chat_id: chat,
                client_request_id: &input.client_request_id,
                handoff,
                pending_target: pending.map(|intent| intent.target.execution),
                command: Some(&input.command),
                source: &source,
                require_explicit_bypass: browser
                    || input.permission_fallback_policy
                        == Some(PermissionFallbackPolicy::RequireExplicitBypass),
                deadline,
            },
            &self.service,
            self.coordinator.as_ref(),
            |target| {
                assert_attachments_supported(
                    &CatalogCapabilities::new(session.directory.clone(), session.catalog.clone()),
                    AttachmentSupportInput {
                        executor_id: target.executor_id.as_deref(),
                        agent_id: &target.agent_id,
                        model: Some(&target.model),
                        api_provider_id: target.api_provider_id.as_deref(),
                        model_endpoint_id: target.model_endpoint_id.as_deref(),
                        attachments: input.images.as_deref().unwrap_or_default(),
                    },
                )?;
                let check = if browser || script_guard.is_some() {
                    let guarded = self
                        .service
                        .snapshot_handoff(chat, &source, target, request)?;
                    run_dispatch_fence = Some(RunDispatchFence::handoff(
                        guarded.selection,
                        session.live_run_selection(
                            chat.to_string(),
                            request.into(),
                            RunAgentTurnOptions::default(),
                        ),
                    ));
                    authority.clone().or(Some(guarded.authority))
                } else {
                    authority.clone()
                };
                Ok(check.map(|check| {
                    Rc::new(AuthorizedHandoffDecision {
                        check,
                        dispatch: run_dispatch_fence.clone(),
                    }) as Rc<dyn HandoffDecisionGuard>
                }))
            },
        )
        .await?;
        if let Some(check) = &authority {
            check()?;
        }
        let record = session
            .ledger
            .accept(&LedgerAcceptInput {
                command_type: "agent-run".into(),
                chat_id: chat.to_string(),
                client_request_id: request.into(),
                payload,
                turn_id: Some((session.new_id)()),
                entry_id: None,
            })
            .await?;
        let reply = session
            .schedule_accepted_http_run_locked(
                record,
                ScheduleAcceptedHttpRun {
                    content: input.command.clone(),
                    client_message_id: message.into(),
                    options: RunAgentTurnOptions {
                        images: input.images.clone(),
                        transcript_view_id: Some(input.transcript_view_id.clone()),
                        excluded_resend_ordinals: run_exclusions(&input),
                        command_type: Some(TurnCommandType::AgentRun),
                        script_profile: profile,
                        script_control_guard: script_guard,
                        run_dispatch_fence,
                        ..prepared.options
                    },
                    user_message_presentation: input.user_message_presentation.clone(),
                    admission_deadline: Some(deadline),
                    preparation: Some(prepared.preparation),
                    handoff: true,
                },
            )
            .await?;
        self.project_and_apply_tags(reply, &input, authority).await
    }

    async fn project_and_apply_tags(
        &self,
        accepted: AgentTurnAcknowledgement,
        request: &AgentRunCommandRequest,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        let reply = AgentTurnCommandResponse {
            accepted,
            relationships: Default::default(),
            chat: OptionalNullable::some(self.projector.require_chat(&request.chat_id).await?.0),
        };
        Ok(self
            .session
            .apply_post_admission_tags(reply, request, authority)
            .await)
    }
}

struct AuthorizedHandoffDecision {
    check: AssertAuthority,
    dispatch: Option<RunDispatchFence>,
}

#[async_trait(?Send)]
impl HandoffDecisionGuard for AuthorizedHandoffDecision {
    fn cli_authority(&self) -> Option<AssertAuthority> {
        Some(self.check.clone())
    }

    fn bind_target_epoch(&self, epoch: &str) {
        if let Some(guard) = &self.dispatch {
            guard.bind_epoch(epoch);
        }
    }

    async fn decide(
        &self,
        work: DecideHandoffWork<'_>,
    ) -> ExecutionOperationResult<AgentHandoffIntent> {
        (self.check)()?;
        work().await
    }
}

pub(crate) struct PromptlessHandoff<'a> {
    pub support: &'a CommandSupport,
    pub coordinator: &'a Rc<ChatExecutionCoordinator>,
    pub service: &'a Rc<AgentHandoffService>,
    pub chat_id: ChatId,
    pub client_request_id: String,
    pub request: SelectionRequest,
    pub signal: CancellationToken,
    pub deadline: f64,
    pub queue_entry: Option<String>,
    pub queue_selection: Option<Box<SelectionSnapshot>>,
}

pub(crate) async fn commit_promptless_handoff(
    handoff: PromptlessHandoff<'_>,
) -> ExecutionOperationResult<()> {
    let PromptlessHandoff {
        support,
        coordinator,
        service,
        chat_id,
        client_request_id,
        request,
        signal,
        deadline,
        queue_entry,
        queue_selection,
    } = handoff;
    let chat = &chat_id;
    let mut guard = PromptlessHandoffDecision {
        coordinator: coordinator.clone(),
        chat: chat.clone(),
        signal: signal.clone(),
        queue_entry,
        queue_selection,
        authority: None,
    };
    let pending = service.pending_request(chat, &client_request_id)?;
    guard.check(&coordinator.read_chat_execution_control(chat).await?)?;
    if let Some(intent) = pending {
        let handoff = match request {
            SelectionRequest::Switch(handoff) => *handoff,
            SelectionRequest::Fresh(binding) => {
                let key = support.transcripts.capture_chat_key(chat)?;
                let _pin = support
                    .transcripts
                    .probe_existing_pinned(&key)
                    .await?
                    .ok_or_else(DomainError::new_ownership_transfer_pending)?;
                let current = support.chats.get_chat(chat).ok_or_else(|| {
                    validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
                })?;
                let snapshot = support.transcripts.native_activity_state(chat)?;
                if SessionBinding::from_snapshot(snapshot, &current) != Some(binding) {
                    return Err(DomainError::new_ownership_transfer_pending().into());
                }
                fresh_handoff(&current)
            }
        };
        verify_replay(&intent, &handoff)?;
        TranscriptReadSignal::new(&signal).check()?;
        return service.resume_handoff(intent).await;
    }
    let read_signal = Some(TranscriptReadSignal::new(&signal));
    let key = support.transcripts.capture_chat_key(chat)?;
    support.adoption.ensure(&key, read_signal).await?;
    let source = support
        .chats
        .get_chat(chat)
        .ok_or_else(|| validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404))?;
    let (handoff, kind) = match request {
        SelectionRequest::Switch(handoff) => (*handoff, HandoffKind::Switch),
        SelectionRequest::Fresh(binding) => {
            let _pin = support.transcripts.pin_installed(&key)?;
            let snapshot = support.transcripts.native_activity_state(chat)?;
            if SessionBinding::from_snapshot(snapshot, &source) != Some(binding) {
                return Err(validation(
                    ErrorCode::STALE_CHAT_OWNERSHIP,
                    "The session has changed.",
                    409,
                )
                .into());
            }
            (fresh_handoff(&source), HandoffKind::FreshSession)
        }
    };
    let resolve = || {
        service.resolve_selection(
            ResolveHandoffTarget {
                chat: &source,
                handoff: &handoff,
                require_explicit_bypass: matches!(kind, HandoffKind::Switch),
                deadline,
                signal: Some(&signal),
            },
            kind,
        )
    };
    let target = if guard.queue_entry.is_some() {
        let target = retry_after_session_loss(
            resolve,
            Some(SessionLossRetrySignal {
                token: &signal,
                reason: &|| LockAborted.into(),
            }),
        )
        .await?;
        crate::queued_handoffs::assert_pinned_target(&handoff.target, &target)?;
        target
    } else {
        resolve().await?
    };
    if let Some(pinned) = guard.queue_selection.as_deref() {
        let guarded = service.snapshot_handoff(
            chat,
            &source,
            &target,
            pinned
                .request_id
                .as_deref()
                .ok_or(QueuedHandoffSuperseded)?,
        )?;
        if guarded.selection != *pinned {
            return Err(queued_selection_changed());
        }
        guard.authority = Some(guarded.authority);
    } else if guard.queue_entry.is_none() && matches!(kind, HandoffKind::Switch) {
        guard.authority = Some(
            service
                .snapshot_handoff(chat, &source, &target, &client_request_id)?
                .authority,
        );
    }
    let preparation = service.create_preparation(HandoffPreparationInput {
        chat_id: chat.clone(),
        client_request_id,
        handoff,
        source,
        target,
        command: None,
        guard_decision: Some(Rc::new(guard)),
    })?;
    preparation
        .prepare(DirectInputPreparationContext {
            signal: &signal,
            assert_admission_active: &|| TranscriptReadSignal::new(&signal).check(),
        })
        .await
        .map(|_| ())
}

#[derive(Debug, thiserror::Error)]
#[error("The queued handoff is no longer at the head of the queue")]
pub(crate) struct QueuedHandoffSuperseded;

struct PromptlessHandoffDecision {
    coordinator: Rc<ChatExecutionCoordinator>,
    chat: ChatId,
    signal: CancellationToken,
    queue_entry: Option<String>,
    queue_selection: Option<Box<SelectionSnapshot>>,
    authority: Option<AssertAuthority>,
}

impl PromptlessHandoffDecision {
    fn check(&self, control: &StoredChatExecutionControlState) -> ExecutionOperationResult<()> {
        if self.signal.is_cancelled() {
            return Err(LockAborted.into());
        }
        let Some(id) = &self.queue_entry else {
            return Ok(assert_direct_handoff_idle(
                control,
                false,
                self.coordinator.managed_observer().as_deref(),
                &self.chat,
            )?);
        };
        let entry = next_queued_turn(control)
            .filter(|entry| &entry.id == id)
            .ok_or(QueuedHandoffSuperseded)?;
        check_queue_selection(
            entry.kind,
            entry
                .owner
                .as_ref()
                .and_then(|owner| owner.selection.as_deref()),
            self.queue_selection.as_deref(),
            entry
                .submission
                .as_ref()
                .filter(|submission| submission.script_profile == ScriptTurnProfile::Interactive)
                .map(|submission| submission.client_message_id.as_str()),
        )
    }
}

fn check_queue_selection(
    kind: QueueEntryKind,
    stored: Option<&QueueSelection>,
    dispatch: Option<&SelectionSnapshot>,
    request: Option<&str>,
) -> ExecutionOperationResult<()> {
    match (stored, dispatch) {
        (None, None) if request.is_none() || kind == QueueEntryKind::Steer => return Ok(()),
        (Some(pin), Some(actual)) if pin.committed_epoch.borrow().is_none() => {
            let mut expected = pin.snapshot.clone();
            if !pin.durable_source {
                expected
                    .agent_ownership_epoch
                    .clone_from(&actual.agent_ownership_epoch);
            }
            if request.is_some() && &expected == actual && actual.request_id.as_deref() == request {
                return Ok(());
            }
        }
        _ => {}
    }
    Err(queued_selection_changed())
}

fn queued_selection_changed() -> Box<dyn std::error::Error> {
    validation(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "The queued handoff no longer matches its queued selection.",
        409,
    )
    .into()
}

#[async_trait(?Send)]
impl HandoffDecisionGuard for PromptlessHandoffDecision {
    fn cli_authority(&self) -> Option<AssertAuthority> {
        self.authority.clone()
    }

    async fn decide(
        &self,
        work: DecideHandoffWork<'_>,
    ) -> ExecutionOperationResult<AgentHandoffIntent> {
        self.coordinator
            .with_chat_execution_control(&self.chat, |control| {
                async move {
                    self.check(&control)?;
                    work().await
                }
                .boxed_local()
            })
            .await
    }
}

fn agent_turn_duplicate(
    record: CommandLedgerRecord,
    chat_id: &ChatId,
) -> ExecutionOperationResult<AgentTurnAcknowledgement> {
    let turn_id = record
        .turn_id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| format!("Agent turn command {} has no turnId", record.key))?;
    Ok(AgentTurnAcknowledgement {
        success: true,
        command_type: record.command_type,
        client_request_id: record.client_request_id,
        chat_id: chat_id.clone(),
        turn_id,
        accepted_at: record.accepted_at,
        status: CommandStatus::Duplicate,
        tag_mutation: None,
    })
}

#[cfg(test)]
mod tests {
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        chat_id::parse_chat_id, chat_modes::PermissionMode, preambles::ChatPreambleSelection,
    };
    use serde_json::json;

    use super::*;
    use crate::selection_snapshot::SelectionDestination;
    use QueueEntryKind::{Steer, Turn};

    fn saved_chat() -> ChatRegistryEntry {
        NewChatRegistryEntry::new(
            parse_chat_id(&json!("1783725900000000")).unwrap(),
            "synthetic".into(),
            "synthetic-model".into(),
            "/project".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        )
        .entry
    }

    #[test]
    fn queue_dispatch_only_allows_epoch_rotation_after_a_pinned_predecessor() {
        let destination = crate::selection_snapshot::from_chat(&saved_chat(), None);
        let mut target = destination.clone();
        target.agent_id = "next".into();
        target.permission_mode = PermissionMode::BypassPermissions;
        let mut actual = SelectionSnapshot {
            chat_id: "1783725900000000".into(),
            request_id: Some("message".into()),
            agent_ownership_epoch: "first".into(),
            source: destination,
            target,
        };
        let mut pin = QueueSelection {
            snapshot: actual.clone(),
            durable_source: true,
            committed_epoch: Default::default(),
        };
        let check = |pin: &QueueSelection, value: &SelectionSnapshot| {
            check_queue_selection(Turn, Some(pin), Some(value), Some("message"))
        };
        assert!(check_queue_selection(Steer, None, None, Some("message")).is_ok());
        assert!(check_queue_selection(Turn, None, None, None).is_ok());
        assert!(check_queue_selection(Turn, None, None, Some("message")).is_err());
        assert!(check(&pin, &actual).is_ok());
        assert!(check_queue_selection(Turn, Some(&pin), None, Some("message")).is_err());
        assert!(check_queue_selection(Turn, Some(&pin), Some(&actual), Some("other")).is_err());
        actual.agent_ownership_epoch = "second".into();
        assert!(check(&pin, &actual).is_err());
        pin.durable_source = false;
        assert!(check(&pin, &actual).is_ok());
        let mut drift = actual.clone();
        drift.source.project_path = "/other".into();
        assert!(check(&pin, &drift).is_err());
        drift = actual.clone();
        drift.target.provider_revision = Some(2);
        assert!(check(&pin, &drift).is_err());
        *pin.committed_epoch.borrow_mut() = Some("second".into());
        assert!(check(&pin, &actual).is_err());
    }

    #[test]
    fn a_widening_queue_switch_dispatches_on_its_stored_selection_without_a_proof() {
        let saved = crate::selection_snapshot::from_chat(&saved_chat(), None);
        assert_eq!(saved.permission_mode, PermissionMode::Default);
        for target in [
            SelectionDestination {
                permission_mode: PermissionMode::ManualBypass,
                ..saved.clone()
            },
            SelectionDestination {
                agent_id: "other".into(),
                executor_id: "remote".into(),
                project_path: "/other".into(),
                permission_mode: PermissionMode::BypassPermissions,
                ..saved.clone()
            },
        ] {
            let actual = SelectionSnapshot {
                chat_id: "1783725900000000".into(),
                request_id: Some("message".into()),
                agent_ownership_epoch: "first".into(),
                source: saved.clone(),
                target,
            };
            let pin = QueueSelection {
                snapshot: actual.clone(),
                durable_source: true,
                committed_epoch: Default::default(),
            };
            assert!(
                check_queue_selection(Turn, Some(&pin), Some(&actual), Some("message")).is_ok()
            );
            let mut rerouted = actual.clone();
            rerouted.target.model_endpoint_id = Some("endpoint".into());
            assert!(
                check_queue_selection(Turn, Some(&pin), Some(&rerouted), Some("message")).is_err()
            );
        }
    }

    #[test]
    fn fresh_session_preserves_null_and_named_routing_overrides() {
        let mut source = saved_chat();
        let native = fresh_handoff(&source).target;
        assert!(native.api_provider_id.is_null());
        assert!(native.model_endpoint_id.is_null());

        source.api_provider_id = NonEmptyTrimmedString::new(" profile-A ");
        source.model_endpoint_id = NonEmptyTrimmedString::new(" endpoint-B ");
        let named = fresh_handoff(&source).target;
        assert_eq!(named.api_provider_id.as_deref(), Some("profile-A"));
        assert_eq!(named.model_endpoint_id.as_deref(), Some("endpoint-B"));
    }
}
