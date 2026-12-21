use std::rc::Rc;

use garcon_contract::{
    chat_command_contracts::{
        AgentInterruptAndSendCommandRequest, AgentStopCommandRequest, CommandAcceptedResponse,
        CommandStatus,
    },
    chat_id::ChatId,
    chat_stop::{ChatStopOutcome, is_stop_satisfied},
};
use garcon_interface::domain_error::AssertAuthority;
use garcon_js::json::Opaque;
use serde::Serialize;

use crate::{
    command_ledger::{
        CommandLedgerChange, CommandLedgerDetail, CommandLedgerStatus, LedgerAcceptInput,
    },
    command_support::{accepted_record, command_result_from_record, require_request_id},
    control_projection::ClientChatExecutionControlState,
    control_state::to_client_chat_execution_control_state,
    types::{ExecutionOperationResult, StopActiveTurnResult},
};

use super::SessionCommands;

#[derive(Debug, Serialize)]
pub struct StopCommandResponse {
    #[serde(flatten)]
    pub accepted: CommandAcceptedResponse,
    pub outcome: ChatStopOutcome,
    pub control: ClientChatExecutionControlState,
}

#[derive(Clone, Copy)]
enum StopKind {
    Stop,
    InterruptAndSend,
}

impl StopKind {
    fn command_type(self) -> &'static str {
        match self {
            Self::Stop => "agent-stop",
            Self::InterruptAndSend => "agent-interrupt-and-send",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StopCommandPayload<'a> {
    chat_id: &'a ChatId,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<&'a str>,
}

impl SessionCommands {
    pub async fn submit_stop(
        self: &Rc<Self>,
        input: AgentStopCommandRequest,
        cancel_handoff: &dyn Fn(&str),
    ) -> ExecutionOperationResult<StopCommandResponse> {
        self.submit_stop_with_authority(input, cancel_handoff, None)
            .await
    }

    pub async fn submit_stop_with_authority(
        self: &Rc<Self>,
        input: AgentStopCommandRequest,
        cancel_handoff: &dyn Fn(&str),
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<StopCommandResponse> {
        self.stop_command(input, StopKind::Stop, cancel_handoff, authority)
            .await
    }

    pub async fn submit_interrupt_and_send(
        self: &Rc<Self>,
        input: AgentInterruptAndSendCommandRequest,
        cancel_handoff: &dyn Fn(&str),
    ) -> ExecutionOperationResult<StopCommandResponse> {
        self.stop_command(input, StopKind::InterruptAndSend, cancel_handoff, None)
            .await
    }

    async fn stop_command(
        self: &Rc<Self>,
        input: AgentStopCommandRequest,
        kind: StopKind,
        cancel_handoff: &dyn Fn(&str),
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<StopCommandResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        self.support.require_chat(&input.chat_id)?;
        require_request_id(&input.client_request_id)?;
        cancel_handoff(&input.chat_id);
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |_| async move {
                owner.stop_command_locked(input, kind, authority).await
            })
            .await
    }

    async fn stop_command_locked(
        &self,
        input: AgentStopCommandRequest,
        kind: StopKind,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<StopCommandResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        let chat = &input.chat_id;
        let (record, duplicate) = accepted_record(
            self.ledger
                .accept(&LedgerAcceptInput {
                    command_type: kind.command_type().into(),
                    chat_id: chat.to_string(),
                    client_request_id: require_request_id(&input.client_request_id)?.into(),
                    payload: Opaque::from_value(serde_json::to_value(StopCommandPayload {
                        chat_id: chat,
                        agent_id: input.agent_id.as_deref(),
                    })?),
                    turn_id: None,
                    entry_id: None,
                })
                .await?,
        )?;
        if duplicate {
            let outcome = record.stop_outcome().copied().unwrap_or(
                if record.status == CommandLedgerStatus::Finished {
                    ChatStopOutcome::InterruptRequested
                } else {
                    ChatStopOutcome::Failed
                },
            );
            let control = self.queue.read_chat_execution_control(chat).await?;
            return Ok(StopCommandResponse {
                accepted: command_result_from_record(
                    record,
                    input.chat_id,
                    CommandStatus::Duplicate,
                ),
                outcome,
                control: to_client_chat_execution_control_state(&control),
            });
        }

        let result: ExecutionOperationResult<StopCommandResponse> = async {
            if let Some(check) = &authority {
                check()?;
            }
            let (outcome, control) = match kind {
                StopKind::Stop => {
                    let StopActiveTurnResult { outcome, control } =
                        self.queue.stop_active_turn(chat).await?;
                    (outcome, Some(control))
                }
                StopKind::InterruptAndSend => (self.queue.interrupt_active_turn(chat).await?, None),
            };
            let updated = self
                .ledger
                .update(
                    &record.key,
                    [
                        CommandLedgerChange::Status(if is_stop_satisfied(outcome) {
                            CommandLedgerStatus::Finished
                        } else {
                            CommandLedgerStatus::Failed
                        }),
                        CommandLedgerChange::Detail(CommandLedgerDetail::StopOutcome(Some(
                            outcome,
                        ))),
                    ],
                )
                .await?;
            let control = match control {
                Some(control) => control,
                None => self.queue.read_chat_execution_control(chat).await?,
            };
            Ok(StopCommandResponse {
                accepted: command_result_from_record(
                    updated.unwrap_or_else(|| record.clone()),
                    input.chat_id.clone(),
                    CommandStatus::Accepted,
                ),
                outcome,
                control: to_client_chat_execution_control_state(&control),
            })
        }
        .await;
        if let Err(error) = &result {
            self.ledger
                .update(
                    &record.key,
                    [
                        CommandLedgerChange::Status(CommandLedgerStatus::Failed),
                        CommandLedgerChange::Detail(CommandLedgerDetail::Error(Some(
                            error.to_string(),
                        ))),
                    ],
                )
                .await?;
        }
        result
    }
}

#[cfg(test)]
mod tests;
