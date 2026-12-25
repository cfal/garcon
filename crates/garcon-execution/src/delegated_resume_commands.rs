use std::error::Error;

use async_trait::async_trait;
use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_delegation::is_direct_delegated_child,
    agent_resume_controller::{
        AgentResumeCommands, AgentResumeFailure, AgentResumeFailureKind, AgentResumeRequest,
    },
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::{AgentRunCommandRequest, CommandRoutingOverrides},
    error_codes::ErrorCode,
    garcon_agent_result::AgentPreambleRejectionReason,
};
use garcon_js::{OptionalNullable, trim};
use garcon_ledger::store::{TranscriptLedgerStore, TranscriptReadSignal};
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionError;
use tokio_util::sync::CancellationToken;

use crate::{
    command_ledger::command_ledger_key,
    command_support::{CommandSupport, assert_content, validation},
    command_validation_error::CommandValidationError,
    execution_errors::{execution_domain_error, is_recoverable_preamble_admission_error},
    session_commands::{CommandExecutionControlError, SessionCommands},
    types::ExecutionOperationResult,
};

#[derive(Debug, thiserror::Error)]
#[error("Delegated child transcript could not be prepared before admission")]
pub(crate) struct AgentResumePreparationError {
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
        let input = self.prepare_delegated_resume(input, signal).await?;
        let result = self
            .submit_direct_run_locked(input, deadline)
            .await
            .map_err(resume_failure)?;
        Ok(result.accepted.turn_id)
    }
}

impl SessionCommands {
    async fn prepare_delegated_resume(
        &self,
        input: AgentResumeRequest<'_>,
        signal: &CancellationToken,
    ) -> Result<AgentRunCommandRequest, AgentResumeFailure> {
        let key = command_ledger_key("agent-run", input.chat_id, trim(&input.client_request_id));
        let receipt = self.ledger.get_record(&key).await;
        prepare_resume(&self.support, &self.transcripts, input, signal, |chat| {
            if receipt.is_none() {
                self.assert_execution_effort(chat, &Default::default())?;
            }
            Ok(())
        })
        .await
        .map_err(resume_failure)
    }

    pub async fn submit_script_parent_reply_locked(
        &self,
        input: AgentResumeRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
        guard: crate::control_state::ScriptControlCheck,
    ) -> Result<String, AgentResumeFailure> {
        let input = prepare_message(
            &self.support,
            &self.transcripts,
            input,
            signal,
            Recipient::Parent,
            |chat| {
                guard.check()?;
                self.assert_execution_effort(chat, &Default::default())
            },
        )
        .await
        .map_err(resume_failure)?;
        self.submit_direct_script_run_locked(input, deadline, guard, Box::new(|_| {}))
            .await
            .map(|response| response.accepted.turn_id)
            .map_err(resume_failure)
    }

    pub async fn submit_script_resume_locked(
        &self,
        input: AgentResumeRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
        guard: crate::control_state::ScriptControlCheck,
        before_dispatch: Box<dyn FnOnce(&str) + '_>,
    ) -> Result<String, AgentResumeFailure> {
        let input = self.prepare_delegated_resume(input, signal).await?;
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
    preflight: impl FnOnce(&ChatRegistryEntry) -> ExecutionOperationResult<()>,
) -> ExecutionOperationResult<AgentRunCommandRequest> {
    prepare_message(
        support,
        transcripts,
        input,
        signal,
        Recipient::Child,
        preflight,
    )
    .await
}

enum Recipient {
    Child,
    Parent,
}

async fn prepare_message(
    support: &CommandSupport,
    transcripts: &TranscriptLedgerStore,
    input: AgentResumeRequest<'_>,
    signal: &CancellationToken,
    recipient: Recipient,
    preflight: impl FnOnce(&ChatRegistryEntry) -> ExecutionOperationResult<()>,
) -> ExecutionOperationResult<AgentRunCommandRequest> {
    if signal.is_cancelled() {
        return Err(LockAborted.into());
    }
    let snapshot = support.chats.snapshot();
    let target = snapshot.lookup(input.chat_id).filter(|(_, target)| {
        snapshot
            .lookup(input.source_chat_id)
            .is_some_and(|(_, source)| match recipient {
                Recipient::Child => is_direct_delegated_child(
                    input.source_chat_id,
                    input.chat_id,
                    target.parent_chat_id.as_deref(),
                ),
                Recipient::Parent => {
                    is_direct_delegated_child(
                        input.chat_id,
                        input.source_chat_id,
                        source.parent_chat_id.as_deref(),
                    ) && source
                        .script_launch
                        .as_ref()
                        .is_some_and(|launch| launch.parent_chat_id.as_str() == input.chat_id)
                }
            })
    });
    let Some((target_id, target)) = target else {
        return Err(validation(
            ErrorCode::AGENT_RESUME_NOT_DELEGATED,
            "Only a directly delegated child can be resumed",
            403,
        )
        .into());
    };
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
    assert_content(input.command, None)?;
    preflight(target)?;
    let chat_id = target_id.clone();
    drop(snapshot);
    let read_signal = Some(TranscriptReadSignal::new(signal));
    let key = transcripts.capture_chat_key(chat_id.as_str())?;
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
        chat_id,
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
        user_message_presentation: input.user_message_presentation.clone(),
        inter_agent_message: input.inter_agent_message.clone(),
        question_reply: None,
    })
}

pub(crate) fn resume_failure(cause: Box<dyn Error>) -> AgentResumeFailure {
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
    } else if cause.is::<ModelSelectionError>() {
        AgentResumeFailureKind::DomainOrValidation(ErrorCode::MODEL_SELECTION_ERROR)
    } else {
        AgentResumeFailureKind::Unknown
    };
    AgentResumeFailure { kind, cause }
}

#[cfg(test)]
mod tests;
