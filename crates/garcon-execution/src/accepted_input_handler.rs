//! Drives accepted commands through the coordinator and queue-control ports.
//! Queued input is only recorded here as queue control; the drainer owns the
//! synchronous durable admission before it dispatches the turn.

use std::{error::Error, future::Future, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    domain_error::DomainError,
    errors::{DiagnosticError, ErrorMetadata},
    event_loop::microtask_hop,
    log::{Logger, ScopedLogger, create_logger},
    panic_containment::{contain_future, contain_sync, defer, spawn_started_contained, test_fault},
};
use garcon_contract::{
    chat_command_contracts::{CommandErrorCode, SteerDeliveryOutcome},
    error_codes::ErrorCode,
    queue_state::AutomaticQueuePauseKind,
    user_message_presentation::UserMessagePresentation,
};
use garcon_interface::execution::AgentExecutionAdmission;

use crate::{
    chat_execution_control_operations::{
        ChatExecutionControlOperations, QueueEntryMutationResult, QueueMoveResult, ReservedSteer,
    },
    chat_execution_control_transitions::{
        DeleteQueueEntryInput, MoveQueueEntryInput, ObservedQueueEntry, QueueCommandIdentity,
        QueueEntryInput, ReplaceQueueEntryInput,
    },
    control_state::{
        StoredChatExecutionControlState, StoredQueueEntryStatus, StoredQueueSubmissionIdentity,
        has_pending_turn_input,
    },
    execution_errors::{execution_domain_error, is_recoverable_preamble_admission_error},
    execution_ownership::AdmissionAbortReason,
    queue_steer_error::QueueEntrySteerError,
    runtime_router_errors::is_lost_launch_reply,
    session_types::{AgentSteerOptions, RunAgentTurnOptions},
    steering_errors::{
        QUEUE_STEER_FINALIZATION_FAILED_MESSAGE, QUEUE_STEER_RECOVERY_FAILED_MESSAGE,
        STEER_NOT_DELIVERED_MESSAGE, STEER_OUTCOME_UNKNOWN_MESSAGE, SteerDeliveryError,
        SteerDeliveryFailureOutcome,
    },
    turn_identity::TurnIdentity,
    types::{
        AcceptedDirectInput, AcceptedDirectOperation, AcceptedExecutionCommand,
        AcceptedQueueCreate, AcceptedQueueDelete, AcceptedQueueEntrySteer,
        AcceptedQueueEntrySteerMark, AcceptedQueueEntrySteerOutcome, AcceptedQueueMove,
        AcceptedQueueReplace, AcceptedQueueSteerCreate, AcceptedSteerInput, AcceptedSteerOutcome,
        AfterPendingRegistered, BeforeFailureRelease, CapturedSteerTarget, CommandSettlementPort,
        DirectDispatch, DirectInputPreparation, DirectInputPreparationContext,
        DirectInputScheduleOutcome, DirectTurnReservation, ExecutionOperationResult,
        LocalExecutionFuture, PreScheduleFailure, ProjectAdmissionPort, QueueCommandMutationResult,
        QueueEntryMutationError, QueuePauseChangedError, UserInputAdmissionOptions,
        contained_result,
    },
};

mod direct;
mod steer;

pub struct AcceptedSteerDelivery<'a> {
    pub chat_id: &'a str,
    pub content: &'a str,
    pub provider_content: &'a str,
    pub options: AgentSteerOptions,
    pub target: &'a CapturedSteerTarget,
    pub after_pending_registered: AfterPendingRegistered<'a>,
    pub user_message_presentation: Option<UserMessagePresentation>,
}

#[async_trait(?Send)]
pub trait AcceptedInputCoordinator {
    fn request_drain(&self, chat_id: &str, context: &str) -> ExecutionOperationResult<()>;
    fn reserve_direct(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<DirectTurnReservation>;
    fn checkpoint(&self, reservation: &DirectTurnReservation) -> ExecutionOperationResult<()>;
    async fn has_matching_input(
        &self,
        chat_id: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool>;
    async fn admit_input(
        &self,
        chat_id: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool>;
    fn discard_prepared_input(
        &self,
        chat_id: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()>;
    async fn release_direct(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()>;
    fn run_direct(
        self: Rc<Self>,
        reservation: DirectTurnReservation,
        content: String,
        options: RunAgentTurnOptions,
        dispatch: Option<DirectDispatch>,
        before_failure_release: Option<BeforeFailureRelease>,
    ) -> LocalExecutionFuture<'static>;
    fn track_dispatch(&self, task: LocalExecutionFuture<'static>) -> ExecutionOperationResult<()>;
    async fn steer(
        &self,
        input: AcceptedSteerDelivery<'_>,
    ) -> ExecutionOperationResult<AcceptedSteerOutcome>;
}

#[async_trait(?Send)]
pub trait AcceptedInputControls {
    async fn create(
        &self,
        chat: &str,
        input: &QueueEntryInput,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<QueueEntryMutationResult>;
    async fn replace(
        &self,
        chat: &str,
        input: &ReplaceQueueEntryInput,
    ) -> ExecutionOperationResult<QueueEntryMutationResult>;
    async fn delete(
        &self,
        chat: &str,
        input: &DeleteQueueEntryInput,
    ) -> ExecutionOperationResult<QueueCommandMutationResult>;
    async fn move_entry(
        &self,
        chat: &str,
        input: &MoveQueueEntryInput,
    ) -> ExecutionOperationResult<QueueMoveResult>;
    async fn create_steer(
        &self,
        chat: &str,
        content: &str,
        raw_content: Option<&str>,
        command: &QueueCommandIdentity,
        submission: &StoredQueueSubmissionIdentity,
    ) -> ExecutionOperationResult<QueueCommandMutationResult>;
    async fn mark_steer(
        &self,
        chat: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn reserve_steer(
        &self,
        chat: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<ReservedSteer>;
    async fn consume_steer(
        &self,
        chat: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn release_steer(
        &self,
        chat: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn requeue_and_pause(
        &self,
        chat: &str,
        entry_id: &str,
        kind: AutomaticQueuePauseKind,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn read(&self, chat: &str) -> ExecutionOperationResult<StoredChatExecutionControlState>;
}

#[async_trait(?Send)]
impl AcceptedInputControls for ChatExecutionControlOperations {
    async fn create(
        &self,
        chat: &str,
        input: &QueueEntryInput,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        ChatExecutionControlOperations::create(self, chat, input, deadline).await
    }
    async fn replace(
        &self,
        chat: &str,
        input: &ReplaceQueueEntryInput,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        ChatExecutionControlOperations::replace(self, chat, input).await
    }
    async fn delete(
        &self,
        chat: &str,
        input: &DeleteQueueEntryInput,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        ChatExecutionControlOperations::delete(self, chat, input).await
    }
    async fn move_entry(
        &self,
        chat: &str,
        input: &MoveQueueEntryInput,
    ) -> ExecutionOperationResult<QueueMoveResult> {
        ChatExecutionControlOperations::move_entry(self, chat, input).await
    }
    async fn create_steer(
        &self,
        chat: &str,
        content: &str,
        raw_content: Option<&str>,
        command: &QueueCommandIdentity,
        submission: &StoredQueueSubmissionIdentity,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        ChatExecutionControlOperations::create_steer(
            self,
            chat,
            content,
            raw_content,
            command,
            submission,
        )
        .await
    }
    async fn mark_steer(
        &self,
        chat: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionControlOperations::mark_steer(self, chat, input).await
    }
    async fn reserve_steer(
        &self,
        chat: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<ReservedSteer> {
        ChatExecutionControlOperations::reserve_steer(self, chat, input).await
    }
    async fn consume_steer(
        &self,
        chat: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionControlOperations::consume_steer(self, chat, entry_id).await
    }
    async fn release_steer(
        &self,
        chat: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionControlOperations::release_steer(self, chat, entry_id).await
    }
    async fn requeue_and_pause(
        &self,
        chat: &str,
        entry_id: &str,
        kind: AutomaticQueuePauseKind,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionControlOperations::requeue_and_pause(self, chat, entry_id, kind).await
    }
    async fn read(&self, chat: &str) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionControlOperations::read(self, chat).await
    }
}

pub struct AcceptedInputDeps {
    pub controls: Rc<dyn AcceptedInputControls>,
    pub coordinator: Rc<dyn AcceptedInputCoordinator>,
    pub project_admission: Rc<dyn ProjectAdmissionPort>,
}

pub struct AcceptedInputHandler {
    controls: Rc<dyn AcceptedInputControls>,
    coordinator: Rc<dyn AcceptedInputCoordinator>,
    project_admission: Rc<dyn ProjectAdmissionPort>,
    performance_now: Box<dyn Fn() -> f64>,
    new_id: Box<dyn Fn() -> String>,
    logger: ScopedLogger,
}

impl AcceptedInputHandler {
    pub fn new(
        deps: AcceptedInputDeps,
        performance_now: impl Fn() -> f64 + 'static,
        new_id: impl Fn() -> String + 'static,
    ) -> Self {
        Self {
            controls: deps.controls,
            coordinator: deps.coordinator,
            project_admission: deps.project_admission,
            performance_now: Box::new(performance_now),
            new_id: Box::new(new_id),
            logger: create_logger("accepted-input"),
        }
    }

    pub async fn enqueue(
        &self,
        input: AcceptedQueueCreate,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        let command = input.command.for_settlement();
        let result = async {
            let result = self
                .controls
                .create(
                    &command.chat_id,
                    &QueueEntryInput {
                        owner: input.owner,
                        content: input.content,
                        raw_content: input.raw_content,
                        images: input.images,
                        command: Some(queue_identity(&input.command)),
                        submission: Some(StoredQueueSubmissionIdentity {
                            expected_queue_destination: input.expected_queue_destination,
                            handoff: input.handoff,
                            client_message_id: input.client_message_id,
                            transcript_view_id: input.transcript_view_id,
                            excluded_resend_ordinals: input
                                .excluded_resend_ordinals
                                .filter(|list| !list.is_empty()),
                        }),
                    },
                    input.admission_deadline,
                )
                .await?;
            input
                .settlement
                .settle_queue_mutation(&command, &result.value.entry_id)
                .await?;
            self.coordinator
                .request_drain(&command.chat_id, "accepted enqueue")?;
            Ok(result)
        }
        .await;
        settle_queue_failure(&*input.settlement, &command, result).await
    }

    pub async fn replace(
        &self,
        input: AcceptedQueueReplace,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        let command = input.command.for_settlement();
        let result = async {
            let result = self
                .controls
                .replace(
                    &command.chat_id,
                    &ReplaceQueueEntryInput {
                        entry_id: input.command.entry_id.clone(),
                        content: input.content,
                        raw_content: input.raw_content,
                        expected_revision: input.expected_revision,
                        command: Some(queue_identity(&input.command)),
                    },
                )
                .await?;
            input
                .settlement
                .settle_queue_mutation(&command, &result.value.entry_id)
                .await?;
            Ok(result)
        }
        .await;
        settle_queue_failure(&*input.settlement, &command, result).await
    }

    pub async fn delete(
        &self,
        input: AcceptedQueueDelete,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        let command = input.command.for_settlement();
        let result = async {
            let result = self
                .controls
                .delete(
                    &command.chat_id,
                    &DeleteQueueEntryInput {
                        entry_id: input.command.entry_id.clone(),
                        command: Some(queue_identity(&input.command)),
                    },
                )
                .await?;
            input
                .settlement
                .settle_queue_mutation(&command, &result.entry_id)
                .await?;
            if !result.duplicate {
                self.coordinator
                    .request_drain(&command.chat_id, "queued entry delete")?;
            }
            Ok(result)
        }
        .await;
        settle_queue_failure(&*input.settlement, &command, result).await
    }

    pub async fn move_entry(
        &self,
        input: AcceptedQueueMove,
    ) -> ExecutionOperationResult<QueueMoveResult> {
        let command = input.command.for_settlement();
        let result = async {
            let result = self
                .controls
                .move_entry(
                    &command.chat_id,
                    &MoveQueueEntryInput {
                        entry_id: input.command.entry_id.clone(),
                        target_entry_id: input.target_entry_id,
                        placement: input.placement,
                        expected_reorder_revision: input.expected_reorder_revision,
                        expected_source_revision: input.expected_source_revision,
                        expected_target_revision: input.expected_target_revision,
                        command: Some(queue_identity(&input.command)),
                    },
                )
                .await?;
            input
                .settlement
                .settle_queue_mutation(&command, &result.entry_id)
                .await?;
            if !result.duplicate {
                self.coordinator
                    .request_drain(&command.chat_id, "queued entry move_entry")?;
            }
            Ok(result)
        }
        .await;
        settle_queue_failure(&*input.settlement, &command, result).await
    }
}

async fn settle_queue_failure<T>(
    settlement: &dyn CommandSettlementPort,
    command: &AcceptedExecutionCommand,
    result: ExecutionOperationResult<T>,
) -> ExecutionOperationResult<T> {
    if let Err(error) = &result {
        settlement
            .settle_queue_mutation_failure(command, error.as_ref())
            .await?;
    }
    result
}

fn queue_identity(command: &AcceptedExecutionCommand<String>) -> QueueCommandIdentity {
    QueueCommandIdentity {
        key: command.key.clone(),
        entry_id: command.entry_id.clone(),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ExecutionAggregateError {
    pub primary: AdmissionAbortReason,
    pub secondary: Box<dyn Error>,
    pub message: String,
}

impl DiagnosticError for ExecutionAggregateError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "AggregateError",
            code: None,
        }
    }
}

pub(crate) fn aggregate_failure(
    primary: AdmissionAbortReason,
    secondary: Box<dyn Error>,
    message: String,
) -> Box<dyn Error> {
    Box::new(ExecutionAggregateError {
        primary,
        secondary,
        message,
    })
}
