use std::rc::Rc;

use garcon_contract::{
    chat_command_contracts::{CommandAcceptedResponse, CommandStatus, CompactCommandRequest},
    error_codes::ErrorCode,
};
use garcon_js::json::Opaque;
use serde_json::json;

use crate::{
    agent_registry::AgentRegistry,
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::LedgerAcceptInput,
    command_support::{
        accepted_record, command_result_from_record, require_request_id, validation,
    },
    runtime_router::RegisteredTurnRunner,
    session_types::CompactSessionOptions,
    types::{AcceptedDirectOperation, AcceptedExecutionCommand, ExecutionOperationResult},
};

use super::{SessionCommands, with_current_execution_control};

impl SessionCommands {
    pub async fn submit_compact(
        self: &Rc<Self>,
        input: CompactCommandRequest,
        agents: Rc<AgentRegistry>,
        runner: Rc<RegisteredTurnRunner>,
    ) -> ExecutionOperationResult<CommandAcceptedResponse> {
        self.support.require_chat(&input.chat_id)?;
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                owner.compact_locked(input, &agents, runner, deadline).await
            })
            .await
    }

    async fn compact_locked(
        &self,
        input: CompactCommandRequest,
        agents: &AgentRegistry,
        runner: Rc<RegisteredTurnRunner>,
        deadline: f64,
    ) -> ExecutionOperationResult<CommandAcceptedResponse> {
        let chat = input.chat_id;
        if let Some(entry) = self.support.chats.get_chat(&chat)
            && agents.is_agent_session_running(
                &entry.agent_id,
                entry.agent_session_id.as_deref(),
                entry.executor_id.as_deref(),
            )
        {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Cannot compact while a turn is running",
                409,
            )
            .into());
        }
        let request = require_request_id(&input.client_request_id)?;
        let turn = (self.new_id)();
        let (record, duplicate) = accepted_record(
            self.ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-compact".into(),
                    chat_id: chat.to_string(),
                    client_request_id: request.into(),
                    payload: Opaque::from_value(json!({
                        "chatId": chat,
                        "instructions": input.instructions,
                    })),
                    turn_id: Some(turn.clone()),
                    entry_id: None,
                })
                .await?,
        )?;
        if duplicate {
            self.support.throw_recorded_execution_failure(&record)?;
            return Ok(command_result_from_record(
                record,
                chat,
                CommandStatus::Duplicate,
            ));
        }
        let scheduled = self
            .queue
            .schedule_direct_operation(AcceptedDirectOperation {
                command: AcceptedExecutionCommand {
                    key: record.key.clone(),
                    chat_id: chat.to_string(),
                    client_request_id: request.into(),
                    turn_id: Some(turn.clone()),
                    entry_id: None,
                },
                settlement: Rc::new(ChatCommandSettlement::new(self.ledger.clone())),
                dispatch: Box::new({
                    let chat = chat.clone();
                    let request = request.to_owned();
                    move |admission| {
                        Box::pin(async move {
                            runner
                                .compact_session(
                                    &chat,
                                    CompactSessionOptions {
                                        instructions: input.instructions,
                                        client_request_id: Some(request),
                                        turn_id: Some(turn),
                                        execution_admission: Some(admission),
                                    },
                                )
                                .await
                        })
                    }
                }),
                admission_deadline: Some(deadline),
            })
            .await;
        if let Err(error) = scheduled {
            return Err(
                with_current_execution_control(self.queue.as_ref(), &chat, error, false).await,
            );
        }
        Ok(command_result_from_record(
            record,
            chat,
            CommandStatus::Accepted,
        ))
    }
}
