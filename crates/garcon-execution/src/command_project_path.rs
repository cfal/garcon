use std::future::Future;

use async_trait::async_trait;
use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::{
    error_codes::ErrorCode,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
};
use garcon_interface::resources::ExecutorCallOptions;
use garcon_js::trim;
use garcon_remote_client::executor_manager::ExecutorManager;

use crate::{
    command_support::validation, command_validation_error::CommandValidationError,
    types::ExecutionOperationResult,
};

#[async_trait(?Send)]
pub trait ManagedProjectInspector {
    async fn inspect(
        &self,
        executor_id: &str,
        project_path: &str,
        options: ExecutorCallOptions,
    ) -> ExecutionOperationResult<ProjectResolution>;
}

#[async_trait(?Send)]
impl ManagedProjectInspector for ExecutorManager {
    async fn inspect(
        &self,
        executor_id: &str,
        project_path: &str,
        options: ExecutorCallOptions,
    ) -> ExecutionOperationResult<ProjectResolution> {
        self.inspect_project(project_path.into(), Some(executor_id), Some(options))
            .await
    }
}

pub(crate) async fn resolves_to_approved_project(
    inspector: &dyn ManagedProjectInspector,
    executor_id: &str,
    requested: &str,
    approved: &str,
    options: ExecutorCallOptions,
) -> ExecutionOperationResult<bool> {
    Ok(
        matches!(inspector.inspect(executor_id, requested, options).await?,
        ProjectResolution::Available { effective_project_key } if effective_project_key == approved),
    )
}

#[derive(Debug, thiserror::Error)]
#[error("{validation}")]
pub struct StartProjectUnavailableError {
    pub reason: ProjectUnavailableReason,
    #[source]
    pub validation: CommandValidationError,
}

impl DiagnosticError for StartProjectUnavailableError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "StartProjectUnavailableError",
            code: Some(self.validation.code.as_str()),
        }
    }
}

pub async fn resolve_start_project_path<Fut>(
    project_path: &str,
    inspect: impl FnOnce(String) -> Fut,
) -> ExecutionOperationResult<String>
where
    Fut: Future<Output = ExecutionOperationResult<ProjectResolution>>,
{
    require_project_path(project_path)?;
    match inspect(project_path.into()).await? {
        ProjectResolution::Available {
            effective_project_key,
        } => Ok(effective_project_key),
        ProjectResolution::Unavailable { reason } => Err(StartProjectUnavailableError {
            reason,
            validation: start_path_error(project_path, reason),
        }
        .into()),
    }
}

pub async fn resolve_updated_project_path<Fut>(
    project_path: &str,
    inspect: impl FnOnce(String) -> Fut,
) -> ExecutionOperationResult<String>
where
    Fut: Future<Output = ExecutionOperationResult<ProjectResolution>>,
{
    require_project_path(project_path)?;
    match inspect(project_path.into()).await? {
        ProjectResolution::Available {
            effective_project_key,
        } => Ok(effective_project_key),
        ProjectResolution::Unavailable { reason } => Err(match reason {
            ProjectUnavailableReason::NotFound => {
                path_not_found(ErrorCode::PROJECT_PATH_NOT_FOUND, project_path)
            }
            ProjectUnavailableReason::NotADirectory => {
                not_directory(ErrorCode::PROJECT_PATH_NOT_DIRECTORY, project_path)
            }
            _ => start_path_error(project_path, reason),
        }
        .into()),
    }
}

fn require_project_path(project_path: &str) -> Result<(), CommandValidationError> {
    if trim(project_path).is_empty() {
        return Err(validation(
            ErrorCode::VALIDATION_FAILED,
            "projectPath is required",
            400,
        ));
    }
    Ok(())
}

fn start_path_error(path: &str, reason: ProjectUnavailableReason) -> CommandValidationError {
    match reason {
        ProjectUnavailableReason::NotFound => path_not_found(ErrorCode::VALIDATION_FAILED, path),
        ProjectUnavailableReason::NotADirectory => {
            not_directory(ErrorCode::VALIDATION_FAILED, path)
        }
        ProjectUnavailableReason::OutsideBase => validation(
            ErrorCode::PROJECT_PATH_OUTSIDE_BASE,
            "Project path is outside the allowed base directory",
            403,
        ),
        ProjectUnavailableReason::PermissionDenied => validation(
            ErrorCode::VALIDATION_FAILED,
            format!("Project folder cannot be accessed: {path}"),
            403,
        ),
    }
}

fn path_not_found(code: ErrorCode, path: &str) -> CommandValidationError {
    validation(code, format!("Project path not found: {path}"), 404)
}

fn not_directory(code: ErrorCode, path: &str) -> CommandValidationError {
    validation(
        code,
        format!("Project path is not a directory: {path}"),
        400,
    )
}

#[cfg(test)]
mod tests;
