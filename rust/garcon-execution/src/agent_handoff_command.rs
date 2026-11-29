//! Admission and retry policy for a run that changes the chat's owner.

use std::{future::Future, rc::Rc};

use garcon_chats::{
    agent_ownership_journal_format::ResolvedAgentHandoffTarget,
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::{AgentHandoffRequest, AgentTurnCommandResponse},
    chat_id::ChatId,
    chat_list::ChatListEntry,
    error_codes::ErrorCode,
};

use crate::{
    agent_handoff_service::{AgentHandoffService, HandoffPreparationInput, resolved_run_options},
    agent_handoff_target::ResolveHandoffTarget,
    command_ledger::CommandLedgerStatus,
    command_validation_error::CommandValidationError,
    control_state::{StoredChatExecutionControlState, has_pending_turn_input},
    session_commands::CommandExecutionControlError,
    session_types::RunAgentTurnOptions,
    types::{ChatExecutionCommands, DirectInputPreparation, ExecutionOperationResult},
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

pub fn assert_agent_handoff_idle(
    control: &StoredChatExecutionControlState,
    owns_execution: bool,
) -> Result<(), CommandExecutionControlError> {
    if !owns_execution && !has_pending_turn_input(control) && control.pause.is_none() {
        return Ok(());
    }
    Err(CommandExecutionControlError {
        validation: CommandValidationError::new(
            ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE,
            "Agent handoff requires an idle chat with an empty, unpaused queue.",
            409,
            true,
        ),
        control: Box::new(control.clone()),
    })
}

pub struct PrepareHandoffCommand<'a> {
    pub chat_id: &'a ChatId,
    pub client_request_id: &'a str,
    pub handoff: &'a AgentHandoffRequest,
    pub command: Option<&'a str>,
    pub source: &'a ChatRegistryEntry,
    pub require_explicit_bypass: bool,
    pub deadline: f64,
}

pub struct PreparedHandoffCommand {
    pub target: ResolvedAgentHandoffTarget,
    pub options: RunAgentTurnOptions,
    pub preparation: Rc<dyn DirectInputPreparation>,
}

pub async fn prepare_agent_handoff_command(
    input: PrepareHandoffCommand<'_>,
    service: &Rc<AgentHandoffService>,
    execution: &dyn ChatExecutionCommands,
) -> ExecutionOperationResult<PreparedHandoffCommand> {
    let target = service
        .resolve_target(ResolveHandoffTarget {
            chat: input.source,
            handoff: input.handoff,
            require_explicit_bypass: input.require_explicit_bypass,
            deadline: input.deadline,
            signal: None,
        })
        .await?;
    let control = execution.read_chat_execution_control(input.chat_id).await?;
    assert_agent_handoff_idle(&control, execution.owns_execution(input.chat_id))?;
    let options = resolved_run_options(&target);
    let preparation = service.create_preparation(HandoffPreparationInput {
        chat_id: input.chat_id.to_string(),
        client_request_id: input.client_request_id.into(),
        handoff: input.handoff.clone(),
        source: input.source.clone(),
        target: target.clone(),
        command: input.command.map(str::to_owned),
        guard_decision: None,
    })?;
    Ok(PreparedHandoffCommand {
        target,
        options,
        preparation,
    })
}

pub async fn with_handoff_chat_projection<F>(
    mut result: AgentTurnCommandResponse,
    include_chat: bool,
    project: impl FnOnce(ChatId) -> F,
) -> ExecutionOperationResult<AgentTurnCommandResponse>
where
    F: Future<Output = ExecutionOperationResult<ChatListEntry>>,
{
    if include_chat {
        result.chat =
            garcon_js::OptionalNullable::some(project(result.accepted.chat_id.clone()).await?);
    }
    Ok(result)
}
