mod compact;
mod delete;
mod permission;
mod project_path;
pub(crate) mod run_dispatch;
mod stop;

pub use delete::DeleteChatCommandResponse;
pub use permission::PermissionCommandRouter;
pub use run_dispatch::RunDispatchFence;
pub use stop::StopCommandResponse;

use std::{error::Error, rc::Rc};

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_chats::{
    chat_tag_mutation_service::ChatTagMutationService, registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::{
        AgentRunCommandRequest, AgentTurnAcknowledgement, AgentTurnCommandResponse, CommandStatus,
        PermissionFallbackPolicy,
    },
    chat_id::ChatId,
    chat_modes::ThinkingMode,
    chat_tag_mutations::{
        ApplyChatTagDeltaRequest, CHAT_TAG_ERROR_CODES, ChatTagSaveFailedCode,
        ChatTagSaveUnknownCode, CommandTagMutationOutcome,
    },
    error_codes::ErrorCode,
    execution_defaults::{is_permission_mode_supported, is_thinking_mode_supported},
    permission_review::PermissionDestination,
    user_message_presentation::UserMessagePresentation,
};
use garcon_interface::domain_error::{AssertAuthority, DomainError, as_domain_error};
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_ledger::store::TranscriptLedgerStore;
use garcon_stores::{
    api_providers::endpoint_resolver::ApiProviderEndpointResolver,
    chat_boards::errors::ChatBoardDomainError,
};

use crate::{
    agent_run_command_input::{
        agent_run_command_payload, attributed_run_payload, run_exclusions, run_options_for_command,
    },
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
        CommandSupport, QuestionReplyInput, accepted_record, assert_content, assert_question_reply,
        assert_receipt_payload, require_message_id, require_request_id, validation,
    },
    command_validation_error::CommandValidationError,
    control_state::StoredChatExecutionControlState,
    runtime_router::session_lifecycle::OwnershipTransferPending,
    session_types::RunAgentTurnOptions,
    turn_identity::TurnCommandType,
    types::{
        AcceptedDirectInput, AcceptedExecutionCommand, ChatExecutionCommands,
        DirectInputPreparation, DirectInputScheduleOutcome, ExecutionOperationResult,
    },
    workflow_control::{WorkflowControlCheck, WorkflowControlIdentity, WorkflowControlTarget},
};
use garcon_remote_client::directory::AgentDirectory;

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
pub(crate) struct RunRequiresHandoff;

pub struct ScheduleAcceptedHttpRun {
    pub content: String,
    pub client_message_id: String,
    pub options: RunAgentTurnOptions,
    pub user_message_presentation: Option<UserMessagePresentation>,
    pub admission_deadline: Option<f64>,
    pub preparation: Option<Rc<dyn DirectInputPreparation>>,
    pub handoff: bool,
}

pub type ChatDeletionGuard = dyn Fn(&str) -> Result<(), DomainError>;

enum DirectRunOrigin<'a> {
    Interactive,
    Cli(&'a AssertAuthority),
    Unattended,
    ScheduledWorkflow(WorkflowControlCheck),
    Workflow(
        (&'a WorkflowControlIdentity, &'a WorkflowControlTarget),
        WorkflowControlCheck,
    ),
    Script(
        crate::control_state::ScriptControlCheck,
        Box<dyn FnOnce(&str) + 'a>,
    ),
}

pub struct SessionCommands {
    pub support: CommandSupport,
    pub queue: Rc<dyn ChatExecutionCommands>,
    pub ledger: Rc<CommandLedger>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<crate::catalog_service::AgentCatalogService>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub tags: Rc<ChatTagMutationService>,
    pub new_id: Rc<dyn Fn() -> String>,
    pub ownership_transfer_pending: Rc<OwnershipTransferPending>,
    pub deletion_guard: Rc<ChatDeletionGuard>,
}

impl SessionCommands {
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

    pub async fn submit_direct_run_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        self.submit_direct_run_locked_with(input, deadline, DirectRunOrigin::Unattended)
            .await
    }

    pub async fn submit_browser_run_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        self.submit_direct_run_locked_with(input, deadline, DirectRunOrigin::Interactive)
            .await
    }

    pub async fn submit_cli_run_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
        authority: &AssertAuthority,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        authority()?;
        self.submit_direct_run_locked_with(input, deadline, DirectRunOrigin::Cli(authority))
            .await
    }

    pub(crate) async fn submit_workflow_resume_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
        workflow: (&WorkflowControlIdentity, &WorkflowControlTarget),
        guard: WorkflowControlCheck,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        self.submit_direct_run_locked_with(
            input,
            deadline,
            DirectRunOrigin::Workflow(workflow, guard),
        )
        .await
    }

    pub(crate) async fn submit_scheduled_workflow_prompt_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
        guard: WorkflowControlCheck,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        self.submit_direct_run_locked_with(
            input,
            deadline,
            DirectRunOrigin::ScheduledWorkflow(guard),
        )
        .await
    }

    pub(crate) async fn submit_direct_script_run_locked(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
        guard: crate::control_state::ScriptControlCheck,
        before_dispatch: Box<dyn FnOnce(&str) + '_>,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        self.submit_direct_run_locked_with(
            input,
            deadline,
            DirectRunOrigin::Script(guard, before_dispatch),
        )
        .await
    }

    async fn submit_direct_run_locked_with(
        &self,
        input: AgentRunCommandRequest,
        deadline: f64,
        origin: DirectRunOrigin<'_>,
    ) -> ExecutionOperationResult<AgentTurnCommandResponse> {
        if input.handoff.is_some() {
            return Err(RunRequiresHandoff.into());
        }
        let chat_id = input.chat_id.as_str();
        let request = require_request_id(&input.client_request_id)?;
        let message = require_message_id(&input.client_message_id)?;
        let payload = attributed_run_payload(
            &input,
            message,
            match &origin {
                DirectRunOrigin::Workflow(identity, _) => Some(*identity),
                _ => None,
            },
        )?;
        if self.persistent_run_chat(&input).is_some() {
            let existing = self
                .ledger
                .get_record(&command_ledger_key("agent-run", chat_id, request))
                .await;
            if needs_effort_preflight(existing.as_ref(), &payload)
                && existing
                    .as_ref()
                    .is_none_or(|record| record.public_terminal_at().is_none())
            {
                self.assert_run_selection(&input, &origin)?;
            }
        }
        self.support
            .assert_current_transcript_view(chat_id, &input.transcript_view_id)
            .await?;
        assert_question_reply(
            &self.support.chats,
            &self.transcripts,
            QuestionReplyInput {
                chat_id,
                transcript_view_id: &input.transcript_view_id,
                content: &input.command,
                expected_agent_id: input.expected_agent_id.as_deref(),
                expected_epoch: input.expected_agent_ownership_epoch.as_deref(),
                reply: input.question_reply.as_ref(),
            },
        )
        .await?;
        let existing = self
            .ledger
            .get_record(&command_ledger_key("agent-run", chat_id, request))
            .await;
        match &origin {
            DirectRunOrigin::Cli(check) => check()?,
            DirectRunOrigin::Workflow(_, guard) | DirectRunOrigin::ScheduledWorkflow(guard) => {
                guard.check()?
            }
            DirectRunOrigin::Script(guard, _) => guard.check()?,
            DirectRunOrigin::Interactive | DirectRunOrigin::Unattended => {}
        }
        let replay = replay_direct(&self.support, existing, &payload)?;
        let browser_admission = matches!(&origin, DirectRunOrigin::Interactive)
            && replay
                .as_ref()
                .is_none_or(|record| record.status == CommandLedgerStatus::Accepted);
        if replay.is_none()
            || browser_admission
            || replay.as_ref().is_some_and(|record| {
                record.status == CommandLedgerStatus::Accepted
                    && self.persistent_run_chat(&input).is_some()
            })
        {
            self.assert_run_selection(&input, &origin)?;
        }
        let mut run = direct_http_run(&input, message, Some(deadline));
        if browser_admission {
            match self.review_browser_run(&input, request) {
                Ok(guard) => run.options.run_dispatch_fence = Some(guard),
                Err(error) => {
                    if error.is::<crate::permission_review::PermissionReviewRequired>()
                        && self.queue.owns_execution(chat_id)
                    {
                        let busy = DomainError::new(
                            ErrorCode::SESSION_BUSY,
                            "Another chat turn already owns execution",
                            409,
                            true,
                        );
                        return Err(with_current_execution_control(
                            self.queue.as_ref(),
                            chat_id,
                            busy.into(),
                            false,
                        )
                        .await);
                    }
                    return Err(error);
                }
            }
        }
        let accepted = if let Some(record) = replay {
            LedgerAcceptResult::Duplicate { record }
        } else {
            let reserved = match &origin {
                DirectRunOrigin::Workflow(_, guard) => guard
                    .reserved_turn
                    .as_ref()
                    .map(|turn| turn.turn_id.clone()),
                _ => None,
            };
            self.accept_http_run(&input, request, payload, reserved)
                .await?
        };
        let cli_authority = match &origin {
            DirectRunOrigin::Cli(check) => Some((*check).clone()),
            _ => None,
        };
        run.options.cli_authority = cli_authority.clone();
        match origin {
            DirectRunOrigin::Unattended => {}
            DirectRunOrigin::Interactive => {
                run.options.script_profile =
                    garcon_contract::script_permissions::ScriptTurnProfile::Interactive;
            }
            DirectRunOrigin::Cli(check) => check()?,
            DirectRunOrigin::Workflow(_, guard) | DirectRunOrigin::ScheduledWorkflow(guard) => {
                guard.bind_run(&mut run.options);
            }
            DirectRunOrigin::Script(guard, before_dispatch) => {
                let record = match &accepted {
                    LedgerAcceptResult::Accepted { record }
                    | LedgerAcceptResult::Duplicate { record } => record,
                    _ => {
                        return Err(
                            "The delegated resume did not obtain an exact turn identity".into()
                        );
                    }
                };
                let turn_id = record
                    .turn_id
                    .as_deref()
                    .ok_or("The delegated resume has no turn identity")?;
                before_dispatch(turn_id);
                run.options.script_control_guard = Some(guard);
            }
        }
        let accepted = self
            .schedule_accepted_http_run_locked(accepted, run)
            .await?;
        let response = AgentTurnCommandResponse {
            accepted,
            relationships: Default::default(),
            chat: OptionalNullable::ABSENT,
        };
        Ok(self
            .apply_post_admission_tags(response, &input, cli_authority)
            .await)
    }

    pub async fn submit_http_run_locked(
        &self,
        input: &AgentRunCommandRequest,
        admission_deadline: Option<f64>,
    ) -> ExecutionOperationResult<AgentTurnAcknowledgement> {
        if input.handoff.is_some() {
            return Err(RunRequiresHandoff.into());
        }
        let (request, message, payload) = run_payload(input)?;
        let run = direct_http_run(input, message, admission_deadline);
        if let Some(chat) = self.persistent_run_chat(input) {
            let existing = self
                .ledger
                .get_record(&command_ledger_key(
                    "agent-run",
                    input.chat_id.as_str(),
                    request,
                ))
                .await;
            if needs_effort_preflight(existing.as_ref(), &payload) {
                self.assert_execution_effort(&chat, &run.options)?;
            }
        }
        let accepted = self.accept_http_run(input, request, payload, None).await?;
        self.schedule_accepted_http_run_locked(accepted, run).await
    }

    fn persistent_run_chat(&self, input: &AgentRunCommandRequest) -> Option<ChatRegistryEntry> {
        if input
            .thinking_mode
            .is_some_and(|mode| mode != ThinkingMode::Persistent)
        {
            return None;
        }
        self.support
            .chats
            .get_chat(input.chat_id.as_str())
            .filter(|chat| {
                input.thinking_mode.unwrap_or(chat.thinking_mode) == ThinkingMode::Persistent
            })
    }

    async fn accept_http_run(
        &self,
        input: &AgentRunCommandRequest,
        request: &str,
        payload: Opaque,
        reserved: Option<String>,
    ) -> ExecutionOperationResult<LedgerAcceptResult> {
        Ok(self
            .ledger
            .accept(&LedgerAcceptInput {
                command_type: "agent-run".into(),
                chat_id: input.chat_id.to_string(),
                client_request_id: request.into(),
                payload,
                turn_id: Some(reserved.unwrap_or_else(|| (self.new_id)())),
                entry_id: None,
            })
            .await?)
    }

    pub async fn schedule_accepted_http_run_locked(
        &self,
        accepted: LedgerAcceptResult,
        input: ScheduleAcceptedHttpRun,
    ) -> ExecutionOperationResult<AgentTurnAcknowledgement> {
        let (record, mut duplicate) = accepted_record(accepted)?;
        let turn = record
            .turn_id
            .clone()
            .filter(|turn| !turn.is_empty())
            .ok_or_else(|| format!("Agent turn command {} has no turnId", record.key))?;
        let chat_id = ChatId::parse_str(&record.chat_id)?;
        let chat = chat_id.as_str();
        if !duplicate || record.status == CommandLedgerStatus::Accepted {
            let options = RunAgentTurnOptions {
                client_request_id: Some(record.client_request_id.clone()),
                client_message_id: Some(input.client_message_id),
                turn_id: Some(turn.clone()),
                ..input.options
            };
            let scheduled = self
                .queue
                .schedule_direct_input(AcceptedDirectInput {
                    command: AcceptedExecutionCommand {
                        key: record.key,
                        chat_id: chat_id.clone(),
                        client_request_id: record.client_request_id.clone(),
                        turn_id: Some(turn.clone()),
                        entry_id: None,
                    },
                    content: input.content,
                    options,
                    user_message_presentation: input.user_message_presentation,
                    settlement: Rc::new(ChatCommandSettlement::new(self.ledger.clone())),
                    admission_deadline: input.admission_deadline,
                    dispatch: None,
                    preparation: input.preparation,
                })
                .await;
            match scheduled {
                Ok(outcome) => duplicate |= outcome == DirectInputScheduleOutcome::Duplicate,
                Err(error) => {
                    return Err(with_current_execution_control(
                        self.queue.as_ref(),
                        chat,
                        error,
                        input.handoff,
                    )
                    .await);
                }
            }
        }
        Ok(AgentTurnAcknowledgement {
            success: true,
            command_type: record.command_type,
            client_request_id: record.client_request_id,
            chat_id,
            turn_id: turn,
            accepted_at: record.accepted_at,
            status: if duplicate {
                CommandStatus::Duplicate
            } else {
                CommandStatus::Accepted
            },
            tag_mutation: None,
        })
    }

    fn assert_run_selection(
        &self,
        input: &AgentRunCommandRequest,
        origin: &DirectRunOrigin<'_>,
    ) -> ExecutionOperationResult<()> {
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
        let options = run_options_for_command(input);
        let selection = options.model_selection(&chat);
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
                model: Some(selection.model),
                api_provider_id: selection.api_provider_id,
                model_endpoint_id: selection.model_endpoint_id,
                ..AttachmentSupportInput::from_chat(
                    &chat,
                    input.images.as_deref().unwrap_or_default(),
                )
            },
        )?;
        let requires_explicit_bypass = input.permission_fallback_policy
            == Some(PermissionFallbackPolicy::RequireExplicitBypass)
            && input.permission_mode.is_none()
            && chat.permission_mode.is_bypass();
        let delegated_busy = requires_explicit_bypass
            && matches!(origin, DirectRunOrigin::Cli(_))
            && self.queue.owns_execution(input.chat_id.as_str());
        if requires_explicit_bypass && !delegated_busy {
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
        self.assert_execution_modes(&chat, input)?;
        if delegated_busy {
            return Err(DomainError::new(
                ErrorCode::SESSION_BUSY,
                "Another chat turn already owns execution",
                409,
                true,
            )
            .into());
        }
        self.assert_execution_effort(&chat, &options)
    }

    fn review_browser_run(
        &self,
        input: &AgentRunCommandRequest,
        request: &str,
    ) -> ExecutionOperationResult<RunDispatchFence> {
        let chat_id = input.chat_id.as_str();
        let chat =
            self.support.chats.get_chat(chat_id).ok_or_else(|| {
                validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
            })?;
        let options = run_options_for_command(input);
        let selection = options.model_selection(&chat);
        let source = crate::permission_review::from_chat(&chat, None);
        let target = PermissionDestination {
            model: selection.model.to_owned(),
            api_provider_id: selection.api_provider_id.map(str::to_owned),
            model_endpoint_id: selection.model_endpoint_id.map(str::to_owned),
            model_protocol: if input.routing.model_protocol.is_absent() {
                chat.model_protocol
            } else {
                input.routing.model_protocol.as_option().copied()
            },
            permission_mode: options.permission_mode.unwrap_or(chat.permission_mode),
            ..source.clone()
        };
        if input.permission_confirmation.is_none()
            && !crate::permission_review::needs_review(&source, &target)
        {
            if let Some(integration) = self
                .directory
                .get(&chat.agent_id, chat.executor_id.as_deref())
                && !is_permission_mode_supported(
                    target.permission_mode,
                    &integration.descriptor.supported_permission_modes,
                )
            {
                return Err(DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    format!(
                        "Permission mode {} is not supported by {}",
                        target.permission_mode.as_str(),
                        chat.agent_id
                    ),
                    422,
                    false,
                )
                .into());
            }
            return Ok(self.continuation_run_fence(chat_id, &chat, request, options));
        }
        let integration = self
            .directory
            .require(&chat.agent_id, chat.executor_id.as_deref())?;
        let confirmation =
            run_dispatch::resolve_run(&self.endpoints, chat_id, &chat, &options, request)?;
        crate::permission_review::require_review(
            confirmation.clone(),
            &integration.descriptor.supported_permission_modes,
            input.permission_confirmation.as_deref(),
        )?;
        Ok(RunDispatchFence::direct(
            confirmation,
            self.live_run_selection(chat_id.into(), request.into(), options),
        ))
    }

    pub(crate) fn assert_execution_effort(
        &self,
        chat: &ChatRegistryEntry,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        crate::session_settings_service::validate_selection_effort(
            &self.endpoints,
            options.model_selection(chat),
            options.thinking_mode.unwrap_or(chat.thinking_mode),
        )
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

    pub(crate) async fn apply_post_admission_tags(
        &self,
        mut response: AgentTurnCommandResponse,
        input: &AgentRunCommandRequest,
        authority: Option<AssertAuthority>,
    ) -> AgentTurnCommandResponse {
        let Some(tags) = input.tags_to_add.as_ref().filter(|tags| !tags.is_empty()) else {
            return response;
        };
        let outcome = self
            .tags
            .apply_delta_while_chat_locked_with_authority(
                ApplyChatTagDeltaRequest {
                    chat_id: input.chat_id.to_string(),
                    add_tags: Some(tags.clone()),
                    remove_tags: None,
                },
                authority,
            )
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

fn run_payload(input: &AgentRunCommandRequest) -> ExecutionOperationResult<(&str, &str, Opaque)> {
    let request = require_request_id(&input.client_request_id)?;
    let message = require_message_id(&input.client_message_id)?;
    Ok((request, message, agent_run_command_payload(input, message)?))
}

fn direct_http_run(
    input: &AgentRunCommandRequest,
    message: &str,
    admission_deadline: Option<f64>,
) -> ScheduleAcceptedHttpRun {
    ScheduleAcceptedHttpRun {
        content: input.command.clone(),
        client_message_id: message.into(),
        options: RunAgentTurnOptions {
            images: input.images.clone(),
            transcript_view_id: Some(input.transcript_view_id.clone()),
            excluded_resend_ordinals: run_exclusions(input),
            command_type: Some(TurnCommandType::AgentRun),
            ..run_options_for_command(input)
        },
        user_message_presentation: input.user_message_presentation.clone(),
        admission_deadline,
        preparation: None,
        handoff: false,
    }
}

fn is_pre_schedule_failure(record: &CommandLedgerRecord) -> bool {
    record.status == CommandLedgerStatus::Failed
        && record
            .error_code()
            .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
}

fn needs_effort_preflight(record: Option<&CommandLedgerRecord>, payload: &Opaque) -> bool {
    record.is_none_or(|record| {
        (record.status == CommandLedgerStatus::Accepted || is_pre_schedule_failure(record))
            && record.payload_hash == command_payload_hash(payload)
    })
}

fn replay_direct(
    support: &CommandSupport,
    existing: Option<CommandLedgerRecord>,
    payload: &Opaque,
) -> ExecutionOperationResult<Option<CommandLedgerRecord>> {
    let Some(record) = existing else {
        return Ok(None);
    };
    assert_receipt_payload(&record, payload)?;
    if record.public_terminal_at().is_none() {
        if is_pre_schedule_failure(&record) {
            return Ok(None);
        }
        support.throw_recorded_execution_failure(&record)?;
    }
    Ok(Some(record))
}

pub(crate) async fn with_current_execution_control(
    queue: &dyn ChatExecutionCommands,
    chat: &str,
    error: Box<dyn Error>,
    handoff: bool,
) -> Box<dyn Error> {
    if let Some(domain) = as_domain_error(&*error)
        && domain.code == ErrorCode::SESSION_BUSY
        && let Ok(control) = queue.read_chat_execution_control(chat).await
    {
        return Box::new(CommandExecutionControlError {
            validation: CommandValidationError::new(
                if handoff {
                    ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE
                } else {
                    domain.code
                },
                if handoff {
                    "Agent handoff requires an idle chat with an empty queue."
                } else {
                    &domain.message
                },
                domain.status,
                domain.retryable,
            ),
            control: Box::new(control),
        });
    }
    error
}
