use std::cell::RefCell;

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
