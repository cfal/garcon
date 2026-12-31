mod queued_entry;
pub use queued_entry::{DeliveredQueueEntrySteer, QueueEntrySteerResponse, QueuedQueueEntrySteer};

use std::{
    future::{Future, poll_fn},
    rc::Rc,
    task::Poll,
};

use garcon_base::{
    interactive_deadline::interactive_deadline_at, keyed_lock::KeyedLock, log::Logger,
};
use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    chat_command_contracts::{
        AgentTurnAcknowledgement, CommandAcceptedResponse, CommandStatus, QueuedSteerDelivery,
        SteerCommandRequest, SteerCommandResponse, SteerCommandType, SteerUnavailableTurnPolicy,
    },
    chat_id::ChatId,
    error_codes::{ErrorCode, is_error_code},
    queue_state::QueueEntryKind,
    script_permissions::ScriptTurnProfile,
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_js::json::Opaque;
use garcon_ledger::store::TranscriptLedgerStore;
use serde::Serialize;
use serde_json::json;

use crate::{
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{
        CommandLedger, CommandLedgerError, CommandLedgerRecord, CommandLedgerStatus,
        LedgerAcceptInput,
    },
    command_support::{
        CommandSupport, QuestionReplyInput, accepted_record, assert_content, assert_question_reply,
        command_result_from_record, require_message_id, require_request_id, validation,
    },
    command_validation_error::CommandValidationError,
    control_projection::ClientChatExecutionControlState,
    control_state::to_client_chat_execution_control_state,
    execution_errors::execution_domain_error,
    file_mentions_port::ResolveFileMentions,
    queue_steer_error::QueueEntrySteerError,
    runtime_router::session_lifecycle::OwnershipTransferPending,
    steer_file_context::{SteerFileContext, SteerFileContextInput},
    steering_errors::{
        SteerDeliveryError, SteerDeliveryFailureOutcome, steer_turn_changed_error,
        steering_unsupported_error,
    },
    types::{
        AcceptedExecutionCommand, AcceptedQueueSteerCreate, AcceptedSteerInput,
        AcceptedSteerOutcome, CapturedSteerTarget, ChatExecutionCommands, CommandSettlementPort,
        ExecutionOperationResult,
    },
};
use garcon_remote_client::directory::AgentDirectory;

const CAPACITY_MESSAGE: &str = "Steering is temporarily unavailable because the server has retained its maximum number of steering identities";

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum SteerResponse {
    Delivered(SteerCommandResponse),
    Queued(QueuedSteerResponse),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedSteerResponse {
    #[serde(flatten)]
    pub accepted: CommandAcceptedResponse,
    pub delivery: QueuedSteerDelivery,
    pub entry_id: String,
    pub control: ClientChatExecutionControlState,
}

pub struct SteerCommandOptions {
    pub support: CommandSupport,
    pub ownership_transfer_pending: Rc<OwnershipTransferPending>,
    pub queue: Rc<dyn ChatExecutionCommands>,
    pub ledger: Rc<CommandLedger>,
    pub directory: Rc<AgentDirectory>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub file_mentions: Rc<dyn ResolveFileMentions>,
    pub logger: Rc<dyn Logger>,
    pub new_id: Rc<dyn Fn() -> String>,
}

pub struct SteerCommands {
    options: SteerCommandOptions,
    preparation_lock: KeyedLock,
    file_context: SteerFileContext,
    settlement: Rc<ChatCommandSettlement>,
}

struct InlineSteer {
    script_profile: ScriptTurnProfile,
    input: SteerCommandRequest,
    initial_chat: Option<ChatRegistryEntry>,
    observed: Option<CapturedSteerTarget>,
    acceptance: LedgerAcceptInput,
    provider_content: String,
    message_id: String,
    deadline: f64,
}

impl SteerCommands {
    pub fn new(options: SteerCommandOptions) -> Rc<Self> {
        Rc::new(Self {
            preparation_lock: KeyedLock::new(),
            file_context: SteerFileContext::new(
                options.file_mentions.clone(),
                options.logger.clone(),
            ),
            settlement: Rc::new(ChatCommandSettlement::new(options.ledger.clone())),
            options,
        })
    }

    pub async fn submit(
        self: &Rc<Self>,
        input: SteerCommandRequest,
    ) -> ExecutionOperationResult<SteerResponse> {
        self.submit_with_profile(input, None, ScriptTurnProfile::Unattended)
            .await
    }

    pub async fn submit_with_profile(
        self: &Rc<Self>,
        input: SteerCommandRequest,
        authority: Option<AssertAuthority>,
        profile: ScriptTurnProfile,
    ) -> ExecutionOperationResult<SteerResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        assert_content(&input.content, None)?;
        require_request_id(&input.client_request_id)?;
        require_message_id(&input.client_message_id)?;
        let initial_chat = self.options.support.chats.get_chat(input.chat_id.as_str());
        let deadline = interactive_deadline_at((self.options.support.now)());
        let owner = self.clone();
        self.options
            .support
            .tasks
            .spawn_local(async move {
                owner
                    .prepare_and_submit(input, initial_chat, deadline, authority, profile)
                    .await
            })
            .await?
    }

    async fn prepare_and_submit(
        &self,
        input: SteerCommandRequest,
        initial_chat: Option<ChatRegistryEntry>,
        deadline: f64,
        authority: Option<AssertAuthority>,
        profile: ScriptTurnProfile,
    ) -> ExecutionOperationResult<SteerResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        let chat = input.chat_id.clone();
        let request_id = require_request_id(&input.client_request_id)?.to_owned();
        let message_id = require_message_id(&input.client_message_id)?.to_owned();
        let key = format!("chat:{chat}");
        let observed = if initial_chat.is_some() {
            self.options
                .queue
                .capture_steer_target(&chat, deadline)
                .await
                .unwrap_or(None)
        } else {
            None
        };
        let acceptance = steer_acceptance(&input, &request_id, &message_id);
        let mut outcome_turn = observed.as_ref().map(|target| target.turn_id.clone());
        let integration = initial_chat.as_ref().map(|chat| chat.agent_id.clone());
        let result = self
            .prepare_ordered(
                &key,
                async {
                    let binding = initial_chat.as_ref();
                    let preparation = SteerFileContextInput {
                        chat_id: &chat,
                        client_request_id: &request_id,
                        content: &input.content,
                        project_path: binding.map(|chat| chat.project_path.as_str()),
                        executor_id: binding.and_then(|chat| chat.executor_id.as_deref()),
                    };
                    let provider_content = if can_wait(&input) {
                        self.file_context.resolve_or_typed(preparation).await
                    } else {
                        self.file_context.resolve(preparation).await?
                    };
                    Ok(InlineSteer {
                        script_profile: profile,
                        input,
                        initial_chat,
                        observed,
                        acceptance,
                        provider_content,
                        message_id,
                        deadline,
                    })
                },
                |command| self.submit_locked(command, &mut outcome_turn, authority.as_ref()),
            )
            .await;
        self.log_outcome(
            &chat,
            &request_id,
            integration.as_deref(),
            outcome_turn.as_deref(),
            &result,
        );
        result
    }

    async fn prepare_ordered<I, O, F>(
        &self,
        key: &str,
        prepare: impl Future<Output = ExecutionOperationResult<I>>,
        submit: impl FnOnce(I) -> F,
    ) -> ExecutionOperationResult<O>
    where
        F: Future<Output = ExecutionOperationResult<O>>,
    {
        let (first, response) = self
            .preparation_lock
            .run_exclusive(
                key,
                || async {
                    let input = prepare.await?;
                    let mut response =
                        Box::pin(self.options.support.chat_mutation_lock.run_exclusive(
                            key,
                            || submit(input),
                            None,
                        ));
                    let first =
                        poll_fn(|context| Poll::Ready(response.as_mut().poll(context))).await;
                    Ok::<_, Box<dyn std::error::Error>>((first, response))
                },
                None,
            )
            .await??;
        match first {
            Poll::Ready(result) => result?,
            Poll::Pending => response.await?,
        }
    }

    async fn submit_locked(
        &self,
        steer: InlineSteer,
        outcome_turn: &mut Option<String>,
        authority: Option<&AssertAuthority>,
    ) -> ExecutionOperationResult<SteerResponse> {
        if let Some(check) = authority {
            check()?;
        }
        let InlineSteer {
            script_profile,
            input,
            initial_chat,
            observed,
            acceptance,
            provider_content,
            message_id,
            deadline,
        } = steer;
        let chat = &input.chat_id;
        let queue = self.options.queue.as_ref();
        if initial_chat.is_none() {
            if let Some(result) = self.options.ledger.observe(&acceptance).await? {
                return self
                    .duplicate(accepted_record(result)?.0, input.chat_id)
                    .await;
            }
            return Err(validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404).into());
        }
        self.options
            .support
            .assert_current_transcript_view(chat, &input.transcript_view_id)
            .await?;
        let current = self.options.support.chats.get_chat(chat);
        if let Some(expected) = &input.expected_agent_ownership_epoch
            && current
                .as_ref()
                .is_none_or(|chat| &chat.agent_ownership_epoch != expected)
        {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Chat ownership changed before steering",
                409,
            )
            .into());
        }
        if let Some(expected) = &input.expected_agent_id
            && current
                .as_ref()
                .is_none_or(|chat| &chat.agent_id != expected)
        {
            return Err(validation(
                ErrorCode::EXPECTED_AGENT_MISMATCH,
                "Chat agent changed before steering",
                409,
            )
            .into());
        }
        assert_question_reply(
            &self.options.support.chats,
            &self.options.transcripts,
            QuestionReplyInput {
                chat_id: chat,
                transcript_view_id: &input.transcript_view_id,
                content: &input.content,
                expected_agent_id: input.expected_agent_id.as_deref(),
                expected_epoch: input.expected_agent_ownership_epoch.as_deref(),
                reply: input.question_reply.as_ref(),
            },
        )
        .await?;
        let can_wait = can_wait(&input);
        if input.question_reply.is_some() && can_wait {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Question replies cannot be queued",
                400,
            )
            .into());
        }
        if let Some(check) = authority {
            check()?;
        }
        let accepted =
            if can_wait && current.is_some() && (self.options.ownership_transfer_pending)(chat) {
                self.options
                    .ledger
                    .observe(&acceptance)
                    .await?
                    .ok_or_else(DomainError::new_ownership_transfer_pending)?
            } else {
                match self.options.ledger.accept(&acceptance).await {
                    Err(CommandLedgerError::SteerIdentityCapacity(_)) => {
                        return Err(validation(
                            ErrorCode::STEER_CAPACITY_EXHAUSTED,
                            CAPACITY_MESSAGE,
                            503,
                        )
                        .into());
                    }
                    result => result?,
                }
            };
        let (record, duplicate) = accepted_record(accepted)?;
        *outcome_turn = record.turn_id.clone();
        if duplicate {
            return self.duplicate(record, input.chat_id).await;
        }
        *outcome_turn = observed.as_ref().map(|target| target.turn_id.clone());
        let command = accepted_command(&record, &input.chat_id);
        if !self.options.support.chats.has_chat(chat) {
            let error = DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            );
            self.settlement
                .settle_steer_failure(&command, &error, None)
                .await?;
            return Err(error.into());
        }
        let result = if can_wait {
            self.queueable_target(chat, observed, deadline).await
        } else {
            self.current_target(chat, observed, deadline).await
        };
        let result = result.and_then(|target| {
            if let Some(check) = authority {
                check()?;
            }
            Ok(target)
        });
        let target = match result {
            Ok(target) => target,
            Err(error) => {
                self.settlement
                    .settle_steer_failure(&command, error.as_ref(), None)
                    .await?;
                return Err(error);
            }
        };
        *outcome_turn = target.as_ref().map(|target| target.turn_id.clone());
        if can_wait
            && target
                .as_ref()
                .is_none_or(|target| target.provider_target.is_none())
        {
            let result = queue
                .enqueue_accepted_steer(AcceptedQueueSteerCreate {
                    command: AcceptedExecutionCommand {
                        key: command.key,
                        chat_id: command.chat_id,
                        client_request_id: command.client_request_id,
                        turn_id: None,
                        entry_id: (self.options.new_id)(),
                    },
                    content: input.content,
                    client_message_id: message_id,
                    transcript_view_id: input.transcript_view_id,
                    script_profile,
                    settlement: self.settlement.clone(),
                })
                .await?;
            return Ok(SteerResponse::Queued(QueuedSteerResponse {
                accepted: command_result_from_record(
                    record,
                    input.chat_id,
                    status(result.duplicate),
                ),
                delivery: QueuedSteerDelivery::Queued,
                entry_id: result.entry_id,
                control: to_client_chat_execution_control_state(&result.control),
            }));
        }
        let Some(target) = target else {
            let error = DomainError::new(
                ErrorCode::STEER_TURN_UNAVAILABLE,
                "There is no active turn to steer",
                409,
                false,
            );
            self.settlement
                .settle_steer_failure(&command, &error, None)
                .await?;
            return Err(error.into());
        };
        let result = queue
            .deliver_accepted_steer(AcceptedSteerInput {
                command,
                content: input.content,
                provider_content,
                target,
                client_message_id: message_id,
                transcript_view_id: input.transcript_view_id,
                question_reply: input.question_reply,
                user_message_presentation: input.user_message_presentation,
                settlement: self.settlement.clone(),
                script_profile,
            })
            .await?;
        Ok(SteerResponse::Delivered(delivered_ack(
            record,
            input.chat_id,
            result,
            CommandStatus::Accepted,
        )))
    }

    async fn queueable_target(
        &self,
        chat: &ChatId,
        observed: Option<CapturedSteerTarget>,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>> {
        let control = self.options.queue.read_chat_execution_control(chat).await?;
        if control
            .entries
            .iter()
            .any(|entry| entry.kind == QueueEntryKind::Steer)
        {
            self.assert_steerable(chat)?;
            return Ok(None);
        }
        self.capture_queueable_target(chat, observed, deadline)
            .await
    }

    fn assert_steerable(&self, chat: &ChatId) -> ExecutionOperationResult<()> {
        if let Some(chat) = self.options.support.chats.get_chat(chat)
            && let Some(integration) = self
                .options
                .directory
                .get(&chat.agent_id, chat.executor_id.as_deref())
            && integration.steering.is_none()
        {
            return Err(steering_unsupported_error().into());
        }
        Ok(())
    }

    async fn capture_queueable_target(
        &self,
        chat: &ChatId,
        observed: Option<CapturedSteerTarget>,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>> {
        self.assert_steerable(chat)?;
        match self.current_target(chat, observed, deadline).await {
            Err(error)
                if !execution_domain_error(error.as_ref())
                    .is_some_and(|error| error.code == ErrorCode::OPERATION_UNSUPPORTED) =>
            {
                Ok(None)
            }
            outcome => outcome,
        }
    }

    async fn current_target(
        &self,
        chat: &ChatId,
        observed: Option<CapturedSteerTarget>,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>> {
        if observed
            .as_ref()
            .is_some_and(|target| target.provider_target.is_some())
        {
            return Ok(observed);
        }
        let current = self
            .options
            .queue
            .capture_steer_target(chat, deadline)
            .await
            .map_err(|error| {
                if execution_domain_error(error.as_ref()).is_some() {
                    error
                } else {
                    Box::new(SteerDeliveryError::new(
                        error,
                        SteerDeliveryFailureOutcome::NotSent,
                    ))
                }
            })?;
        if let (Some(before), Some(after)) = (&observed, &current)
            && before.turn_id != after.turn_id
        {
            return Err(steer_turn_changed_error().into());
        }
        Ok(current)
    }

    async fn duplicate(
        &self,
        record: CommandLedgerRecord,
        chat: ChatId,
    ) -> ExecutionOperationResult<SteerResponse> {
        if record.status == CommandLedgerStatus::Finished {
            if let Some(turn) = record.turn_id.clone() {
                let outcome = replayed_steer(&record, turn);
                return Ok(SteerResponse::Delivered(delivered_ack(
                    record,
                    chat,
                    outcome,
                    CommandStatus::Duplicate,
                )));
            }
            if let Some(entry) = record.entry_id.clone() {
                let control = self
                    .options
                    .queue
                    .read_chat_execution_control(&chat)
                    .await?;
                return Ok(SteerResponse::Queued(QueuedSteerResponse {
                    accepted: command_result_from_record(record, chat, CommandStatus::Duplicate),
                    delivery: QueuedSteerDelivery::Queued,
                    entry_id: entry,
                    control: to_client_chat_execution_control_state(&control),
                }));
            }
        }
        if matches!(
            record.status,
            CommandLedgerStatus::Failed | CommandLedgerStatus::Rejected
        ) {
            let code = record
                .error_code()
                .and_then(|code| is_error_code(&json!(code)))
                .unwrap_or(ErrorCode::INTERNAL_ERROR);
            let (code, http_status) = steer_error_status(code);
            return Err(validation(
                code,
                record.error().map_or(
                    "The previous steering attempt did not complete",
                    String::as_str,
                ),
                http_status,
            )
            .into());
        }
        let error = SteerDeliveryError::new(
            "The previous steering attempt has no recorded terminal outcome".into(),
            SteerDeliveryFailureOutcome::Unknown,
        );
        self.settlement
            .settle_steer_failure(&accepted_command(&record, &chat), &error, None)
            .await?;
        Err(error.into())
    }

    fn log_outcome(
        &self,
        chat: &ChatId,
        request: &str,
        integration: Option<&str>,
        turn: Option<&str>,
        result: &ExecutionOperationResult<SteerResponse>,
    ) {
        let (turn_id, entry_id, outcome) = match result {
            Ok(SteerResponse::Delivered(response)) => (
                Some(response.accepted.turn_id.as_str()),
                None,
                SteerLogOutcome::Accepted(response.accepted.status),
            ),
            Ok(SteerResponse::Queued(response)) => (
                response.accepted.turn_id.as_deref(),
                Some(response.entry_id.as_str()),
                SteerLogOutcome::Queued(response.accepted.status),
            ),
            Err(error) => (turn, None, SteerLogOutcome::Failed(error.as_ref())),
        };
        log_steer_outcome(
            self.options.logger.as_ref(),
            SteerLogContext {
                chat_id: chat,
                client_request_id: request,
                integration_id: integration,
                turn_id,
                source: "inline",
                entry_id,
            },
            outcome,
        );
    }
}

fn can_wait(input: &SteerCommandRequest) -> bool {
    input.when_turn_unavailable == Some(SteerUnavailableTurnPolicy::Queue)
}

fn steer_acceptance(
    input: &SteerCommandRequest,
    request: &str,
    message: &str,
) -> LedgerAcceptInput {
    let payload = json!({
        "chatId":input.chat_id, "transcriptViewId":input.transcript_view_id, "content":input.content,
        "clientMessageId":message, "userMessagePresentation":input.user_message_presentation,
        "whenTurnUnavailable":input.when_turn_unavailable.unwrap_or(SteerUnavailableTurnPolicy::Reject),
        "questionReply":input.question_reply, "expectedAgentId":input.expected_agent_id,
        "expectedAgentOwnershipEpoch":input.expected_agent_ownership_epoch,
    });
    LedgerAcceptInput {
        command_type: "steer".into(),
        chat_id: input.chat_id.to_string(),
        client_request_id: request.into(),
        payload: Opaque::from_value(payload),
        turn_id: None,
        entry_id: None,
    }
}

fn accepted_command(record: &CommandLedgerRecord, chat: &ChatId) -> AcceptedExecutionCommand {
    AcceptedExecutionCommand {
        key: record.key.clone(),
        chat_id: chat.clone(),
        client_request_id: record.client_request_id.clone(),
        turn_id: None,
        entry_id: None,
    }
}

fn status(duplicate: bool) -> CommandStatus {
    if duplicate {
        CommandStatus::Duplicate
    } else {
        CommandStatus::Accepted
    }
}

fn replayed_steer(record: &CommandLedgerRecord, turn_id: String) -> AcceptedSteerOutcome {
    AcceptedSteerOutcome {
        turn_id,
        acknowledgement: record.steer_acknowledgement().copied(),
    }
}

fn delivered_ack(
    record: CommandLedgerRecord,
    chat: ChatId,
    outcome: AcceptedSteerOutcome,
    status: CommandStatus,
) -> SteerCommandResponse {
    SteerCommandResponse {
        steer_acknowledgement: outcome.acknowledgement,
        accepted: AgentTurnAcknowledgement {
            success: true,
            command_type: SteerCommandType::Steer,
            client_request_id: record.client_request_id,
            chat_id: chat,
            turn_id: outcome.turn_id,
            status,
            accepted_at: record.accepted_at,
            tag_mutation: None,
        },
        relationships: Default::default(),
    }
}

struct SteerLogContext<'a> {
    chat_id: &'a ChatId,
    client_request_id: &'a str,
    integration_id: Option<&'a str>,
    turn_id: Option<&'a str>,
    source: &'static str,
    entry_id: Option<&'a str>,
}

enum SteerLogOutcome<'a> {
    Accepted(CommandStatus),
    Queued(CommandStatus),
    Failed(&'a (dyn std::error::Error + 'static)),
}

fn log_steer_outcome(
    logger: &dyn Logger,
    context: SteerLogContext<'_>,
    outcome: SteerLogOutcome<'_>,
) {
    let mut details = json!({
        "chatId": context.chat_id,
        "clientRequestId": context.client_request_id,
    });
    for (key, value) in [
        ("integrationId", context.integration_id),
        ("turnId", context.turn_id),
        ("source", Some(context.source)),
        ("entryId", context.entry_id),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            details[key] = json!(value);
        }
    }
    let error = match outcome {
        SteerLogOutcome::Accepted(status) => {
            details["status"] = json!(status);
            logger.info(&format!("steer accepted {details}"));
            return;
        }
        SteerLogOutcome::Queued(status) => {
            details["status"] = json!(status);
            logger.info(&format!("steer queued {details}"));
            return;
        }
        SteerLogOutcome::Failed(error) => error,
    };
    let code = if let Some(error) = error.downcast_ref::<CommandValidationError>() {
        error.code
    } else {
        execution_domain_error(error).map_or(ErrorCode::INTERNAL_ERROR, |error| {
            queued_entry::queue_error_status(error.code).0
        })
    };
    details["errorCode"] = json!(code.as_str());
    if let Some(error) = error.downcast_ref::<SteerDeliveryError>() {
        details["sendAttempted"] = json!(error.outcome == SteerDeliveryFailureOutcome::Unknown);
    }
    if let Some(error) = error.downcast_ref::<QueueEntrySteerError>() {
        details["deliveryOutcome"] = json!(error.delivery_outcome);
    }
    if matches!(
        code,
        ErrorCode::STEER_OUTCOME_UNKNOWN
            | ErrorCode::QUEUE_STEER_FINALIZATION_FAILED
            | ErrorCode::QUEUE_STEER_RECOVERY_FAILED
            | ErrorCode::INTERNAL_ERROR
    ) {
        logger.error(&format!("steer failed {details}"));
    } else {
        logger.warn(&format!("steer rejected {details}"));
    }
}

#[cfg(test)]
mod outcome_tests;

fn steer_error_status(code: ErrorCode) -> (ErrorCode, u16) {
    let status = match code {
        ErrorCode::VALIDATION_FAILED => 400,
        ErrorCode::SESSION_NOT_FOUND => 404,
        ErrorCode::OPERATION_UNSUPPORTED => 422,
        ErrorCode::IDEMPOTENCY_CONFLICT
        | ErrorCode::SESSION_BUSY
        | ErrorCode::STEER_PROVIDER_REJECTED
        | ErrorCode::STEER_TURN_UNAVAILABLE
        | ErrorCode::STEER_TURN_CHANGED
        | ErrorCode::STEER_TURN_NOT_STEERABLE => 409,
        ErrorCode::SERVER_SHUTTING_DOWN
        | ErrorCode::EXECUTOR_UNAVAILABLE
        | ErrorCode::STEER_CAPACITY_EXHAUSTED => 503,
        ErrorCode::STEER_NOT_DELIVERED | ErrorCode::STEER_OUTCOME_UNKNOWN => 500,
        _ => return (ErrorCode::INTERNAL_ERROR, 500),
    };
    (code, status)
}

#[cfg(test)]
mod error_code_tests {
    use super::{
        ErrorCode, is_error_code, json, queued_entry::queue_error_status, steer_error_status,
    };

    #[test]
    fn retains_inline_error_codes_and_status_for_both_steering_paths() {
        for (code, status) in [
            (ErrorCode::VALIDATION_FAILED, 400),
            (ErrorCode::SESSION_NOT_FOUND, 404),
            (ErrorCode::IDEMPOTENCY_CONFLICT, 409),
            (ErrorCode::SESSION_BUSY, 409),
            (ErrorCode::OPERATION_UNSUPPORTED, 422),
            (ErrorCode::SERVER_SHUTTING_DOWN, 503),
            (ErrorCode::EXECUTOR_UNAVAILABLE, 503),
            (ErrorCode::STEER_NOT_DELIVERED, 500),
            (ErrorCode::STEER_OUTCOME_UNKNOWN, 500),
            (ErrorCode::STEER_PROVIDER_REJECTED, 409),
            (ErrorCode::STEER_TURN_UNAVAILABLE, 409),
            (ErrorCode::STEER_TURN_CHANGED, 409),
            (ErrorCode::STEER_TURN_NOT_STEERABLE, 409),
            (ErrorCode::STEER_CAPACITY_EXHAUSTED, 503),
        ] {
            assert_eq!(steer_error_status(code), (code, status));
            assert_eq!(queue_error_status(code), (code, status));
        }
    }

    #[test]
    fn keeps_queue_errors_exclusive_to_queued_steering() {
        for (code, status) in [
            (ErrorCode::QUEUE_ENTRY_NOT_FOUND, 404),
            (ErrorCode::QUEUE_ENTRY_ALREADY_SENT, 409),
            (ErrorCode::QUEUE_ENTRY_IN_FLIGHT, 409),
            (ErrorCode::QUEUE_ENTRY_REVISION_CONFLICT, 409),
            (ErrorCode::QUEUE_ENTRY_REORDER_CONFLICT, 409),
            (ErrorCode::QUEUE_STEER_FINALIZATION_FAILED, 500),
            (ErrorCode::QUEUE_STEER_RECOVERY_FAILED, 500),
        ] {
            assert_eq!(steer_error_status(code), (ErrorCode::INTERNAL_ERROR, 500));
            assert_eq!(queue_error_status(code), (code, status));
        }
    }

    #[test]
    fn sanitizes_unrecognized_recorded_errors() {
        for raw in [
            None,
            Some(""),
            Some("INTERNAL_ERROR"),
            Some("TRANSCRIPT_UNAVAILABLE"),
            Some("unknown"),
            Some("toString"),
            Some("__proto__"),
        ] {
            let code = is_error_code(&json!(raw)).unwrap_or(ErrorCode::INTERNAL_ERROR);
            assert_eq!(steer_error_status(code), (ErrorCode::INTERNAL_ERROR, 500));
            assert_eq!(queue_error_status(code), (ErrorCode::INTERNAL_ERROR, 500));
        }
    }
}
