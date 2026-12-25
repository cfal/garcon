use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;
use garcon_stores::workflows::errors::{WorkflowStoreError, WorkflowStoreErrorKind};

pub(super) fn incompatible_schema() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_SCHEMA_INCOMPATIBLE,
        "The workflow journal schema is incompatible. Deletion is fenced because workflow references are unknown. Keep this workspace intact and use a fresh development workspace.",
        503,
        false,
    )
}
pub(crate) fn store_error(error: WorkflowStoreError) -> DomainError {
    let (code, status, retryable) = match error.kind {
        WorkflowStoreErrorKind::IncompatibleSchema => return incompatible_schema(),
        WorkflowStoreErrorKind::Unavailable => (ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE, 503, true),
        WorkflowStoreErrorKind::NotFound => (ErrorCode::WORKFLOW_NOT_FOUND, 404, false),
        WorkflowStoreErrorKind::UnreadableRun
        | WorkflowStoreErrorKind::Conflict
        | WorkflowStoreErrorKind::StaleVersion => (ErrorCode::WORKFLOW_CONFLICT, 409, false),
        WorkflowStoreErrorKind::IdempotencyConflict => {
            (ErrorCode::IDEMPOTENCY_CONFLICT, 409, false)
        }
        WorkflowStoreErrorKind::LimitReached => (ErrorCode::WORKFLOW_LIMIT_REACHED, 409, false),
        WorkflowStoreErrorKind::Invalid => (ErrorCode::WORKFLOW_VALIDATION_FAILED, 400, false),
        WorkflowStoreErrorKind::Cancelled => (ErrorCode::REQUEST_CANCELLED, 499, false),
    };
    DomainError::new(code, error.message, status, retryable)
}

pub(crate) fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::WORKFLOW_VALIDATION_FAILED, message, 400, false)
}

pub(crate) fn not_found(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::WORKFLOW_NOT_FOUND, message, 404, false)
}

pub(crate) fn conflict(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::WORKFLOW_CONFLICT, message, 409, false)
}

pub(crate) fn preview_changed() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_PREVIEW_CHANGED,
        "The launch settings changed since they were previewed. Review the new preview.",
        409,
        false,
    )
}

pub(crate) fn consent_required() -> DomainError {
    DomainError::new(
        ErrorCode::WORKFLOW_CONSENT_REQUIRED,
        "This launch includes actions that bypass permission prompts and needs explicit confirmation.",
        409,
        false,
    )
}
