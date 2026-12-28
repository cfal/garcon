use super::*;
use crate::queued_steer_delivery::pending_steer_outcome;

impl AcceptedInputHandler {
    pub async fn steer(
        &self,
        input: AcceptedSteerInput,
    ) -> ExecutionOperationResult<AcceptedSteerOutcome> {
        let result: ExecutionOperationResult<_> = async {
            let outcome = self
                .deliver_steer(
                    &input,
                    &input.command,
                    &input.content,
                    input.question_reply.clone(),
                    input.user_message_presentation.clone(),
                    || {},
                )
                .await?;
            settle_steer_outcome(&*input.settlement, &input.command, &outcome).await?;
            Ok(outcome)
        }
        .await;
        if let Err(error) = &result {
            input
                .settlement
                .settle_steer_failure(&input.command, error.as_ref(), None)
                .await?;
        }
        result
    }

    pub async fn enqueue_steer(
        &self,
        input: AcceptedQueueSteerCreate,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        let command = input.command.for_settlement();
        let result: ExecutionOperationResult<_> = async {
            let result = self
                .controls
                .create_steer(
                    &command.chat_id,
                    &input.content,
                    &queue_identity(&input.command),
                    &StoredQueueSubmissionIdentity {
                        expected_queue_destination: None,
                        handoff: None,
                        client_message_id: input.client_message_id,
                        transcript_view_id: input.transcript_view_id,
                        excluded_resend_ordinals: None,
                        script_profile: Default::default(),
                    },
                )
                .await?;
            input
                .settlement
                .settle_queue_mutation(&command, &result.entry_id)
                .await?;
            self.coordinator
                .request_drain(&command.chat_id, "accepted steer queued")?;
            Ok(result)
        }
        .await;
        if let Err(error) = &result {
            input
                .settlement
                .settle_steer_failure(&command, error.as_ref(), None)
                .await?;
        }
        result
    }

    pub async fn mark_queue_entry_steer(
        &self,
        input: AcceptedQueueEntrySteerMark,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let command = input.command.for_settlement();
        let control = match self
            .controls
            .mark_steer(
                &command.chat_id,
                &ObservedQueueEntry {
                    entry_id: input.command.entry_id.clone(),
                    expected_revision: input.expected_revision,
                    expected_reorder_revision: input.expected_reorder_revision,
                },
            )
            .await
        {
            Ok(control) => control,
            Err(error) => {
                let wrapped = queue_steer_error(error, SteerDeliveryOutcome::NotSent, None);
                self.settle_queue_steer_failure(
                    &*input.settlement,
                    &command,
                    &wrapped,
                    SteerDeliveryOutcome::NotSent,
                )
                .await;
                return Err(Box::new(wrapped));
            }
        };
        input
            .settlement
            .settle_queue_mutation(&command, &input.command.entry_id)
            .await?;
        self.coordinator
            .request_drain(&command.chat_id, "queued message kept as a steer")?;
        Ok(control)
    }

    pub async fn steer_queue_entry(
        &self,
        input: AcceptedQueueEntrySteer,
    ) -> ExecutionOperationResult<AcceptedQueueEntrySteerOutcome> {
        let command = input.steer.command.for_settlement();
        let chat = command.chat_id.as_str();
        let entry_id = &input.steer.command.entry_id;
        let settlement = &*input.steer.settlement;
        let reservation = match self
            .controls
            .reserve_steer(
                chat,
                &ObservedQueueEntry {
                    entry_id: entry_id.clone(),
                    expected_revision: input.expected_revision,
                    expected_reorder_revision: input.expected_reorder_revision,
                },
            )
            .await
        {
            Ok(reservation) => reservation,
            Err(error) => {
                let wrapped = queue_steer_error(error, SteerDeliveryOutcome::NotSent, None);
                self.settle_queue_steer_failure(
                    settlement,
                    &command,
                    &wrapped,
                    SteerDeliveryOutcome::NotSent,
                )
                .await;
                return Err(Box::new(wrapped));
            }
        };
        let mut recorded = false;
        let outcome = match self
            .deliver_steer(
                &input.steer,
                &command,
                &reservation.entry.content,
                None,
                None,
                || recorded = true,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                let unknown = error
                    .downcast_ref::<SteerDeliveryError>()
                    .is_some_and(|error| error.outcome == SteerDeliveryFailureOutcome::Unknown);
                let receipt = if unknown {
                    PendingSteerOutcome::Unknown
                } else {
                    PendingSteerOutcome::NotSent
                };
                let wrapped = if recorded || unknown {
                    self.consume_failed_queue_steer(settlement, &command, entry_id, error, receipt)
                        .await
                } else {
                    self.release_rejected_queue_steer(settlement, &command, entry_id, error)
                        .await
                };
                return Err(Box::new(wrapped));
            }
        };
        let control = match self
            .controls
            .consume_steer(
                chat,
                entry_id,
                pending_steer_outcome(outcome.acknowledgement),
            )
            .await
        {
            Ok(control) => control,
            Err(error) => {
                return Err(Box::new(
                    self.fail_accepted_queue_finalization(settlement, &command, entry_id, error)
                        .await,
                ));
            }
        };
        self.coordinator
            .request_drain(chat, "queued steer consumed")?;
        if let Err(error) = settle_steer_outcome(settlement, &command, &outcome).await {
            self.logger.error(&format!(
                "queued steer ledger settlement failed: {chat}/{entry_id}: {error}"
            ));
        }
        Ok(AcceptedQueueEntrySteerOutcome { outcome, control })
    }

    pub async fn recover_queue_entry_steer(
        &self,
        chat_id: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let control = self.controls.read(chat_id).await?;
        let source = control.entries.iter().find(|entry| entry.id == entry_id);
        if !source.is_some_and(|entry| {
            matches!(
                entry.status,
                StoredQueueEntryStatus::Queued | StoredQueueEntryStatus::Steering
            )
        }) {
            return Ok(control.as_ref().clone());
        }
        self.requeue_completion_uncertain(chat_id, entry_id).await
    }

    async fn deliver_steer<EntryId>(
        &self,
        input: &AcceptedSteerInput<EntryId>,
        command: &AcceptedExecutionCommand,
        content: &str,
        question_reply: Option<garcon_contract::async_user_questions::AsyncQuestionReply>,
        user_message_presentation: Option<UserMessagePresentation>,
        mark_recorded: impl FnOnce(),
    ) -> ExecutionOperationResult<AcceptedSteerOutcome> {
        self.coordinator
            .steer(AcceptedSteerDelivery {
                chat_id: &command.chat_id,
                content,
                provider_content: &input.provider_content,
                options: AgentSteerOptions {
                    client_request_id: command.client_request_id.clone(),
                    client_message_id: input.client_message_id.clone(),
                    transcript_view_id: input.transcript_view_id.clone(),
                    question_reply,
                },
                target: &input.target,
                after_pending_registered: Box::new(move |turn_id| {
                    mark_recorded();
                    Box::pin(async move {
                        input
                            .settlement
                            .mark_scheduled(command, Some(&turn_id))
                            .await
                    })
                }),
                user_message_presentation,
            })
            .await
    }

    async fn requeue_completion_uncertain(
        &self,
        chat_id: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.controls
            .requeue_and_pause(
                chat_id,
                entry_id,
                AutomaticQueuePauseKind::CompletionUncertain,
            )
            .await
    }

    async fn consume_failed_queue_steer(
        &self,
        settlement: &dyn CommandSettlementPort,
        command: &AcceptedExecutionCommand,
        entry_id: &str,
        error: Box<dyn Error>,
        receipt: PendingSteerOutcome,
    ) -> QueueEntrySteerError {
        let chat = command.chat_id.as_str();
        let delivery = match receipt {
            PendingSteerOutcome::NotSent => SteerDeliveryOutcome::NotSent,
            PendingSteerOutcome::Unknown => SteerDeliveryOutcome::Unknown,
            PendingSteerOutcome::Submitted | PendingSteerOutcome::Confirmed => {
                SteerDeliveryOutcome::Accepted
            }
        };
        let result: ExecutionOperationResult<_> = async {
            let control = self.controls.consume_steer(chat, entry_id, receipt).await?;
            self.coordinator
                .request_drain(chat, "unconfirmed queued steer consumed")?;
            Ok(control)
        }
        .await;
        let wrapped = match result {
            Ok(control) => queue_steer_error(error, delivery, Some(&control)),
            Err(consume_error) if is_missing_session(consume_error.as_ref()) => {
                queue_steer_error(consume_error, delivery, None)
            }
            Err(_) => {
                let control = match self.requeue_completion_uncertain(chat, entry_id).await {
                    Ok(control) => Some(control),
                    Err(pause_error) => {
                        self.logger.error(&format!("unconfirmed queued steer recovery failed: {chat}/{entry_id}: {pause_error}"));
                        None
                    }
                };
                queue_steer_error(error, delivery, control.as_ref())
            }
        };
        self.settle_queue_steer_failure(settlement, command, &wrapped, delivery)
            .await;
        wrapped
    }

    async fn release_rejected_queue_steer(
        &self,
        settlement: &dyn CommandSettlementPort,
        command: &AcceptedExecutionCommand,
        entry_id: &str,
        error: Box<dyn Error>,
    ) -> QueueEntrySteerError {
        let chat = command.chat_id.as_str();
        let result: ExecutionOperationResult<_> = async {
            let control = self.controls.release_steer(chat, entry_id).await?;
            self.coordinator
                .request_drain(chat, "rejected queued steer released")?;
            Ok(control)
        }
        .await;
        let wrapped = match result {
            Ok(control) => queue_steer_error(error, SteerDeliveryOutcome::NotSent, Some(&control)),
            Err(release_error) if is_missing_session(release_error.as_ref()) => {
                queue_steer_error(release_error, SteerDeliveryOutcome::NotSent, None)
            }
            Err(release_error) => match self.requeue_completion_uncertain(chat, entry_id).await {
                Ok(control) => {
                    queue_steer_error(error, SteerDeliveryOutcome::NotSent, Some(&control))
                }
                Err(recovery_error) => QueueEntrySteerError::new(
                    queue_steer_domain_error_code(ErrorCode::QUEUE_STEER_RECOVERY_FAILED),
                    QUEUE_STEER_RECOVERY_FAILED_MESSAGE,
                    500,
                    SteerDeliveryOutcome::NotSent,
                    None,
                    Some(aggregate_failure(
                        Rc::new(release_error),
                        recovery_error,
                        String::new(),
                    )),
                ),
            },
        };
        self.settle_queue_steer_failure(
            settlement,
            command,
            &wrapped,
            SteerDeliveryOutcome::NotSent,
        )
        .await;
        wrapped
    }

    async fn fail_accepted_queue_finalization(
        &self,
        settlement: &dyn CommandSettlementPort,
        command: &AcceptedExecutionCommand,
        entry_id: &str,
        error: Box<dyn Error>,
    ) -> QueueEntrySteerError {
        let wrapped = if is_missing_session(error.as_ref()) {
            queue_steer_error(error, SteerDeliveryOutcome::Accepted, None)
        } else {
            let chat = command.chat_id.as_str();
            let control = match self.requeue_completion_uncertain(chat, entry_id).await {
                Ok(control) => Some(control),
                Err(pause_error) => {
                    self.logger.error(&format!(
                        "accepted queued steer recovery failed: {chat}/{entry_id}: {pause_error}"
                    ));
                    None
                }
            };
            QueueEntrySteerError::new(
                queue_steer_domain_error_code(ErrorCode::QUEUE_STEER_FINALIZATION_FAILED),
                QUEUE_STEER_FINALIZATION_FAILED_MESSAGE,
                500,
                SteerDeliveryOutcome::Accepted,
                control.as_ref(),
                Some(error),
            )
        };
        self.settle_queue_steer_failure(
            settlement,
            command,
            &wrapped,
            SteerDeliveryOutcome::Accepted,
        )
        .await;
        wrapped
    }

    async fn settle_queue_steer_failure(
        &self,
        settlement: &dyn CommandSettlementPort,
        command: &AcceptedExecutionCommand,
        error: &(dyn Error + 'static),
        outcome: SteerDeliveryOutcome,
    ) {
        if let Err(error) = settlement
            .settle_steer_failure(command, error, Some(outcome))
            .await
        {
            self.logger.error(&format!(
                "queued steer failure settlement failed: {}/{}: {error}",
                command.chat_id,
                command.entry_id.as_deref().unwrap_or_default()
            ));
        }
    }
}

async fn settle_steer_outcome(
    settlement: &dyn CommandSettlementPort,
    command: &AcceptedExecutionCommand,
    outcome: &AcceptedSteerOutcome,
) -> ExecutionOperationResult<()> {
    match outcome.acknowledgement {
        Some(acknowledgement) => {
            settlement
                .settle_steer_success(command, &outcome.turn_id, acknowledgement)
                .await
        }
        None => settlement.settle_duplicate_input(command).await,
    }
}

fn is_missing_session(error: &(dyn Error + 'static)) -> bool {
    execution_domain_error(error).is_some_and(|domain| domain.code == ErrorCode::SESSION_NOT_FOUND)
}

fn queue_steer_error(
    error: Box<dyn Error>,
    delivery_outcome: SteerDeliveryOutcome,
    control: Option<&StoredChatExecutionControlState>,
) -> QueueEntrySteerError {
    let error = match error.downcast::<QueueEntrySteerError>() {
        Ok(error) => return *error,
        Err(error) => error,
    };
    if let Some(domain) = execution_domain_error(error.as_ref()) {
        let intrinsic_control = error
            .downcast_ref::<QueueEntryMutationError>()
            .map(|error| error.control.as_ref())
            .or_else(|| {
                error
                    .downcast_ref::<QueuePauseChangedError>()
                    .map(|error| error.control.as_ref())
            });
        let code = queue_steer_domain_error_code(domain.code);
        let message = domain.message.clone();
        let status = domain.status;
        let control = control.or(intrinsic_control).cloned();
        return QueueEntrySteerError::new(
            code,
            message,
            status,
            delivery_outcome,
            control.as_ref(),
            Some(error),
        );
    }
    let (code, message) = if delivery_outcome == SteerDeliveryOutcome::Unknown {
        (
            ErrorCode::STEER_OUTCOME_UNKNOWN,
            STEER_OUTCOME_UNKNOWN_MESSAGE,
        )
    } else {
        (ErrorCode::STEER_NOT_DELIVERED, STEER_NOT_DELIVERED_MESSAGE)
    };
    QueueEntrySteerError::new(
        queue_steer_domain_error_code(code),
        message,
        500,
        delivery_outcome,
        control,
        Some(error),
    )
}

fn queue_steer_domain_error_code(code: ErrorCode) -> CommandErrorCode {
    let code = match code {
        ErrorCode::VALIDATION_FAILED
        | ErrorCode::SESSION_NOT_FOUND
        | ErrorCode::SESSION_BUSY
        | ErrorCode::QUEUE_ENTRY_NOT_FOUND
        | ErrorCode::QUEUE_ENTRY_ALREADY_SENT
        | ErrorCode::QUEUE_ENTRY_IN_FLIGHT
        | ErrorCode::QUEUE_ENTRY_REVISION_CONFLICT
        | ErrorCode::QUEUE_ENTRY_REORDER_CONFLICT
        | ErrorCode::STEER_NOT_DELIVERED
        | ErrorCode::STEER_OUTCOME_UNKNOWN
        | ErrorCode::STEER_PROVIDER_REJECTED
        | ErrorCode::STEER_TURN_UNAVAILABLE
        | ErrorCode::STEER_TURN_CHANGED
        | ErrorCode::STEER_TURN_NOT_STEERABLE
        | ErrorCode::STEER_CAPACITY_EXHAUSTED
        | ErrorCode::QUEUE_STEER_FINALIZATION_FAILED
        | ErrorCode::QUEUE_STEER_RECOVERY_FAILED
        | ErrorCode::OPERATION_UNSUPPORTED
        | ErrorCode::SERVER_SHUTTING_DOWN => code,
        _ => ErrorCode::INTERNAL_ERROR,
    };
    CommandErrorCode::try_from(code).expect("queue steer command error code")
}
