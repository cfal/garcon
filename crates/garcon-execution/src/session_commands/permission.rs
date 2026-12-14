use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_chats::chat_transient_feed::{ChatTransientFeedStore, TransientControlActionError};
use garcon_contract::{
    ask_user_question_response::{
        ask_user_question_decision_validation_error, normalize_ask_user_question_decision_response,
    },
    chat_command_contracts::{
        CommandAcceptedResponse, CommandStatus, PermissionDecisionCommandRequest,
        PermissionDecisionPayload, PermissionDecisionResponse,
    },
    chat_transient_feed::ChatTransientControlAction,
    chat_types::ToolUseChatMessage,
    error_codes::ErrorCode,
};
use garcon_interface::domain_error::AssertAuthority;
use garcon_interface::errors::AgentDeliveryOutcome;
use garcon_interface::errors::executor_disconnect::as_agent_call_error;
use garcon_js::json::Opaque;
use garcon_ledger::errors::LedgerError;
use serde_json::json;

use crate::{
    agent_registry::AgentRegistry,
    command_ledger::{
        CommandLedgerChange, CommandLedgerDetail, CommandLedgerRecord, CommandLedgerStatus,
        CommandTerminalStatus, LedgerAcceptInput, LedgerAcceptResult,
        PRE_SCHEDULE_FAILURE_ERROR_CODE,
    },
    command_support::{command_result_from_record, require_request_id, validation},
    command_validation_error::CommandValidationError,
    execution_errors::execution_domain_error,
    types::ExecutionOperationResult,
};

use super::SessionCommands;

#[async_trait(?Send)]
pub trait PermissionCommandRouter {
    async fn resolve_permission(
        &self,
        chat_id: &str,
        occurrence_id: &str,
        decision: PermissionDecisionPayload,
        control: &ChatTransientControlAction,
        deadline: f64,
    ) -> ExecutionOperationResult<()>;
}

#[async_trait(?Send)]
impl PermissionCommandRouter for AgentRegistry {
    async fn resolve_permission(
        &self,
        chat_id: &str,
        occurrence_id: &str,
        decision: PermissionDecisionPayload,
        control: &ChatTransientControlAction,
        deadline: f64,
    ) -> ExecutionOperationResult<()> {
        self.runtime_router()
            .resolve_permission(chat_id, occurrence_id, decision, control, deadline)
            .await
    }
}

impl SessionCommands {
    pub async fn submit_permission_decision(
        self: &Rc<Self>,
        input: PermissionDecisionCommandRequest,
        agents: Rc<dyn PermissionCommandRouter>,
        transient: Rc<ChatTransientFeedStore>,
    ) -> ExecutionOperationResult<CommandAcceptedResponse> {
        self.submit_permission_decision_with_authority(input, agents, transient, None)
            .await
    }

    pub async fn submit_permission_decision_with_authority(
        self: &Rc<Self>,
        input: PermissionDecisionCommandRequest,
        agents: Rc<dyn PermissionCommandRouter>,
        transient: Rc<ChatTransientFeedStore>,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<CommandAcceptedResponse> {
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                owner
                    .permission_decision_locked(
                        input,
                        agents.as_ref(),
                        &transient,
                        deadline,
                        authority,
                    )
                    .await
            })
            .await
    }

    async fn permission_decision_locked(
        &self,
        input: PermissionDecisionCommandRequest,
        agents: &dyn PermissionCommandRouter,
        transient: &ChatTransientFeedStore,
        deadline: f64,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<CommandAcceptedResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        let chat = &input.chat_id;
        self.support.require_chat(chat)?;
        let request = require_request_id(&input.client_request_id)?;
        let mut payload = json!({
            "chatId": chat,
            "permissionOccurrenceId": input.permission_occurrence_id,
            "allow": input.allow,
            "alwaysAllow": input.always_allow,
            "control": input.control,
        });
        if let Some(response) = &input.response {
            payload["response"] = serde_json::to_value(response)?;
        }
        let acceptance = LedgerAcceptInput {
            command_type: "permission-decision".into(),
            chat_id: chat.to_string(),
            client_request_id: request.into(),
            payload: Opaque::from_value(payload),
            turn_id: None,
            entry_id: None,
        };
        let mut action_error = None;
        if input.allow || input.response.is_some() {
            match self.ledger.observe(&acceptance).await? {
                Some(LedgerAcceptResult::Duplicate { record }) if !was_not_delivered(&record) => {
                    return replay_permission_decision(record, input.chat_id);
                }
                Some(LedgerAcceptResult::Conflict { .. }) => {
                    return Err(permission_conflict().into());
                }
                _ => {}
            }
            let asks_question = matches!(
                input.response,
                Some(PermissionDecisionResponse::Structured(_))
            );
            match transient.validate_action(&input.control) {
                Ok(row) => {
                    let tool = &row.message.requested_tool;
                    if matches!(tool, ToolUseChatMessage::AskUserQuestion { .. }) || asks_question {
                        validate_structured_decision(&input, tool)?;
                    }
                }
                Err(_) if asks_question => {
                    return Err(PermissionDecisionFailure::NotActionable.error().into());
                }
                Err(error) => action_error = Some(error),
            }
        }
        if let Some(check) = &authority {
            check()?;
        }
        let record = match self.ledger.accept(&acceptance).await? {
            LedgerAcceptResult::Accepted { record } => record,
            LedgerAcceptResult::Duplicate { record } => {
                return replay_permission_decision(record, input.chat_id);
            }
            LedgerAcceptResult::Conflict { .. } => return Err(permission_conflict().into()),
        };
        let outcome: ExecutionOperationResult<()> = async {
            if let Some(check) = &authority {
                check()?;
            }
            if let Some(error) = action_error {
                return Err(error.into());
            }
            transient.validate_action(&input.control)?;
            agents
                .resolve_permission(
                    chat,
                    &input.permission_occurrence_id,
                    PermissionDecisionPayload {
                        allow: input.allow,
                        always_allow: Some(input.always_allow),
                        response: input.response,
                    },
                    &input.control,
                    deadline,
                )
                .await?;
            self.ledger
                .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
                .await?;
            Ok(())
        }
        .await;
        if let Err(error) = outcome {
            let kind = failure_kind(error.as_ref());
            let failure = kind.error();
            self.ledger
                .settle_terminal(
                    &record.key,
                    CommandTerminalStatus::Failed,
                    [
                        CommandLedgerChange::Detail(CommandLedgerDetail::Error(Some(
                            failure.message.clone(),
                        ))),
                        CommandLedgerChange::Detail(CommandLedgerDetail::ErrorCode(Some(
                            if kind == PermissionDecisionFailure::NotDelivered {
                                PRE_SCHEDULE_FAILURE_ERROR_CODE
                            } else {
                                failure.code.as_str()
                            }
                            .into(),
                        ))),
                    ],
                )
                .await?;
            return Err(failure.into());
        }
        Ok(command_result_from_record(
            record,
            input.chat_id,
            CommandStatus::Accepted,
        ))
    }
}

fn validate_structured_decision(
    input: &PermissionDecisionCommandRequest,
    tool: &ToolUseChatMessage,
) -> Result<(), CommandValidationError> {
    let response = match input.response.as_ref() {
        Some(PermissionDecisionResponse::Structured(response)) => Some(response.clone()),
        Some(PermissionDecisionResponse::Provider(response)) => {
            normalize_ask_user_question_decision_response(response.as_value())
        }
        None => None,
    }
    .ok_or_else(|| {
        validation(
            ErrorCode::VALIDATION_FAILED,
            "Permission response contains an invalid structured answer",
            400,
        )
    })?;
    if let Some(message) = ask_user_question_decision_validation_error(tool, input.allow, &response)
    {
        return Err(validation(ErrorCode::VALIDATION_FAILED, message, 400));
    }
    Ok(())
}

fn permission_conflict() -> CommandValidationError {
    validation(
        ErrorCode::IDEMPOTENCY_CONFLICT,
        "Conflicting permission decision retry",
        409,
    )
}

fn replay_permission_decision(
    record: CommandLedgerRecord,
    chat_id: garcon_contract::chat_id::ChatId,
) -> ExecutionOperationResult<CommandAcceptedResponse> {
    if record.status == CommandLedgerStatus::Finished {
        return Ok(command_result_from_record(
            record,
            chat_id,
            CommandStatus::Duplicate,
        ));
    }
    let kind = if record.status == CommandLedgerStatus::Failed
        && record
            .error_code()
            .is_some_and(|code| code == ErrorCode::PERMISSION_NOT_ACTIONABLE.as_str())
    {
        PermissionDecisionFailure::NotActionable
    } else {
        PermissionDecisionFailure::OutcomeUnknown
    };
    Err(kind.error().into())
}

fn was_not_delivered(record: &CommandLedgerRecord) -> bool {
    record.status == CommandLedgerStatus::Failed
        && record
            .error_code()
            .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermissionDecisionFailure {
    NotActionable,
    NotDelivered,
    OutcomeUnknown,
}

fn failure_kind(error: &(dyn Error + 'static)) -> PermissionDecisionFailure {
    use PermissionDecisionFailure::*;
    if error.is::<TransientControlActionError>()
        || matches!(
            error.downcast_ref::<LedgerError>(),
            Some(LedgerError::PermissionNotActionable)
        )
    {
        return NotActionable;
    }
    match as_agent_call_error(error).map(|call| call.outcome) {
        Some(AgentDeliveryOutcome::Rejected) => return NotActionable,
        Some(AgentDeliveryOutcome::NotDispatched) => return NotDelivered,
        _ => {}
    }
    if execution_domain_error(error)
        .is_some_and(|error| error.code == ErrorCode::EXECUTOR_UNAVAILABLE)
    {
        return NotDelivered;
    }
    OutcomeUnknown
}

impl PermissionDecisionFailure {
    fn error(self) -> CommandValidationError {
        match self {
            Self::NotActionable => validation(
                ErrorCode::PERMISSION_NOT_ACTIONABLE,
                "This permission request is no longer actionable",
                409,
            ),
            Self::NotDelivered => CommandValidationError::new(
                ErrorCode::PERMISSION_DECISION_NOT_DELIVERED,
                "The executor is unavailable, so the permission decision was not sent. The request is still pending; answer it again once the executor reconnects.",
                503,
                true,
            ),
            Self::OutcomeUnknown => validation(
                ErrorCode::PERMISSION_DECISION_OUTCOME_UNKNOWN,
                "Permission decision delivery could not be confirmed. Inspect the chat before deciding what to do next.",
                500,
            ),
        }
    }
}
