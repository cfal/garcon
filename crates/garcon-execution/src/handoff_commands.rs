//! Admission for owner changes, with or without a new turn.

use std::rc::Rc;

use async_trait::async_trait;
use futures::FutureExt;
use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_ownership_journal_format::AgentHandoffIntent, registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::{
        AgentHandoffCommandRequest, AgentHandoffCommandResponse, AgentRunCommandRequest,
        AgentTurnAcknowledgement, AgentTurnCommandResponse, CommandStatus,
        PermissionFallbackPolicy,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
};
use garcon_js::OptionalNullable;
use garcon_ledger::store::TranscriptReadSignal;
use tokio_util::sync::CancellationToken;

use crate::{
    agent_handoff_command::{
        AgentHandoffReplayDisposition, PrepareHandoffCommand, agent_handoff_replay_disposition,
        assert_agent_handoff_idle, prepare_agent_handoff_command,
    },
    agent_handoff_service::{
        AgentHandoffService, DecideHandoffWork, HandoffDecisionGuard, HandoffPreparationInput,
    },
    agent_handoff_target::ResolveHandoffTarget,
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
    control_state::{StoredChatExecutionControlState, next_queued_turn},
    session_commands::{ScheduleAcceptedHttpRun, SessionCommands, with_current_execution_control},
    session_types::RunAgentTurnOptions,
    turn_identity::TurnCommandType,
    types::{ChatExecutionCommands, DirectInputPreparationContext, ExecutionOperationResult},
};

pub struct HandoffCommands {
    pub session: Rc<SessionCommands>,
    pub coordinator: Rc<ChatExecutionCoordinator>,
    pub service: Rc<AgentHandoffService>,
    pub projector: Rc<CommandChatProjection>,
}

impl HandoffCommands {
    pub async fn submit_selection(
        self: &Rc<Self>,
        input: AgentHandoffCommandRequest,
        signal: CancellationToken,
    ) -> ExecutionOperationResult<AgentHandoffCommandResponse> {
        require_request_id(&input.client_request_id)?;
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                this.submit_selection_locked(input, signal, deadline).await
            })
            .await
    }

    async fn submit_selection_locked(
        &self,
        input: AgentHandoffCommandRequest,
        signal: CancellationToken,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentHandoffCommandResponse> {
        let chat = &input.chat_id.clone();
        let queue = self.coordinator.as_ref();
        let check = || TranscriptReadSignal::new(&signal).check();
        let mut reservation = None;
        let result = async {
            check()?;
            let source = self.session.support.chats.get_chat(chat).ok_or_else(|| {
                validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
            })?;
            reservation = Some(queue.reserve_transcript_snapshot(chat)?);
            commit_promptless_handoff(PromptlessHandoff {
                support: &self.session.support,
                coordinator: &self.coordinator,
                service: &self.service,
                input,
                source,
                signal: signal.clone(),
                deadline,
                queue_entry: None,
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

    pub async fn submit_run(
        self: &Rc<Self>,
        input: AgentRunCommandRequest,
        raw_command: Option<String>,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                this.submit_run_locked(input, raw_command, deadline).await
            })
            .await
    }

    async fn submit_run_locked(
        &self,
        input: AgentRunCommandRequest,
        raw_command: Option<String>,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        let session = &self.session;
        let Some(handoff) = &input.handoff else {
            return session
                .submit_direct_run_locked(input, raw_command, deadline)
                .await;
        };
        let chat = &input.chat_id;
        let support = &session.support;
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
        .await?;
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
                return self.project_and_apply_tags(reply, &input).await;
            }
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
        let prepared = prepare_agent_handoff_command(
            PrepareHandoffCommand {
                chat_id: chat,
                client_request_id: &input.client_request_id,
                handoff,
                command: Some(&input.command),
                source: &source,
                require_explicit_bypass: input.permission_fallback_policy
                    == Some(PermissionFallbackPolicy::RequireExplicitBypass),
                deadline,
            },
            &self.service,
            session.queue.as_ref(),
        )
        .await?;
        let target = &prepared.target;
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
                        raw_command,
                        images: input.images.clone(),
                        transcript_view_id: Some(input.transcript_view_id.clone()),
                        excluded_resend_ordinals: run_exclusions(&input),
                        command_type: Some(TurnCommandType::AgentRun),
                        ..prepared.options
                    },
                    user_message_presentation: input.user_message_presentation.clone(),
                    admission_deadline: Some(deadline),
                    preparation: Some(prepared.preparation),
                    handoff: true,
                },
            )
            .await?;
        self.project_and_apply_tags(reply, &input).await
    }

    async fn project_and_apply_tags(
        &self,
        accepted: AgentTurnAcknowledgement,
        request: &AgentRunCommandRequest,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        let reply = AgentTurnCommandResponse {
            accepted,
            relationships: Default::default(),
            chat: OptionalNullable::some(self.projector.require_chat(&request.chat_id).await?.0),
        };
        Ok(self.session.apply_post_admission_tags(reply, request).await)
    }
}

pub(crate) struct PromptlessHandoff<'a> {
    pub support: &'a CommandSupport,
    pub coordinator: &'a Rc<ChatExecutionCoordinator>,
    pub service: &'a Rc<AgentHandoffService>,
    pub input: AgentHandoffCommandRequest,
    pub source: ChatRegistryEntry,
    pub signal: CancellationToken,
    pub deadline: f64,
    pub queue_entry: Option<String>,
}

pub(crate) async fn commit_promptless_handoff(
    handoff: PromptlessHandoff<'_>,
) -> ExecutionOperationResult<()> {
    let PromptlessHandoff {
        support,
        coordinator,
        service,
        input,
        source,
        signal,
        deadline,
        queue_entry,
    } = handoff;
    let chat = &input.chat_id;
    let guard = Rc::new(PromptlessHandoffDecision {
        coordinator: coordinator.clone(),
        chat: chat.clone(),
        signal: signal.clone(),
        queue_entry,
    });
    guard.check(&coordinator.read_chat_execution_control(chat).await?)?;
    let read_signal = Some(TranscriptReadSignal::new(&signal));
    let key = support.transcripts.capture_chat_key(chat)?;
    support.adoption.ensure(&key, read_signal).await?;
    let target = service
        .resolve_target(ResolveHandoffTarget {
            chat: &source,
            handoff: &input.handoff,
            require_explicit_bypass: false,
            deadline,
            signal: Some(&signal),
        })
        .await?;
    if guard.queue_entry.is_some() && target.project_path != input.handoff.target.project_path {
        return Err(validation(
            ErrorCode::PROJECT_UNAVAILABLE,
            "The queued handoff folder resolves to a different location. Remove the queued message and choose its folder again.",
            409,
        ).into());
    }
    if guard.queue_entry.is_some()
        && crate::queued_handoffs::pinned_settings_differ(
            &input.handoff.target,
            &crate::queued_handoffs::pinned_target(target.clone()),
        )
    {
        return Err(validation(
            ErrorCode::INCOMPLETE_EXECUTION_CONFIG,
            "The queued handoff's pinned execution settings no longer resolve. Remove the queued message and choose its settings again.",
            409,
        ).into());
    }
    let preparation = service.create_preparation(HandoffPreparationInput {
        chat_id: chat.to_string(),
        client_request_id: input.client_request_id,
        handoff: input.handoff,
        source,
        target,
        command: None,
        guard_decision: Some(guard),
    })?;
    preparation
        .prepare(DirectInputPreparationContext {
            signal: &signal,
            assert_admission_active: &|| TranscriptReadSignal::new(&signal).check(),
        })
        .await
}

#[derive(Debug, thiserror::Error)]
#[error("The queued handoff is no longer at the head of the queue")]
pub(crate) struct QueuedHandoffSuperseded;

struct PromptlessHandoffDecision {
    coordinator: Rc<ChatExecutionCoordinator>,
    chat: ChatId,
    signal: CancellationToken,
    queue_entry: Option<String>,
}

impl PromptlessHandoffDecision {
    fn check(&self, control: &StoredChatExecutionControlState) -> ExecutionOperationResult<()> {
        if self.signal.is_cancelled() {
            return Err(LockAborted.into());
        }
        match &self.queue_entry {
            Some(id) if next_queued_turn(control).is_none_or(|entry| &entry.id != id) => {
                Err(QueuedHandoffSuperseded.into())
            }
            Some(_) => Ok(()),
            None => Ok(assert_agent_handoff_idle(control, false)?),
        }
    }
}

#[async_trait(?Send)]
impl HandoffDecisionGuard for PromptlessHandoffDecision {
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
