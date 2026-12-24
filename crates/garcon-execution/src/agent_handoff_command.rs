use std::rc::Rc;

use garcon_chats::{
    agent_ownership_journal_format::ResolvedAgentHandoffTarget,
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::AgentHandoffRequest, chat_id::ChatId, error_codes::ErrorCode,
};

use crate::{
    agent_handoff_service::{AgentHandoffService, HandoffPreparationInput, resolved_run_options},
    agent_handoff_target::ResolveHandoffTarget,
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_ledger::CommandLedgerStatus,
    command_validation_error::CommandValidationError,
    control_state::{StoredChatExecutionControlState, has_pending_turn_input},
    session_commands::CommandExecutionControlError,
    session_types::RunAgentTurnOptions,
    types::{DirectInputPreparation, ExecutionOperationResult},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentHandoffReplayDisposition {
    Continue,
    Retry,
    ReturnDuplicate,
}

pub fn agent_handoff_replay_disposition(
    handoff: Option<&AgentHandoffRequest>,
    current_agent_id: Option<&str>,
    current_ownership_epoch: Option<&str>,
    record_status: CommandLedgerStatus,
    unpublished_pre_schedule_failure: bool,
) -> AgentHandoffReplayDisposition {
    use AgentHandoffReplayDisposition::*;
    if unpublished_pre_schedule_failure {
        return if handoff.is_some_and(|handoff| {
            current_agent_id == Some(handoff.target.agent_id.as_str())
                && current_ownership_epoch
                    .is_some_and(|epoch| epoch != handoff.expected_agent_ownership_epoch)
        }) {
            Continue
        } else {
            Retry
        };
    }
    let Some(handoff) = handoff.filter(|_| record_status == CommandLedgerStatus::Accepted) else {
        return Continue;
    };
    if current_ownership_epoch == Some(&handoff.expected_agent_ownership_epoch) {
        Retry
    } else {
        ReturnDuplicate
    }
}

pub(crate) fn assert_direct_handoff_idle(
    control: &StoredChatExecutionControlState,
    owns_execution: bool,
    observer: Option<&crate::managed_operation::observer::ManagedTurnObserver>,
    chat: &str,
) -> Result<(), CommandExecutionControlError> {
    if observer.is_some_and(|observer| observer.pending(chat).is_some()) {
        return Err(handoff_requires_idle(control));
    }
    assert_agent_handoff_idle(control, owns_execution)
}

pub fn assert_agent_handoff_idle(
    control: &StoredChatExecutionControlState,
    owns_execution: bool,
) -> Result<(), CommandExecutionControlError> {
    if !owns_execution && !has_pending_turn_input(control) && control.pause.is_none() {
        return Ok(());
    }
    Err(handoff_requires_idle(control))
}

fn handoff_requires_idle(
    control: &StoredChatExecutionControlState,
) -> CommandExecutionControlError {
    CommandExecutionControlError {
        validation: CommandValidationError::new(
            ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE,
            "Agent handoff requires an idle chat with an empty, unpaused queue.",
            409,
            true,
        ),
        control: Box::new(control.clone()),
    }
}

pub(crate) struct PrepareHandoffCommand<'a> {
    pub chat_id: &'a ChatId,
    pub client_request_id: &'a str,
    pub handoff: &'a AgentHandoffRequest,
    pub pending_target: Option<ResolvedAgentHandoffTarget>,
    pub command: Option<&'a str>,
    pub source: &'a ChatRegistryEntry,
    pub require_explicit_bypass: bool,
    pub deadline: f64,
}

pub(crate) struct PreparedHandoffCommand {
    pub options: RunAgentTurnOptions,
    pub preparation: Rc<dyn DirectInputPreparation>,
}

pub(crate) async fn prepare_agent_handoff_command(
    input: PrepareHandoffCommand<'_>,
    service: &Rc<AgentHandoffService>,
    execution: &ChatExecutionCoordinator,
    guard: impl FnOnce(
        &ResolvedAgentHandoffTarget,
    ) -> ExecutionOperationResult<
        Option<Rc<dyn crate::agent_handoff_service::HandoffDecisionGuard>>,
    >,
) -> ExecutionOperationResult<PreparedHandoffCommand> {
    let target = match input.pending_target {
        Some(target) => target,
        None => {
            service
                .resolve_target(ResolveHandoffTarget {
                    chat: input.source,
                    handoff: input.handoff,
                    require_explicit_bypass: input.require_explicit_bypass,
                    deadline: input.deadline,
                    signal: None,
                })
                .await?
        }
    };
    let control = execution.read_chat_execution_control(input.chat_id).await?;
    assert_direct_handoff_idle(
        &control,
        execution.owns_execution(input.chat_id),
        execution.managed_observer().as_deref(),
        input.chat_id,
    )?;
    let options = resolved_run_options(&target);
    let preparation = service.create_preparation(HandoffPreparationInput {
        chat_id: input.chat_id.clone(),
        client_request_id: input.client_request_id.into(),
        handoff: input.handoff.clone(),
        source: input.source.clone(),
        guard_decision: guard(&target)?,
        target,
        command: input.command.map(str::to_owned),
    })?;
    Ok(PreparedHandoffCommand {
        options,
        preparation,
    })
}
