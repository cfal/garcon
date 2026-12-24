use std::{error::Error, future::Future, rc::Rc};

use garcon_base::log::Logger;
use garcon_chats::store::{RegistryDurability, RegistryError, ResolvedChat, WriteOutcome};
use garcon_contract::{chat_id::ChatId, error_codes::ErrorCode};
use garcon_interface::{
    domain_error::DomainError, errors::executor_disconnect::as_agent_integration_error,
};
use garcon_interface::{
    errors::AgentIntegrationErrorCode, execution::AgentProjectPathUpdatePreparation,
    transcript::AgentNativeSessionRef,
};
use garcon_js::OptionalNullable;

use crate::types::ExecutionOperationResult;

#[cfg(test)]
mod tests;

pub struct ProjectPathTransaction<'a> {
    pub chat_id: &'a ChatId,
    pub agent_id: &'a str,
    pub fallback_native_session: OptionalNullable<AgentNativeSessionRef>,
    pub logger: &'a dyn Logger,
}

pub async fn run_project_path_update_transaction(
    input: ProjectPathTransaction<'_>,
    prepare: impl Future<
        Output = ExecutionOperationResult<Option<Rc<dyn AgentProjectPathUpdatePreparation>>>,
    >,
    persist: impl AsyncFnOnce(OptionalNullable<AgentNativeSessionRef>) -> WriteOutcome,
    publish: impl FnOnce(&ResolvedChat, bool) -> ExecutionOperationResult<()>,
) -> ExecutionOperationResult<ResolvedChat> {
    let preparation = prepare
        .await
        .map_err(|error| preparation_error(error.as_ref()))?;
    let native = preparation
        .as_deref()
        .map(AgentProjectPathUpdatePreparation::native_session)
        .filter(|value| !value.is_absent())
        .map_or_else(
            || input.fallback_native_session.clone(),
            |native| native.as_option().copied().cloned().into(),
        );
    let publish_session = !native.is_absent();
    let (updated, observer_error) = match persist(native).await {
        WriteOutcome::Rejected(error) => {
            let persistence_error: Box<dyn Error> = match error {
                RegistryError::Domain(error) => error.into(),
                other => other.into(),
            };
            if let Some(preparation) = preparation
                && let Err(rollback_error) = preparation.rollback().await
            {
                input.logger.warn(&format!(
                    "Project-path preparation rollback failed ({}, {}): {rollback_error}; persistence error: {persistence_error}",
                    input.chat_id, input.agent_id
                ));
                return Err(
                    unknown("The agent did not confirm the project path rollback")
                        .with_cause(Box::new(ProjectPathPersistenceRollbackError {
                            persistence_error,
                            rollback_error,
                        }))
                        .into(),
                );
            }
            return Err(persistence_error);
        }
        WriteOutcome::Missing => {
            return Err(unknown("Project path owner missing during persistence").into());
        }
        WriteOutcome::Replaced { error, .. } => {
            let failure = unknown("Project path owner changed during persistence");
            return Err(match error {
                Some(error) => failure.with_cause(error.into()),
                None => failure,
            }
            .into());
        }
        WriteOutcome::Installed {
            update,
            sync_error,
            observer_error,
        } => {
            if let Some(error) = sync_error {
                return Err(unknown("Project path durability unconfirmed")
                    .with_cause(error.into())
                    .into());
            }
            if update.durability != RegistryDurability::Durable {
                return Err(unknown("Project path durability unconfirmed").into());
            }
            (update.entry, observer_error)
        }
    };
    if let Some(error) = &observer_error {
        input.logger.warn(&format!(
            "Project path saved but observer failed ({}): {error}",
            input.chat_id
        ));
    }
    publish(&updated, publish_session).map_err(|error| {
        unknown("Project path saved but session publication failed").with_cause(error)
    })?;
    if let Some(preparation) = preparation
        && let Err(error) = preparation.commit().await
    {
        input.logger.warn(&format!(
            "Project-path preparation cleanup failed ({}, {}): {error}",
            input.chat_id, input.agent_id
        ));
        return Err(unknown("Project path saved but cleanup unconfirmed")
            .with_cause(error)
            .into());
    }
    if let Some(error) = observer_error {
        return Err(error.into());
    }
    Ok(updated)
}

pub(crate) fn unknown(message: &str) -> DomainError {
    DomainError::new(
        ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN,
        message,
        504,
        true,
    )
}

#[derive(Debug, thiserror::Error)]
#[error("Project path persistence and rollback failed")]
pub struct ProjectPathPersistenceRollbackError {
    #[source]
    pub persistence_error: Box<dyn Error>,
    pub rollback_error: Box<dyn Error>,
}

fn preparation_error(error: &(dyn Error + 'static)) -> DomainError {
    use AgentIntegrationErrorCode as Code;
    use garcon_interface::errors::{
        AgentDeliveryOutcome, executor_disconnect::as_agent_call_error,
    };
    if let Some(call) = as_agent_call_error(error)
        && call.outcome == AgentDeliveryOutcome::Unknown
    {
        return unknown(&call.message);
    }
    let Some(integration) = as_agent_integration_error(error) else {
        return DomainError::new(ErrorCode::CHAT_NOT_IDLE, error.to_string(), 409, true);
    };
    let (code, status) = match integration.code {
        Code::TRANSCRIPT_UNAVAILABLE | Code::SESSION_NOT_FOUND => {
            (ErrorCode::PROJECT_PATH_NATIVE_PATH_UNRESOLVED, 409)
        }
        Code::PROJECT_PATH_DESTINATION_REJECTED => {
            (ErrorCode::PROJECT_PATH_DESTINATION_REJECTED, 422)
        }
        Code::OPERATION_UNSUPPORTED => (ErrorCode::PROJECT_PATH_UPDATE_UNSUPPORTED, 422),
        Code::TIMEOUT | Code::OUTCOME_UNKNOWN => {
            (ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN, 504)
        }
        Code::SESSION_BUSY => (ErrorCode::CHAT_NOT_IDLE, 409),
        Code::UNAVAILABLE | Code::EXECUTOR_BUSY | Code::BINARY_NOT_FOUND => {
            (ErrorCode::PROJECT_PATH_UPDATE_FAILED, 503)
        }
        _ => (ErrorCode::PROJECT_PATH_UPDATE_FAILED, 502),
    };
    DomainError::new(code, &integration.message, status, integration.retryable)
}
