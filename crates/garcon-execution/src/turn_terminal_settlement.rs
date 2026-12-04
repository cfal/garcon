//! Event wiring calls settlement on its per-chat task queue after transcript
//! rows have been published, before the public terminal lifecycle events.

use std::{cell::Cell, error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::errors::{ErrorInput, error_metadata};
use garcon_contract::{
    agents::AgentExecutionPolicy, chat_id::ChatId, chat_stop::ChatStopOutcome,
    command_output::CommandWorkingDirectory,
};
use serde::Serialize;

use crate::{
    chat_execution_control_operations::ChatExecutionControlOperations,
    chat_execution_control_transitions::FailurePauseCause,
    execution_attempt::QueueExecutionAttempt,
    execution_ownership::{AdmissionAbortReason, ExecutionOwnership},
    turn_identity::{TurnCommandType, TurnIdentity, TurnReceiptOwner},
    types::{ExecutionOperationResult, execution_error_input},
};

pub trait ProducerLeaseState {
    fn closed(&self) -> bool;
}

#[derive(Clone)]
pub struct TurnExecutionSnapshot {
    pub agent_id: String,
    pub executor_id: String,
    pub project_path: String,
    pub transcript_view_id: String,
    pub producer_lease: Rc<dyn ProducerLeaseState>,
}

#[derive(Clone, Default)]
pub struct TurnEventMetadata {
    pub client_request_id: Option<String>,
    pub client_message_id: Option<String>,
    pub command_type: Option<TurnCommandType>,
    pub upstream_request_id: Option<String>,
    pub turn_id: Option<String>,
    pub agent_ownership_epoch: Option<String>,
    pub turn_owner: Option<TurnReceiptOwner>,
    pub entry_ids: Option<Vec<String>>,
    pub execution_snapshot: Option<TurnExecutionSnapshot>,
    pub working_directory: Option<CommandWorkingDirectory>,
    pub terminal_visibility: TerminalVisibility,
}

#[derive(Clone, Default)]
pub struct TerminalVisibility(Option<Rc<Cell<bool>>>);

impl TerminalVisibility {
    pub(crate) fn pending_commit() -> Self {
        Self(Some(Rc::new(Cell::new(false))))
    }

    pub(crate) fn start_compensated(&self) {
        if let Some(compensated) = &self.0 {
            compensated.set(true);
        }
    }

    pub fn survives_start_compensation(&self) -> bool {
        self.0.as_ref().is_some_and(|compensated| compensated.get())
    }
}

impl TurnEventMetadata {
    pub(crate) fn identity(&self) -> TurnIdentity {
        TurnIdentity {
            turn_id: self.turn_id.clone(),
            client_request_id: self.client_request_id.clone(),
        }
    }
}

/// The queued publication that owns processing for this terminal's retirement.
pub struct TerminalProjection {
    chat_id: ChatId,
    turn: Option<TurnEventMetadata>,
}

impl TerminalProjection {
    pub fn new(chat_id: ChatId, turn: Option<TurnEventMetadata>) -> Self {
        Self { chat_id, turn }
    }

    pub fn chat_id(&self) -> &ChatId {
        &self.chat_id
    }

    pub fn turn(&self) -> Option<&TurnEventMetadata> {
        self.turn.as_ref()
    }

    pub(crate) fn owns_retirement(&self, chat: &str, attempt: &QueueExecutionAttempt) -> bool {
        self.chat_id.as_str() == chat
            && attempt.matches(self.turn().map(TurnEventMetadata::identity).as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WorkingDirectorySettlement {
    Settled,
    Failed { message: String },
}

#[async_trait(?Send)]
pub trait WorkingDirectorySettlementPort {
    async fn settle(
        &self,
        chat_id: &str,
        turn: &TurnEventMetadata,
        is_current: &dyn Fn() -> bool,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement>;
}

#[async_trait(?Send)]
pub trait InterruptAgentTurnHost {
    async fn abort_session(&self, chat_id: &str) -> ExecutionOperationResult<bool>;
    async fn abort_at_marker(
        &self,
        chat_id: &str,
        marker: crate::chat_owner::StopPositioned,
    ) -> ExecutionOperationResult<bool> {
        marker.cancel_admission();
        self.abort_session(chat_id).await
    }
    async fn position_idle_stop(
        &self,
        _chat: &str,
        marker: crate::chat_owner::StopPositioned,
    ) -> ExecutionOperationResult<()> {
        drop(marker);
        Ok(())
    }
    fn retire(
        &self,
        chat_id: &str,
        attempt: &Rc<QueueExecutionAttempt>,
        reason: &AdmissionAbortReason,
    ) -> ExecutionOperationResult<()>;
}

#[async_trait(?Send)]
pub trait TerminalSettlementHost {
    fn execution_policy(&self, chat_id: &str) -> ExecutionOperationResult<AgentExecutionPolicy>;
    fn retire(
        &self,
        chat_id: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutionOperationResult<()>;
    async fn check_idle(&self, chat_id: &str) -> ExecutionOperationResult<()>;
}

#[async_trait(?Send)]
pub trait TerminalSettlementControl {
    async fn pause_after_failure(
        &self,
        chat_id: &str,
        cause: &FailurePauseCause,
    ) -> ExecutionOperationResult<()>;
}

#[async_trait(?Send)]
impl TerminalSettlementControl for ChatExecutionControlOperations {
    async fn pause_after_failure(
        &self,
        chat_id: &str,
        cause: &FailurePauseCause,
    ) -> ExecutionOperationResult<()> {
        ChatExecutionControlOperations::pause_after_failure(self, chat_id, cause).await
    }
}

pub struct TerminalSettlementDependencies<'a> {
    pub ownership: &'a ExecutionOwnership,
    pub control: &'a dyn TerminalSettlementControl,
    pub working_directory: Option<&'a dyn WorkingDirectorySettlementPort>,
    pub host: &'a dyn TerminalSettlementHost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTurnSettlementOutcome {
    Finished,
    Failed,
}

pub async fn interrupt_agent_turn(
    ownership: &ExecutionOwnership,
    host: &dyn InterruptAgentTurnHost,
    chat_id: &str,
) -> ExecutionOperationResult<ChatStopOutcome> {
    interrupt_agent_turn_at_marker(
        ownership,
        host,
        chat_id,
        Box::new(|| {}),
        interruption_reason(),
    )
    .await
}

pub(crate) fn interruption_reason() -> AdmissionAbortReason {
    Rc::new(Box::new(std::io::Error::other(
        "Turn interrupted by the user",
    )))
}

pub(crate) async fn interrupt_agent_turn_at_marker(
    ownership: &ExecutionOwnership,
    host: &dyn InterruptAgentTurnHost,
    chat_id: &str,
    publish: Box<dyn FnOnce()>,
    interruption: AdmissionAbortReason,
) -> ExecutionOperationResult<ChatStopOutcome> {
    let attempt = ownership.attempt(chat_id);
    let already_terminal = attempt
        .as_ref()
        .is_some_and(|attempt| attempt.has_terminal_commit());
    if already_terminal {
        host.position_idle_stop(
            chat_id,
            crate::chat_owner::StopPositioned::publication(publish),
        )
        .await?;
        return Ok(ChatStopOutcome::AlreadyIdle);
    }
    let marker = crate::chat_owner::StopPositioned {
        publish,
        cancel_admission: attempt.as_ref().and_then(|attempt| {
            let admission = ownership.admission_for_attempt(chat_id, attempt)?;
            let reason = interruption.clone();
            Some(Box::new(move || admission.abort(&reason)) as Box<dyn FnOnce()>)
        }),
    };
    let acknowledged = host.abort_at_marker(chat_id, marker).await?;
    if !acknowledged && attempt.is_none() {
        return Ok(ChatStopOutcome::AlreadyIdle);
    }
    if let Some(attempt) = attempt
        && ownership.is_current_attempt(chat_id, &attempt)
    {
        if attempt.has_terminal_commit() && !acknowledged {
            return Ok(ChatStopOutcome::AlreadyIdle);
        }
        host.retire(chat_id, &attempt, &interruption)?;
    }
    Ok(ChatStopOutcome::InterruptRequested)
}

pub async fn settle_agent_turn(
    deps: TerminalSettlementDependencies<'_>,
    chat_id: &str,
    turn: Option<&TurnEventMetadata>,
    outcome: AgentTurnSettlementOutcome,
) -> ExecutionOperationResult<WorkingDirectorySettlement> {
    settle_agent_turn_with_return(deps, chat_id, turn, outcome, None).await
}

pub(crate) async fn settle_agent_turn_with_return(
    deps: TerminalSettlementDependencies<'_>,
    chat_id: &str,
    turn: Option<&TurnEventMetadata>,
    outcome: AgentTurnSettlementOutcome,
    continuation: Option<crate::chat_owner::TerminalReturn>,
) -> ExecutionOperationResult<WorkingDirectorySettlement> {
    let identity = turn.map(TurnEventMetadata::identity);
    let Some(attempt) = deps
        .ownership
        .attempt(chat_id)
        .filter(|attempt| attempt.matches(identity.as_ref()))
    else {
        deps.host.check_idle(chat_id).await?;
        return Ok(WorkingDirectorySettlement::Settled);
    };
    let is_current = || deps.ownership.is_current_attempt(chat_id, &attempt);
    let settlement = if let (Some(turn), Some(port)) = (turn, deps.working_directory) {
        match port.settle(chat_id, turn, &is_current).await {
            Ok(settlement) => settlement,
            Err(error) => WorkingDirectorySettlement::Failed {
                message: format!(
                    "Command completion could not be synchronized: {}",
                    string_error(error.as_ref())
                ),
            },
        }
    } else {
        WorkingDirectorySettlement::Settled
    };
    if !is_current() {
        return Ok(settlement);
    }
    let settlement_failed = matches!(settlement, WorkingDirectorySettlement::Failed { .. });
    if outcome == AgentTurnSettlementOutcome::Failed || settlement_failed {
        if let Some(entry_id) = attempt.entry_id.as_ref().filter(|id| !id.is_empty()) {
            deps.control
                .pause_after_failure(
                    chat_id,
                    &FailurePauseCause::QueuedTurnFailed {
                        entry_id: entry_id.clone(),
                    },
                )
                .await?;
        } else if (deps.host.execution_policy(chat_id)? == AgentExecutionPolicy::Literal
            || settlement_failed)
            && let Some(turn_id) = turn
                .and_then(|turn| turn.turn_id.as_ref())
                .filter(|id| !id.is_empty())
        {
            deps.control
                .pause_after_failure(
                    chat_id,
                    &FailurePauseCause::TurnFailed {
                        turn_id: turn_id.clone(),
                    },
                )
                .await?;
        }
    }
    if is_current() {
        if let Some(continuation) = continuation {
            continuation.complete()?;
        }
        deps.host.retire(chat_id, &attempt)?;
    }
    Ok(settlement)
}

fn string_error(error: &(dyn Error + 'static)) -> String {
    let name = match execution_error_input(error) {
        ErrorInput::Diagnostic(error) => error.diagnostic_metadata().name,
        _ => error_metadata(error).name,
    };
    let message = error.to_string();
    if message.is_empty() {
        name.to_owned()
    } else {
        format!("{name}: {message}")
    }
}
