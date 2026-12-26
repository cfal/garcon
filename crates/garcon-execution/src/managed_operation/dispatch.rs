use std::{error::Error, rc::Rc};

use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;

use crate::{
    accepted_input_handler::ExecutionAggregateError,
    chat_execution_coordinator::SharedCoordinatorError,
    command_ledger::{
        CommandLedger, CommandLedgerRecord, CommandLedgerStatus, PRE_SCHEDULE_FAILURE_ERROR_CODE,
        command_ledger_key,
    },
    fork_chat::{NativeForkMaterializationUnknown, UnresolvedNativeFork},
    fork_commands::ForkCommands,
    start_commands::StartCommands,
    turn_identity::TurnIdentity,
    types::{ChatExecutionCommands, ExecutionOperationResult},
};

use super::{
    ManagedChatStart, ManagedDispatch, ManagedDispatchError, ManagedPointFork, ManagedStopOutcome,
    ManagedTurnKey,
};

pub struct ManagedOperations {
    pub start: Rc<StartCommands>,
    pub fork: Rc<ForkCommands>,
    pub ledger: Rc<CommandLedger>,
    pub execution: Rc<dyn ChatExecutionCommands>,
}

impl ManagedOperations {
    pub async fn start_fresh(
        &self,
        request: ManagedChatStart,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        let turn = ManagedTurnKey {
            chat_id: request.input.chat_id.clone(),
            turn_id: request.turn_id.clone(),
        };
        let key = command_ledger_key(
            "chat-start",
            &request.input.chat_id,
            &request.input.client_request_id,
        );
        match self.start.submit_managed_start(request).await {
            Ok(response)
                if !response.success
                    || response.chat_id != turn.chat_id
                    || response.turn_id != turn.turn_id =>
            {
                Err(ManagedDispatchError::Uncertain(
                    "Managed turn acknowledgement mismatch".into(),
                ))
            }
            Ok(response) => Ok(ManagedDispatch {
                turn,
                accepted_at: response.accepted_at,
            }),
            Err(error) => Err(self.classify(&key, error).await),
        }
    }

    pub async fn start_point_fork(
        &self,
        request: ManagedPointFork,
    ) -> Result<ManagedDispatch, ManagedDispatchError> {
        let turn = ManagedTurnKey {
            chat_id: request.chat_id.clone(),
            turn_id: request.turn_id.clone(),
        };
        let key = command_ledger_key("fork-run", &request.chat_id, &request.client_request_id);
        match self.fork.submit_managed_point_fork_run(request).await {
            Ok(response)
                if !response.accepted.success
                    || response.accepted.chat_id != turn.chat_id
                    || response.accepted.turn_id != turn.turn_id =>
            {
                Err(ManagedDispatchError::Uncertain(
                    "Managed turn acknowledgement mismatch".into(),
                ))
            }
            Ok(response) => Ok(ManagedDispatch {
                turn,
                accepted_at: response.accepted.accepted_at,
            }),
            Err(error) => Err(classify_point_fork_failure(
                self.ledger.get_record(&key).await.as_ref(),
                error,
            )),
        }
    }

    pub async fn stop(
        &self,
        turn: &ManagedTurnKey,
    ) -> ExecutionOperationResult<ManagedStopOutcome> {
        self.execution
            .stop_exact_turn(
                turn.chat_id.as_str(),
                &TurnIdentity {
                    turn_id: Some(turn.turn_id.clone()),
                    client_request_id: None,
                },
            )
            .await
    }

    async fn classify(&self, key: &str, error: Box<dyn Error>) -> ManagedDispatchError {
        classify_dispatch_failure(self.ledger.get_record(key).await.as_ref(), error)
    }
}

pub fn classify_point_fork_failure(
    record: Option<&CommandLedgerRecord>,
    error: Box<dyn Error>,
) -> ManagedDispatchError {
    let unresolved_preparation = record.is_some_and(|record| {
        record.status == CommandLedgerStatus::Failed && record.fork_preparation().is_some()
    });
    if unresolved_preparation || fork_copy_unresolved(error.as_ref()) {
        ManagedDispatchError::ForkCopyUncertain(error)
    } else {
        classify_dispatch_failure(record, error)
    }
}

fn fork_copy_unresolved(error: &(dyn Error + 'static)) -> bool {
    if error.is::<UnresolvedNativeFork>() || error.is::<NativeForkMaterializationUnknown>() {
        return true;
    }
    if let Some(aggregate) = error.downcast_ref::<ExecutionAggregateError>() {
        return fork_copy_unresolved(aggregate.primary.as_ref().as_ref())
            || fork_copy_unresolved(aggregate.secondary.as_ref());
    }
    if let Some(shared) = error.downcast_ref::<SharedCoordinatorError>() {
        return fork_copy_unresolved(shared.0.as_ref().as_ref());
    }
    error.source().is_some_and(fork_copy_unresolved)
}

pub fn classify_dispatch_failure(
    record: Option<&CommandLedgerRecord>,
    error: Box<dyn Error>,
) -> ManagedDispatchError {
    let never_scheduled = record.is_none_or(|record| {
        record.status == CommandLedgerStatus::Failed
            && record
                .error_code()
                .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
    });
    let compensated_start = record.is_some_and(|record| {
        record.command_type == "chat-start"
            && record.status == CommandLedgerStatus::Failed
            && record
                .error_code()
                .is_some_and(|code| code == ErrorCode::SESSION_LIMIT.as_str())
    }) && error
        .downcast_ref::<DomainError>()
        .is_some_and(|domain| domain.code == ErrorCode::SESSION_LIMIT);
    if never_scheduled || compensated_start {
        ManagedDispatchError::Refused(error)
    } else {
        ManagedDispatchError::Uncertain(error)
    }
}

#[cfg(test)]
mod tests;
