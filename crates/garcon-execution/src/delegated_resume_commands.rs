use std::error::Error;

use async_trait::async_trait;
use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_delegation::is_direct_delegated_child,
    agent_resume_controller::{
        AgentResumeCommands, AgentResumeFailure, AgentResumeFailureKind, AgentResumeRequest,
    },
};
use garcon_contract::{
    chat_command_contracts::{AgentRunCommandRequest, CommandRoutingOverrides},
    chat_id::ChatId,
    error_codes::ErrorCode,
    garcon_agent_result::AgentPreambleRejectionReason,
};
use garcon_js::OptionalNullable;
use garcon_ledger::store::{TranscriptLedgerStore, TranscriptReadSignal};
use tokio_util::sync::CancellationToken;

use crate::{
    command_support::{CommandSupport, validation},
    command_validation_error::CommandValidationError,
    execution_errors::{execution_domain_error, is_recoverable_preamble_admission_error},
    session_commands::{CommandExecutionControlError, SessionCommands},
    types::ExecutionOperationResult,
};

#[derive(Debug, thiserror::Error)]
#[error("Delegated child transcript could not be prepared before admission")]
pub struct AgentResumePreparationError {
    #[source]
    pub cause: Box<dyn Error>,
}

#[async_trait(?Send)]
impl AgentResumeCommands for SessionCommands {
    async fn submit_agent_command_resume_locked(
        &self,
        input: AgentResumeRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
    ) -> Result<String, AgentResumeFailure> {
        let input = prepare_resume(&self.support, &self.transcripts, input, signal)
            .await
            .map_err(resume_failure)?;
        let result = self
            .submit_direct_run_locked(input, deadline)
            .await
            .map_err(resume_failure)?;
        Ok(result.accepted.turn_id)
    }
}

impl SessionCommands {
    pub async fn submit_script_resume_locked(
        &self,
        input: AgentResumeRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
        guard: crate::control_state::ScriptControlGuard,
        before_dispatch: Box<dyn FnOnce(&str) + '_>,
    ) -> Result<String, AgentResumeFailure> {
        let input = prepare_resume(&self.support, &self.transcripts, input, signal)
            .await
            .map_err(resume_failure)?;
        let result = self
            .submit_direct_script_run_locked(input, deadline, guard, before_dispatch)
            .await
            .map_err(resume_failure)?;
        Ok(result.accepted.turn_id)
    }
}

async fn prepare_resume(
    support: &CommandSupport,
    transcripts: &TranscriptLedgerStore,
    input: AgentResumeRequest<'_>,
    signal: &CancellationToken,
) -> ExecutionOperationResult<AgentRunCommandRequest> {
    if signal.is_cancelled() {
        return Err(LockAborted.into());
    }
    let child = support.chats.get_chat(input.chat_id);
    let parent_id = child
        .as_ref()
        .and_then(|child| child.parent_chat_id.as_ref());
    if !support.chats.has_chat(input.source_chat_id)
        || !is_direct_delegated_child(
            input.source_chat_id,
            input.chat_id,
            parent_id.map(|id| id.as_str()),
        )
    {
        return Err(validation(
            ErrorCode::AGENT_RESUME_NOT_DELEGATED,
            "Only a directly delegated child can be resumed",
            403,
        )
        .into());
    }
    if transcripts
        .existing_current_view(input.source_chat_id)?
        .as_ref()
        .map(|view| &view.view_id)
        != Some(input.source_view_id)
    {
        return Err(validation(
            ErrorCode::STALE_TRANSCRIPT_VIEW,
            "The requesting transcript view is no longer current",
            409,
        )
        .into());
    }
    let read_signal = Some(TranscriptReadSignal::new(signal));
    let key = transcripts.capture_chat_key(input.chat_id)?;
    let adopted = support.adoption.ensure(&key, read_signal).await;
    let view = match adopted {
        Ok(view) => view,
        Err(cause) if signal.is_cancelled() => return Err(cause),
        Err(cause) => return Err(AgentResumePreparationError { cause }.into()),
    };
    if signal.is_cancelled() {
        return Err(LockAborted.into());
    }
    Ok(AgentRunCommandRequest {
        chat_id: ChatId::parse_str(input.chat_id)?,
        transcript_view_id: view.view_id.to_string(),
        command: input.command.to_owned(),
        images: Some(Vec::new()),
        client_request_id: input.client_request_id,
        client_message_id: input.client_message_id,
        excluded_resend_ordinals: None,
        permission_mode: None,
        thinking_mode: None,
        agent_settings: None,
        model: None,
        routing: CommandRoutingOverrides {
            api_provider_id: OptionalNullable::ABSENT,
            model_endpoint_id: OptionalNullable::ABSENT,
            model_protocol: OptionalNullable::ABSENT,
        },
        expected_agent_id: None,
        expected_agent_ownership_epoch: None,
        tags_to_add: None,
        permission_fallback_policy: None,
        handoff: None,
        user_message_presentation: None,
        question_reply: None,
    })
}

fn resume_failure(cause: Box<dyn Error>) -> AgentResumeFailure {
    let kind = if cause.is::<AgentResumePreparationError>() {
        AgentResumeFailureKind::Preparation
    } else if let Some(domain) = execution_domain_error(cause.as_ref()) {
        if is_recoverable_preamble_admission_error(cause.as_ref()) {
            AgentResumeFailureKind::Preamble(
                if domain.code == ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED {
                    AgentPreambleRejectionReason::SlashCommandBlocked
                } else {
                    AgentPreambleRejectionReason::CompositionInvalid
                },
            )
        } else {
            AgentResumeFailureKind::DomainOrValidation(domain.code)
        }
    } else if let Some(validation) = cause.downcast_ref::<CommandValidationError>() {
        AgentResumeFailureKind::DomainOrValidation(validation.code)
    } else if let Some(error) = cause.downcast_ref::<CommandExecutionControlError>() {
        AgentResumeFailureKind::DomainOrValidation(error.validation.code)
    } else {
        AgentResumeFailureKind::Unknown
    };
    AgentResumeFailure { kind, cause }
}

#[cfg(test)]
mod tests;
