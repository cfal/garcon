//! Existing-chat input admission. Handoff, deletion, permission decisions,
//! stop, compaction, and project-path changes are not yet exported here.

use std::{error::Error, rc::Rc};

use garcon_base::{
    domain_error::{DomainError, as_domain_error},
    errors::{DiagnosticError, ErrorMetadata},
};
use garcon_chats::{
    chat_tag_mutation_service::{ChatBoardDomainError, ChatTagMutationService},
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    async_user_questions::async_question_reply_text,
    chat_command_contracts::{
        AgentRunCommandRequest, AgentTurnAcknowledgement, AgentTurnCommandResponse, CommandStatus,
        PermissionFallbackPolicy,
    },
    chat_modes::PermissionMode,
    chat_tag_mutations::{
        ApplyChatTagDeltaRequest, CHAT_TAG_ERROR_CODES, ChatTagSaveFailedCode,
        ChatTagSaveUnknownCode, CommandTagMutationOutcome,
    },
    chat_types::ChatMessage,
    error_codes::ErrorCode,
    execution_defaults::{is_permission_mode_supported, is_thinking_mode_supported},
};
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_ledger::{contracts::LedgerRowData, store::TranscriptLedgerStore};

use crate::{
    agent_run_command_input::{agent_run_command_payload, run_exclusions, run_options_for_command},
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{
        CommandLedger, CommandLedgerRecord, CommandLedgerStatus, LedgerAcceptInput,
        LedgerAcceptResult, PRE_SCHEDULE_FAILURE_ERROR_CODE, command_ledger_key,
        command_payload_hash,
    },
    command_support::{
        CommandSupport, assert_content, require_message_id, require_request_id, validation,
    },
    command_validation_error::CommandValidationError,
    control_state::StoredChatExecutionControlState,
    directory::AgentDirectory,
    session_types::RunAgentTurnOptions,
    turn_identity::TurnCommandType,
    types::{
        AcceptedDirectInput, AcceptedExecutionCommand, ChatExecutionCommands,
        DirectInputScheduleOutcome, ExecutionOperationResult,
    },
};

#[derive(Debug, thiserror::Error)]
#[error("{validation}")]
pub struct CommandExecutionControlError {
    #[source]
    pub validation: CommandValidationError,
    pub control: Box<StoredChatExecutionControlState>,
}

impl DiagnosticError for CommandExecutionControlError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "CommandExecutionControlError",
            code: Some(self.validation.code.as_str()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Handoff input must go through the handoff command path")]
pub struct RunRequiresHandoff;

pub struct SessionCommands {
    pub support: CommandSupport,
    pub queue: Rc<dyn ChatExecutionCommands>,
    pub ledger: Rc<CommandLedger>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<crate::catalog_service::AgentCatalogService>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub tags: Rc<ChatTagMutationService>,
    pub new_id: Rc<dyn Fn() -> String>,
}

impl SessionCommands {
    /// Admits only direct requests. The caller must route handoff requests
    /// separately; this method does not silently downgrade them to a run.
    pub async fn submit_direct_run(
        self: &Rc<Self>,
        input: AgentRunCommandRequest,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        if input.handoff.is_some() {
            return Err(RunRequiresHandoff.into());
        }
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                owner.submit_direct_run_locked(input, deadline).await
            })
            .await
    }

    async fn submit_direct_run_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        let chat_id = input.chat_id.as_str();
        self.support
            .assert_current_transcript_view(chat_id, &input.transcript_view_id)
            .await?;
        self.assert_question_reply(&input)?;
        let request = require_request_id(&input.client_request_id)?;
        let message = require_message_id(&input.client_message_id)?;
        let payload = agent_run_command_payload(&input, message)?;
        let existing = self
            .ledger
            .get_record(&command_ledger_key("agent-run", chat_id, request))
            .await;
        let response = if let Some(record) = replay_direct(existing, &payload)? {
            self.schedule(record, true, &input, message, deadline)
                .await?
        } else {
            self.assert_run_selection(&input)?;
            let accepted = self
                .ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-run".into(),
                    chat_id: chat_id.into(),
                    client_request_id: request.into(),
                    payload,
                    turn_id: Some((self.new_id)()),
                    entry_id: None,
                })
                .await?;
            let (record, duplicate) = match accepted {
                LedgerAcceptResult::Accepted { record } => (record, false),
                LedgerAcceptResult::Duplicate { record } => (record, true),
                LedgerAcceptResult::Conflict { .. } => return Err(idempotency_conflict().into()),
            };
            self.schedule(record, duplicate, &input, message, deadline)
                .await?
        };
        Ok(self.apply_post_admission_tags(response, &input).await)
    }

    async fn schedule(
        &self,
        record: CommandLedgerRecord,
        mut duplicate: bool,
        input: &AgentRunCommandRequest,
        message: &str,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        let turn = record
            .turn_id
            .clone()
            .filter(|turn| !turn.is_empty())
            .ok_or_else(|| format!("Agent turn command {} has no turnId", record.key))?;
        let chat = input.chat_id.as_str();
        if !duplicate || record.status == CommandLedgerStatus::Accepted {
            let options = RunAgentTurnOptions {
                images: input.images.clone(),
                client_request_id: Some(record.client_request_id.clone()),
                client_message_id: Some(message.into()),
                transcript_view_id: Some(input.transcript_view_id.clone()),
                excluded_resend_ordinals: run_exclusions(input),
                turn_id: Some(turn.clone()),
                command_type: Some(TurnCommandType::AgentRun),
                ..run_options_for_command(input)
            };
            let scheduled = self
                .queue
                .schedule_direct_input(AcceptedDirectInput {
                    command: AcceptedExecutionCommand {
                        key: record.key,
                        chat_id: chat.into(),
                        client_request_id: record.client_request_id.clone(),
                        turn_id: Some(turn.clone()),
                        entry_id: None,
                    },
                    content: input.command.clone(),
                    options,
                    user_message_presentation: input.user_message_presentation.clone(),
                    settlement: Rc::new(ChatCommandSettlement::new(self.ledger.clone())),
                    admission_deadline: Some(deadline),
                    dispatch: None,
                    preparation: None,
                })
                .await;
            match scheduled {
                Ok(outcome) => duplicate |= outcome == DirectInputScheduleOutcome::Duplicate,
                Err(error) => {
                    return Err(
                        with_current_execution_control(self.queue.as_ref(), chat, error).await,
                    );
                }
            }
        }
        Ok(AgentTurnCommandResponse {
            accepted: AgentTurnAcknowledgement {
                success: true,
                command_type: record.command_type,
                client_request_id: record.client_request_id,
                chat_id: input.chat_id.clone(),
                turn_id: turn,
                accepted_at: record.accepted_at,
                status: if duplicate {
                    CommandStatus::Duplicate
                } else {
                    CommandStatus::Accepted
                },
                tag_mutation: None,
            },
            relationships: Default::default(),
            chat: OptionalNullable::ABSENT,
        })
    }

    fn assert_run_selection(&self, input: &AgentRunCommandRequest) -> ExecutionOperationResult<()> {
        let chat = self
            .support
            .chats
            .get_chat(input.chat_id.as_str())
            .ok_or_else(|| validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404))?;
        assert_content(&input.command, input.images.as_deref())?;
        if input
            .expected_agent_ownership_epoch
            .as_ref()
            .is_some_and(|expected| expected != &chat.agent_ownership_epoch)
        {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Chat ownership changed while selecting execution settings",
                409,
            )
            .into());
        }
        if let Some(expected) = &input.expected_agent_id
            && expected != &chat.agent_id
        {
            return Err(validation(
                ErrorCode::EXPECTED_AGENT_MISMATCH,
                format!("Expected agent {expected}, but chat uses {}", chat.agent_id),
                409,
            )
            .into());
        }
        let effective_model = input.model.as_deref().unwrap_or(&chat.model);
        if input.model.as_deref().is_none_or(str::is_empty) && chat.model.is_empty() {
            return Err(validation(
                ErrorCode::INCOMPLETE_EXECUTION_CONFIG,
                "The chat has no model and this turn did not provide one",
                422,
            )
            .into());
        }
        assert_attachments_supported(
            &CatalogCapabilities::new(self.directory.clone(), self.catalog.clone()),
            AttachmentSupportInput {
                model: Some(effective_model),
                api_provider_id: requested(
                    &input.routing.api_provider_id,
                    chat.api_provider_id.as_deref(),
                ),
                model_endpoint_id: requested(
                    &input.routing.model_endpoint_id,
                    chat.model_endpoint_id.as_deref(),
                ),
                ..AttachmentSupportInput::from_chat(
                    &chat,
                    input.images.as_deref().unwrap_or_default(),
                )
            },
        )?;
        if input.permission_fallback_policy == Some(PermissionFallbackPolicy::RequireExplicitBypass)
            && input.permission_mode.is_none()
            && matches!(
                chat.permission_mode,
                PermissionMode::ManualBypass | PermissionMode::BypassPermissions
            )
        {
            return Err(validation(
                ErrorCode::EXPLICIT_BYPASS_REQUIRED,
                format!(
                    "Persisted permission mode {} requires an explicit override",
                    chat.permission_mode.as_str()
                ),
                422,
            )
            .into());
        }
        if input
            .agent_settings
            .as_ref()
            .is_some_and(|settings| settings.owner_id != chat.agent_id)
        {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                format!("agentSettings must be owned by {}", chat.agent_id),
                400,
            )
            .into());
        }
        if input
            .agent_settings
            .as_ref()
            .or_else(|| chat.agent_settings_by_id.get(&chat.agent_id))
            .is_none_or(|settings| settings.owner_id != chat.agent_id)
        {
            return Err(validation(
                ErrorCode::INCOMPLETE_EXECUTION_CONFIG,
                format!("The chat has no valid settings for agent {}", chat.agent_id),
                422,
            )
            .into());
        }
        self.assert_execution_modes(&chat, input)
    }

    fn assert_execution_modes(
        &self,
        chat: &ChatRegistryEntry,
        input: &AgentRunCommandRequest,
    ) -> ExecutionOperationResult<()> {
        if input.permission_mode.is_none() && input.thinking_mode.is_none() {
            return Ok(());
        }
        let agent = &chat.agent_id;
        let integration = self
            .directory
            .get(agent, chat.executor_id.as_deref())
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::UNSUPPORTED_AGENT,
                    format!("Unsupported agent: {agent}"),
                    422,
                    false,
                )
            })?;
        let descriptor = &integration.descriptor;
        if let Some(mode) = input.permission_mode
            && !is_permission_mode_supported(mode, &descriptor.supported_permission_modes)
        {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                format!(
                    "Permission mode {} is not supported by {agent}",
                    mode.as_str()
                ),
                422,
                false,
            )
            .into());
        }
        if let Some(mode) = input.thinking_mode
            && !is_thinking_mode_supported(mode, &descriptor.supported_thinking_modes)
        {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                format!(
                    "Thinking mode {} is not supported by {agent}",
                    mode.as_str()
                ),
                422,
                false,
            )
            .into());
        }
        Ok(())
    }

    fn assert_question_reply(
        &self,
        input: &AgentRunCommandRequest,
    ) -> ExecutionOperationResult<()> {
        let Some(reply) = input.question_reply.as_ref() else {
            return Ok(());
        };
        let chat_id = input.chat_id.as_str();
        if self.support.chats.get_chat(chat_id).is_none_or(|chat| {
            input.expected_agent_id.as_ref() != Some(&chat.agent_id)
                || input.expected_agent_ownership_epoch.as_ref()
                    != Some(&chat.agent_ownership_epoch)
        }) {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The question belongs to a previous chat owner",
                409,
            )
            .into());
        }
        let invalid_source = || {
            validation(
                ErrorCode::VALIDATION_FAILED,
                "The question source or reply text is invalid",
                400,
            )
        };
        let view = self.transcripts.current_view(chat_id)?;
        let (Some(source), Some(view)) = (reply.source.as_ref(), view) else {
            return Err(invalid_source().into());
        };
        if source.chat_id != chat_id
            || source.transcript_view_id != input.transcript_view_id
            || view.view_id.as_str() != source.transcript_view_id
            || source.ordinal < view.content_start_ordinal
            || source.ordinal > self.transcripts.high_watermark(chat_id)?.ordinal
            || input.command != async_question_reply_text(reply)
        {
            return Err(invalid_source().into());
        }
        let rows = self.transcripts.replay_rows(
            chat_id,
            &view.view_id,
            source.ordinal.saturating_sub(1),
            source.ordinal,
            1,
        )?;
        if let Some(LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(message),
        }) = rows.first().map(|row| &row.data)
            && let Some(questions) = &message.questions
            && questions
                .questions
                .iter()
                .find(|question| question.id == reply.question_id)
                .is_some_and(|question| question.prompt == reply.question)
        {
            return Ok(());
        }
        Err(validation(
            ErrorCode::VALIDATION_FAILED,
            "The source does not contain this question",
            400,
        )
        .into())
    }

    async fn apply_post_admission_tags(
        &self,
        mut response: AgentTurnCommandResponse,
        input: &AgentRunCommandRequest,
    ) -> AgentTurnCommandResponse {
        let Some(tags) = input.tags_to_add.as_ref().filter(|tags| !tags.is_empty()) else {
            return response;
        };
        let outcome = self
            .tags
            .apply_delta_while_chat_locked(ApplyChatTagDeltaRequest {
                chat_id: input.chat_id.to_string(),
                add_tags: Some(tags.clone()),
                remove_tags: None,
            })
            .await;
        response.accepted.tag_mutation = Some(match outcome {
            Ok(outcome) => CommandTagMutationOutcome::Applied {
                added_tags: outcome.added_tags,
            },
            Err(error)
                if error
                    .downcast_ref::<ChatBoardDomainError>()
                    .is_some_and(|error| error.code == CHAT_TAG_ERROR_CODES.save_unknown) =>
            {
                CommandTagMutationOutcome::Unknown {
                    error_code: ChatTagSaveUnknownCode::ChatTagSaveUnknown,
                    recovery_required: true,
                }
            }
            Err(_) => CommandTagMutationOutcome::NotApplied {
                error_code: ChatTagSaveFailedCode::ChatTagSaveFailed,
                retryable: true,
            },
        });
        response
    }
}

fn requested<'a>(input: &'a OptionalNullable<String>, stored: Option<&'a str>) -> Option<&'a str> {
    if input.is_absent() {
        stored
    } else {
        input.as_deref()
    }
}

fn idempotency_conflict() -> CommandValidationError {
    validation(
        ErrorCode::IDEMPOTENCY_CONFLICT,
        "clientRequestId was reused with different payload",
        409,
    )
}

fn replay_direct(
    existing: Option<CommandLedgerRecord>,
    payload: &Opaque,
) -> ExecutionOperationResult<Option<CommandLedgerRecord>> {
    let Some(record) = existing else {
        return Ok(None);
    };
    if record.payload_hash != command_payload_hash(payload) {
        return Err(idempotency_conflict().into());
    }
    if record.public_terminal_at().is_none() {
        if record.status == CommandLedgerStatus::Failed
            && record
                .error_code()
                .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
        {
            return Ok(None);
        }
        if matches!(
            record.status,
            CommandLedgerStatus::Failed | CommandLedgerStatus::Rejected
        ) {
            let code = match record.error_code().map(String::as_str) {
                Some("PREAMBLE_SLASH_COMMAND_BLOCKED") => {
                    Some(ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED)
                }
                Some("PREAMBLE_SELECTION_COMPOSITION_INVALID") => {
                    Some(ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID)
                }
                _ => None,
            };
            let message = record
                .error()
                .map_or("The previous execution did not complete", String::as_str);
            return Err(validation(
                code.unwrap_or(ErrorCode::INTERNAL_ERROR),
                message,
                if code.is_some() { 422 } else { 409 },
            )
            .into());
        }
    }
    Ok(Some(record))
}

async fn with_current_execution_control(
    queue: &dyn ChatExecutionCommands,
    chat: &str,
    error: Box<dyn Error>,
) -> Box<dyn Error> {
    if let Some(domain) = as_domain_error(&*error)
        && domain.code == ErrorCode::SESSION_BUSY
        && let Ok(control) = queue.read_chat_execution_control(chat).await
    {
        return Box::new(CommandExecutionControlError {
            validation: CommandValidationError::new(
                domain.code,
                &domain.message,
                domain.status,
                domain.retryable,
            ),
            control: Box::new(control),
        });
    }
    error
}
