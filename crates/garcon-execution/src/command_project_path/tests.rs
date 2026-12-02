use std::{cell::RefCell, rc::Rc};

use garcon_cases::{CaseError, replay, text, unknown};
use serde_json::{Value, json};

use super::*;

async fn trace(
    operation: &str,
    path: &str,
    resolution: ProjectResolution,
) -> Result<Value, CaseError> {
    let calls = RefCell::new(Vec::new());
    let inspect = |path| {
        calls.borrow_mut().push(path);
        std::future::ready(Ok(resolution))
    };
    let result = match operation {
        "start" => resolve_start_project_path(path, inspect).await,
        "update" => resolve_updated_project_path(path, inspect).await,
        _ => return Err(CaseError::undeliverable("invalid operation")),
    };
    let calls = calls.into_inner();
    match result {
        Ok(value) => Ok(json!({"value": value, "calls": calls})),
        Err(error) => {
            let (name, validation, reason) =
                if let Some(error) = error.downcast_ref::<StartProjectUnavailableError>() {
                    (
                        error.diagnostic_metadata().name,
                        &error.validation,
                        Some(error.reason),
                    )
                } else if let Some(error) = error.downcast_ref::<CommandValidationError>() {
                    (error.diagnostic_metadata().name, error, None)
                } else {
                    return Err(CaseError::undeliverable(error.to_string()));
                };
            let mut fields = json!({
                "name": name,
                "code": validation.code.as_str(),
                "message": validation.message,
                "status": validation.status,
                "retryable": validation.retryable,
            });
            if let Some(reason) = reason {
                fields["reason"] = json!(reason);
            }
            Ok(json!({"error": fields, "calls": calls}))
        }
    }
}

#[test]
fn command_project_paths_match_bun() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/command-project-path"
        ),
        |function, args| {
            if function != "projectPathCommandTrace" {
                return Err(CaseError::unhandled(function));
            }
            let operation = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing operation"))?;
            let path = text(function, args.get(1))?
                .ok_or_else(|| CaseError::undeliverable("missing path"))?;
            let resolution = serde_json::from_value(unknown(function, args.get(2))?.into_owned())
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            runtime.block_on(trace(operation, path, resolution))
        },
    );
}

const PROJECT_PATH: &str = "/workspace/project";

fn available(path: String) -> std::future::Ready<ExecutionOperationResult<ProjectResolution>> {
    std::future::ready(Ok(ProjectResolution::Available {
        effective_project_key: path,
    }))
}

#[tokio::test]
async fn preserves_nonblank_paths_before_inspection() {
    for start in [true, false] {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let resolve = |path: &str| {
            let path = path.to_owned();
            let seen = seen.clone();
            async move {
                let inspect = |path: String| {
                    seen.borrow_mut().push(path.clone());
                    available(path)
                };
                match start {
                    true => resolve_start_project_path(&path, inspect).await,
                    false => resolve_updated_project_path(&path, inspect).await,
                }
            }
        };
        let padded = format!("{PROJECT_PATH} ");
        assert_eq!(resolve(&padded).await.unwrap(), padded);
        assert_eq!(*seen.borrow(), [padded]);
        let error = resolve(" \t ").await.unwrap_err();
        assert_eq!(error.to_string(), "projectPath is required");
        assert_eq!(seen.borrow().len(), 1);
    }
}

#[tokio::test]
async fn returns_the_canonical_path_from_a_successful_inspection() {
    let inspect = |_| available("/real/project".into());
    assert_eq!(
        resolve_start_project_path(PROJECT_PATH, inspect)
            .await
            .unwrap(),
        "/real/project"
    );
    assert_eq!(
        resolve_updated_project_path(PROJECT_PATH, inspect)
            .await
            .unwrap(),
        "/real/project"
    );
}

#[tokio::test]
async fn preserves_caller_specific_errors_for_every_unavailable_reason() {
    for (reason, start, update) in [
        (
            ProjectUnavailableReason::NotFound,
            (
                ErrorCode::VALIDATION_FAILED,
                404,
                "Project path not found: /workspace/project",
            ),
            (
                ErrorCode::PROJECT_PATH_NOT_FOUND,
                404,
                "Project path not found: /workspace/project",
            ),
        ),
        (
            ProjectUnavailableReason::NotADirectory,
            (
                ErrorCode::VALIDATION_FAILED,
                400,
                "Project path is not a directory: /workspace/project",
            ),
            (
                ErrorCode::PROJECT_PATH_NOT_DIRECTORY,
                400,
                "Project path is not a directory: /workspace/project",
            ),
        ),
        (
            ProjectUnavailableReason::OutsideBase,
            (
                ErrorCode::PROJECT_PATH_OUTSIDE_BASE,
                403,
                "Project path is outside the allowed base directory",
            ),
            (
                ErrorCode::PROJECT_PATH_OUTSIDE_BASE,
                403,
                "Project path is outside the allowed base directory",
            ),
        ),
        (
            ProjectUnavailableReason::PermissionDenied,
            (
                ErrorCode::VALIDATION_FAILED,
                403,
                "Project folder cannot be accessed: /workspace/project",
            ),
            (
                ErrorCode::VALIDATION_FAILED,
                403,
                "Project folder cannot be accessed: /workspace/project",
            ),
        ),
    ] {
        let inspect = |_| std::future::ready(Ok(ProjectResolution::Unavailable { reason }));
        let error = resolve_start_project_path(PROJECT_PATH, inspect)
            .await
            .unwrap_err();
        let unavailable = error
            .downcast_ref::<StartProjectUnavailableError>()
            .unwrap();
        assert_eq!(
            (
                unavailable.validation.code,
                unavailable.validation.status,
                unavailable.validation.message.as_str(),
            ),
            start
        );
        let error = resolve_updated_project_path(PROJECT_PATH, inspect)
            .await
            .unwrap_err();
        let validation = error.downcast_ref::<CommandValidationError>().unwrap();
        assert_eq!(
            (
                validation.code,
                validation.status,
                validation.message.as_str()
            ),
            update
        );
    }
}
