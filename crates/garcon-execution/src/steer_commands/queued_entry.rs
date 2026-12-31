use garcon_contract::chat_command_contracts::{
    CommandErrorCode, QueueEntrySteerCommandRequest, SteerDeliveryOutcome,
};

use crate::{
    command_support::require_queue_entry_id,
    control_state::{StoredChatExecutionControlState, StoredQueueEntry, StoredQueueEntryStatus},
    steering_errors::STEER_NOT_DELIVERED_MESSAGE,
    types::{AcceptedQueueEntrySteer, AcceptedQueueEntrySteerMark},
};

use super::*;

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum QueueEntrySteerResponse {
    Delivered(DeliveredQueueEntrySteer),
    Queued(QueuedQueueEntrySteer),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveredQueueEntrySteer {
    #[serde(flatten)]
    pub accepted: SteerCommandResponse,
    pub server_instance_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<ClientChatExecutionControlState>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedQueueEntrySteer {
    #[serde(flatten)]
    pub queued: QueuedSteerResponse,
    pub server_instance_id: String,
}

struct QueueSteerInput {
    request: QueueEntrySteerCommandRequest,
    request_id: String,
    entry_id: String,
}

struct ObservedQueueSteer {
    binding: Option<ChatRegistryEntry>,
    entry: Option<StoredQueueEntry>,
    target: Option<CapturedSteerTarget>,
    deadline: f64,
}

impl SteerCommands {
    pub async fn submit_queue_entry(
        self: &Rc<Self>,
        request: QueueEntrySteerCommandRequest,
    ) -> ExecutionOperationResult<QueueEntrySteerResponse> {
        let request_id = require_request_id(&request.client_request_id)?.to_owned();
        let entry_id = require_queue_entry_id(&request.entry_id, "entryId")?.to_owned();
        if request.expected_revision == 0
            || !garcon_js::is_safe_integer(request.expected_revision as f64)
        {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "expectedRevision must be a positive integer",
                400,
            )
            .into());
        }
        if !garcon_js::is_safe_integer(request.expected_reorder_revision as f64) {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "expectedReorderRevision must be a non-negative integer",
                400,
            )
            .into());
        }
        let owner = self.clone();
        self.options
            .support
            .tasks
            .spawn_local(async move {
                owner
                    .prepare_queued_entry(QueueSteerInput {
                        request,
                        request_id,
                        entry_id,
                    })
                    .await
            })
            .await?
    }

    async fn prepare_queued_entry(
        &self,
        input: QueueSteerInput,
    ) -> ExecutionOperationResult<QueueEntrySteerResponse> {
        let chat = input.request.chat_id.clone();
        let binding = self.options.support.chats.get_chat(&chat);
        let queue = self.options.queue.as_ref();
        let entry = if binding.is_some() {
            queue
                .read_chat_execution_control(&chat)
                .await?
                .entries
                .into_iter()
                .find(|entry| {
                    entry.id == input.entry_id && entry.status == StoredQueueEntryStatus::Queued
                })
        } else {
            None
        };
        let deadline = interactive_deadline_at((self.options.support.now)());
        let target = if binding.is_some() {
            queue
                .capture_steer_target(&chat, deadline)
                .await
                .unwrap_or(None)
        } else {
            None
        };
        let observed = ObservedQueueSteer {
            binding,
            entry,
            target,
            deadline,
        };
        let mut outcome_turn = observed
            .target
            .as_ref()
            .map(|target| target.turn_id.clone());
        let integration = observed.binding.as_ref().map(|chat| chat.agent_id.clone());
        let request_id = input.request_id.clone();
        let entry_id = input.entry_id.clone();
        let key = format!("chat:{chat}");
        let result = self
            .prepare_ordered(
                &key,
                async {
                    let provider_content = match &observed.entry {
                        Some(entry) => {
                            self.file_context
                                .resolve_or_typed(SteerFileContextInput {
                                    chat_id: &chat,
                                    client_request_id: &request_id,
                                    content: &entry.content,
                                    project_path: observed
                                        .binding
                                        .as_ref()
                                        .map(|chat| chat.project_path.as_str()),
                                    executor_id: observed
                                        .binding
                                        .as_ref()
                                        .and_then(|chat| chat.executor_id.as_deref()),
                                })
                                .await
                        }
                        None => String::new(),
                    };
                    Ok((input, observed, provider_content))
                },
                |(input, observed, content)| {
                    self.submit_queue_entry_locked(input, observed, content, &mut outcome_turn)
                },
            )
            .await;
        self.log_queue_outcome(
            &chat,
            &request_id,
            integration.as_deref(),
            outcome_turn.as_deref(),
            &entry_id,
            &result,
        );
        result
    }

    async fn submit_queue_entry_locked(
        &self,
        input: QueueSteerInput,
        observed: ObservedQueueSteer,
        provider_content: String,
        outcome_turn: &mut Option<String>,
    ) -> ExecutionOperationResult<QueueEntrySteerResponse> {
        let queue = self.options.queue.as_ref();
        let chat = &input.request.chat_id;
        let acceptance = queued_acceptance(&input);
        if observed.binding.is_none() {
            if let Some(record) = self.options.ledger.observe(&acceptance).await? {
                return self
                    .duplicate_queue_response(accepted_record(record)?.0, input.request.chat_id)
                    .await;
            }
            return Err(queue_error(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                SteerDeliveryOutcome::NotSent,
                None,
                None,
            )?);
        }
        self.options
            .support
            .assert_current_transcript_view(chat, &input.request.transcript_view_id)
            .await?;
        let accepted = match self.options.ledger.accept(&acceptance).await {
            Err(CommandLedgerError::SteerIdentityCapacity(_)) => {
                let control = queue.read_chat_execution_control(chat).await?;
                return Err(queue_error(
                    ErrorCode::STEER_CAPACITY_EXHAUSTED,
                    CAPACITY_MESSAGE,
                    503,
                    SteerDeliveryOutcome::NotSent,
                    Some(&control),
                    None,
                )?);
            }
            result => result?,
        };
        let (record, duplicate) = accepted_record(accepted)?;
        *outcome_turn = record.turn_id.clone();
        if duplicate {
            return self
                .duplicate_queue_response(record, input.request.chat_id)
                .await;
        }
        *outcome_turn = observed
            .target
            .as_ref()
            .map(|target| target.turn_id.clone());
        let command = queue_command(&record, &input.request.chat_id);
        let entry = match self
            .valid_observed_entry(chat, &input.entry_id, observed.entry)
            .await
        {
            Ok(entry) => entry,
            Err(error) => {
                self.settle_queue_failure(&command, error.as_ref(), SteerDeliveryOutcome::NotSent)
                    .await;
                return Err(error);
            }
        };
        let (client_message_id, script_profile) = entry.submission.as_ref().map_or_else(
            || (input.entry_id.clone(), Default::default()),
            |submission| {
                (
                    submission.client_message_id.clone(),
                    submission.script_profile,
                )
            },
        );
        let target = match self
            .capture_queueable_target(chat, observed.target, observed.deadline)
            .await
        {
            Ok(target) => target,
            Err(cause) => {
                let control = queue.read_chat_execution_control(chat).await?;
                let error = queue_capture_error(cause, &control)?;
                self.settle_queue_failure(&command, error.as_ref(), SteerDeliveryOutcome::NotSent)
                    .await;
                return Err(error);
            }
        };
        *outcome_turn = target.as_ref().map(|target| target.turn_id.clone());
        let pending_steer = queue
            .read_chat_execution_control(chat)
            .await?
            .entries
            .iter()
            .any(|entry| {
                entry.status == StoredQueueEntryStatus::Steering
                    || (entry.kind == QueueEntryKind::Steer && entry.id != input.entry_id)
            });
        let command = AcceptedExecutionCommand {
            key: command.key,
            chat_id: command.chat_id,
            client_request_id: command.client_request_id,
            turn_id: command.turn_id,
            entry_id: input.entry_id.clone(),
        };
        let expected_revision = input.request.expected_revision;
        let expected_reorder_revision = input.request.expected_reorder_revision;
        let settlement = self.settlement.clone();
        match target.filter(|target| target.provider_target.is_some() && !pending_steer) {
            None => {
                let control = queue
                    .mark_accepted_queue_entry_steer(AcceptedQueueEntrySteerMark {
                        command,
                        expected_revision,
                        expected_reorder_revision,
                        settlement,
                    })
                    .await?;
                Ok(queued_response(
                    record,
                    input.request.chat_id,
                    input.entry_id,
                    &control,
                    CommandStatus::Accepted,
                ))
            }
            Some(target) => {
                let result = queue
                    .deliver_accepted_queue_entry_steer(AcceptedQueueEntrySteer {
                        steer: AcceptedSteerInput {
                            command,
                            content: entry.content,
                            provider_content,
                            client_message_id,
                            target,
                            settlement,
                            transcript_view_id: input.request.transcript_view_id,
                            question_reply: None,
                            user_message_presentation: None,
                            script_profile,
                        },
                        expected_revision,
                        expected_reorder_revision,
                    })
                    .await?;
                Ok(delivered_response(
                    record,
                    input.request.chat_id,
                    result.outcome,
                    &result.control,
                    Some(&result.control),
                    CommandStatus::Accepted,
                ))
            }
        }
    }

    async fn valid_observed_entry(
        &self,
        chat: &ChatId,
        entry_id: &str,
        observed: Option<StoredQueueEntry>,
    ) -> ExecutionOperationResult<StoredQueueEntry> {
        if !self.options.support.chats.has_chat(chat) {
            return Err(queue_error(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                SteerDeliveryOutcome::NotSent,
                None,
                None,
            )?);
        }
        let Some(entry) = observed else {
            let control = self.options.queue.read_chat_execution_control(chat).await?;
            let code = queue_observation_error(&control, entry_id);
            let status = if code == ErrorCode::QUEUE_ENTRY_NOT_FOUND {
                404
            } else {
                409
            };
            return Err(queue_error(
                code,
                "This queued message is no longer available",
                status,
                SteerDeliveryOutcome::NotSent,
                Some(&control),
                None,
            )?);
        };
        if entry.owner.as_deref().is_some_and(|owner| {
            self.options
                .support
                .chats
                .get_chat(chat)
                .is_some_and(|binding| {
                    crate::queued_handoffs::owner_differs_from_chat(owner, &binding)
                })
        }) {
            let control = self.options.queue.read_chat_execution_control(chat).await?;
            return Err(queue_error(
                ErrorCode::OPERATION_UNSUPPORTED,
                "A queued message for another owner cannot steer the active turn.",
                409,
                SteerDeliveryOutcome::NotSent,
                Some(&control),
                None,
            )?);
        }
        if !entry.images.is_empty() {
            let control = self.options.queue.read_chat_execution_control(chat).await?;
            return Err(queue_error(
                ErrorCode::OPERATION_UNSUPPORTED,
                "Queued messages with attachments cannot steer the active turn",
                409,
                SteerDeliveryOutcome::NotSent,
                Some(&control),
                None,
            )?);
        }
        Ok(entry)
    }

    async fn duplicate_queue_response(
        &self,
        record: CommandLedgerRecord,
        chat: ChatId,
    ) -> ExecutionOperationResult<QueueEntrySteerResponse> {
        let chat_exists = self.options.support.chats.has_chat(&chat);
        let current = self
            .options
            .queue
            .read_chat_execution_control(&chat)
            .await?;
        let control = chat_exists.then_some(&current);
        if record.status == CommandLedgerStatus::Finished {
            if let Some(turn) = record.turn_id.clone() {
                let outcome = replayed_steer(&record, turn);
                return Ok(delivered_response(
                    record,
                    chat,
                    outcome,
                    &current,
                    control,
                    CommandStatus::Duplicate,
                ));
            }
            if let Some(entry) = record.entry_id.clone() {
                return Ok(queued_response(
                    record,
                    chat,
                    entry,
                    &current,
                    CommandStatus::Duplicate,
                ));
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
            let (code, http_status) = queue_error_status(code);
            let outcome = record.delivery_outcome().copied().unwrap_or(
                if code == ErrorCode::STEER_OUTCOME_UNKNOWN {
                    SteerDeliveryOutcome::Unknown
                } else {
                    SteerDeliveryOutcome::NotSent
                },
            );
            let message = record.error().map_or(
                "The previous queued steering attempt did not complete",
                String::as_str,
            );
            return Err(queue_error(
                code,
                message,
                http_status,
                outcome,
                control,
                None,
            )?);
        }
        let mut recovered = None;
        let mut cause = None;
        if chat_exists && let Some(entry) = &record.entry_id {
            match self
                .options
                .queue
                .recover_queue_entry_steer(&chat, entry)
                .await
            {
                Ok(updated) => recovered = Some(updated),
                Err(error) => {
                    self.options.logger.error(&format!(
                        "queued steer stale-record recovery failed ({}, {entry}): {error}",
                        record.chat_id
                    ));
                    cause = Some(error);
                }
            }
        }
        let error = queue_error(
            ErrorCode::STEER_OUTCOME_UNKNOWN,
            "The previous steering attempt has no recorded terminal outcome",
            500,
            SteerDeliveryOutcome::Unknown,
            recovered.as_ref().or(control),
            cause,
        )?;
        self.settle_queue_failure(
            &queue_command(&record, &chat),
            error.as_ref(),
            SteerDeliveryOutcome::Unknown,
        )
        .await;
        Err(error)
    }

    async fn settle_queue_failure(
        &self,
        command: &AcceptedExecutionCommand,
        error: &(dyn std::error::Error + 'static),
        outcome: SteerDeliveryOutcome,
    ) {
        if let Err(error) = self
            .settlement
            .settle_steer_failure(command, error, Some(outcome))
            .await
        {
            self.options.logger.error(&format!(
                "queued steer failure settlement failed ({}, {:?}): {error}",
                command.chat_id, command.entry_id
            ));
        }
    }

    fn log_queue_outcome(
        &self,
        chat: &ChatId,
        request: &str,
        integration: Option<&str>,
        turn: Option<&str>,
        entry: &str,
        response: &ExecutionOperationResult<QueueEntrySteerResponse>,
    ) {
        let (turn_id, outcome) = match response {
            Ok(QueueEntrySteerResponse::Delivered(response)) => (
                Some(response.accepted.accepted.turn_id.as_str()),
                SteerLogOutcome::Accepted(response.accepted.accepted.status),
            ),
            Ok(QueueEntrySteerResponse::Queued(response)) => (
                response.queued.accepted.turn_id.as_deref(),
                SteerLogOutcome::Queued(response.queued.accepted.status),
            ),
            Err(error) => (turn, SteerLogOutcome::Failed(error.as_ref())),
        };
        log_steer_outcome(
            self.options.logger.as_ref(),
            SteerLogContext {
                chat_id: chat,
                client_request_id: request,
                integration_id: integration,
                turn_id,
                source: "queue-entry",
                entry_id: Some(entry),
            },
            outcome,
        );
    }
}

fn queued_acceptance(input: &QueueSteerInput) -> LedgerAcceptInput {
    LedgerAcceptInput {
        command_type: "steer".into(),
        chat_id: input.request.chat_id.to_string(),
        client_request_id: input.request_id.clone(),
        payload: Opaque::from_value(json!({
            "chatId":input.request.chat_id, "transcriptViewId":input.request.transcript_view_id,
            "source":{"kind":"queue-entry","entryId":input.entry_id,
                "expectedRevision":input.request.expected_revision,
                "expectedReorderRevision":input.request.expected_reorder_revision}
        })),
        entry_id: Some(input.entry_id.clone()),
        turn_id: None,
    }
}

fn queue_command(record: &CommandLedgerRecord, chat: &ChatId) -> AcceptedExecutionCommand {
    AcceptedExecutionCommand {
        entry_id: record.entry_id.clone(),
        ..accepted_command(record, chat)
    }
}

fn queued_response(
    record: CommandLedgerRecord,
    chat: ChatId,
    entry: String,
    control: &StoredChatExecutionControlState,
    status: CommandStatus,
) -> QueueEntrySteerResponse {
    QueueEntrySteerResponse::Queued(QueuedQueueEntrySteer {
        queued: QueuedSteerResponse {
            accepted: command_result_from_record(record, chat, status),
            delivery: QueuedSteerDelivery::Queued,
            entry_id: entry,
            control: to_client_chat_execution_control_state(control),
        },
        server_instance_id: control.server_instance_id.clone(),
    })
}

fn delivered_response(
    record: CommandLedgerRecord,
    chat: ChatId,
    outcome: AcceptedSteerOutcome,
    current: &StoredChatExecutionControlState,
    control: Option<&StoredChatExecutionControlState>,
    status: CommandStatus,
) -> QueueEntrySteerResponse {
    QueueEntrySteerResponse::Delivered(DeliveredQueueEntrySteer {
        accepted: delivered_ack(record, chat, outcome, status),
        server_instance_id: current.server_instance_id.clone(),
        control: control.map(to_client_chat_execution_control_state),
    })
}

fn queue_error(
    code: ErrorCode,
    message: impl Into<String>,
    status: u16,
    outcome: SteerDeliveryOutcome,
    control: Option<&StoredChatExecutionControlState>,
    cause: Option<Box<dyn std::error::Error>>,
) -> ExecutionOperationResult<Box<dyn std::error::Error>> {
    let code = CommandErrorCode::try_from(code)
        .map_err(|code| format!("Invalid queued-steer error code: {}", code.as_str()))?;
    Ok(Box::new(QueueEntrySteerError::new(
        code, message, status, outcome, control, cause,
    )))
}

fn queue_capture_error(
    cause: Box<dyn std::error::Error>,
    control: &StoredChatExecutionControlState,
) -> ExecutionOperationResult<Box<dyn std::error::Error>> {
    if let Some(domain) = execution_domain_error(cause.as_ref())
        && queue_error_status(domain.code).0 != ErrorCode::INTERNAL_ERROR
    {
        return queue_error(
            domain.code,
            domain.message.clone(),
            domain.status,
            SteerDeliveryOutcome::NotSent,
            Some(control),
            Some(cause),
        );
    }
    queue_error(
        ErrorCode::STEER_NOT_DELIVERED,
        STEER_NOT_DELIVERED_MESSAGE,
        500,
        SteerDeliveryOutcome::NotSent,
        Some(control),
        Some(cause),
    )
}

fn queue_observation_error(control: &StoredChatExecutionControlState, entry: &str) -> ErrorCode {
    if control
        .recently_dispatched
        .iter()
        .any(|item| item.entry_id == entry)
    {
        ErrorCode::QUEUE_ENTRY_ALREADY_SENT
    } else if control
        .entries
        .iter()
        .any(|item| item.id == entry && item.status == StoredQueueEntryStatus::Steering)
    {
        ErrorCode::QUEUE_ENTRY_IN_FLIGHT
    } else {
        ErrorCode::QUEUE_ENTRY_NOT_FOUND
    }
}

pub(super) fn queue_error_status(code: ErrorCode) -> (ErrorCode, u16) {
    match code {
        ErrorCode::QUEUE_ENTRY_NOT_FOUND => (code, 404),
        ErrorCode::QUEUE_ENTRY_ALREADY_SENT
        | ErrorCode::QUEUE_ENTRY_IN_FLIGHT
        | ErrorCode::QUEUE_ENTRY_REVISION_CONFLICT
        | ErrorCode::QUEUE_ENTRY_REORDER_CONFLICT => (code, 409),
        ErrorCode::QUEUE_STEER_FINALIZATION_FAILED | ErrorCode::QUEUE_STEER_RECOVERY_FAILED => {
            (code, 500)
        }
        code => steer_error_status(code),
    }
}
