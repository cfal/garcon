//! Resolves command project paths without interpreting executor paths locally.

use std::future::Future;

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::{
    error_codes::ErrorCode,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
};
use garcon_js::trim;

use crate::{
    command_support::validation, command_validation_error::CommandValidationError,
    types::ExecutionOperationResult,
};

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
