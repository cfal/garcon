//! Keeps provider relocation reversible until the controller commits its new path.

use std::{error::Error, future::Future, rc::Rc};

use garcon_base::{
    domain_error::DomainError, executor_disconnect::as_agent_integration_error, log::Logger,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::{
    errors::AgentIntegrationErrorCode, execution::AgentProjectPathUpdatePreparation,
    transcript::AgentNativeSessionRef,
};
use garcon_js::OptionalNullable;

use crate::types::ExecutionOperationResult;

#[cfg(test)]
mod tests;

pub struct ProjectPathTransaction<'a> {
    pub chat_id: &'a str,
    pub agent_id: &'a str,
    pub fallback_native_session: OptionalNullable<AgentNativeSessionRef>,
    pub logger: &'a dyn Logger,
}

pub async fn run_project_path_update_transaction<T>(
    input: ProjectPathTransaction<'_>,
    prepare: impl Future<
        Output = ExecutionOperationResult<Option<Rc<dyn AgentProjectPathUpdatePreparation>>>,
    >,
    persist: impl AsyncFnOnce(
        OptionalNullable<AgentNativeSessionRef>,
    ) -> ExecutionOperationResult<Option<T>>,
    publish: impl FnOnce(&T) -> ExecutionOperationResult<()>,
) -> ExecutionOperationResult<Option<T>> {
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
    let updated = match persist(native).await {
        Ok(Some(updated)) => updated,
        missing => {
            rollback(preparation.as_deref(), &input, missing.err()).await?;
            return Ok(None);
        }
    };

    // A publication failure after persistence must leave both native copies intact.
    publish(&updated)?;
    if let Some(preparation) = preparation
        && let Err(error) = preparation.commit().await
    {
        input.logger.warn(&format!(
            "Project-path preparation cleanup failed ({}, {}): {error}",
            input.chat_id, input.agent_id
        ));
    }
    Ok(Some(updated))
}

async fn rollback(
    preparation: Option<&dyn AgentProjectPathUpdatePreparation>,
    input: &ProjectPathTransaction<'_>,
    persistence_error: Option<Box<dyn Error>>,
) -> ExecutionOperationResult<()> {
    let rollback_error = match preparation {
        Some(preparation) => preparation.rollback().await.err(),
        None => None,
    };
    let Some(rollback_error) = rollback_error else {
        return persistence_error.map_or(Ok(()), Err);
    };
    input.logger.warn(&format!(
        "Project-path preparation rollback failed ({}, {}): {rollback_error}{}",
        input.chat_id,
        input.agent_id,
        persistence_error
            .as_ref()
            .map_or(String::new(), |error| format!(
                "; persistence error: {error}"
            )),
    ));
    let cause: Box<dyn Error> = match persistence_error {
        Some(persistence_error) => Box::new(ProjectPathPersistenceRollbackError {
            persistence_error,
            rollback_error,
        }),
        None => rollback_error,
    };
    Err(DomainError::new(
        ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN,
        "The agent did not confirm the project path rollback",
        504,
        true,
    )
    .with_cause(cause)
    .into())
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
        Code::TIMEOUT => (ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN, 504),
        Code::SESSION_BUSY => (ErrorCode::CHAT_NOT_IDLE, 409),
        Code::UNAVAILABLE | Code::EXECUTOR_BUSY | Code::BINARY_NOT_FOUND => {
            (ErrorCode::PROJECT_PATH_UPDATE_FAILED, 503)
        }
        _ => (ErrorCode::PROJECT_PATH_UPDATE_FAILED, 502),
    };
    DomainError::new(code, &integration.message, status, integration.retryable)
}
