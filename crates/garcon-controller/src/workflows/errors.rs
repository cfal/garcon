use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;
use garcon_stores::workflows::errors::{WorkflowStoreError, WorkflowStoreErrorKind};

pub(crate) fn store_error(error: WorkflowStoreError) -> DomainError {
    let (code, status, retryable) = match error.kind {
        WorkflowStoreErrorKind::Unavailable => (ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE, 503, true),
        WorkflowStoreErrorKind::NotFound => (ErrorCode::WORKFLOW_NOT_FOUND, 404, false),
        WorkflowStoreErrorKind::Conflict | WorkflowStoreErrorKind::StaleVersion => {
            (ErrorCode::WORKFLOW_CONFLICT, 409, false)
        }
        WorkflowStoreErrorKind::IdempotencyConflict => (ErrorCode::IDEMPOTENCY_CONFLICT, 409, false),
        WorkflowStoreErrorKind::LimitReached => (ErrorCode::WORKFLOW_LIMIT_REACHED, 409, false),
        WorkflowStoreErrorKind::BudgetExhausted => {
            (ErrorCode::WORKFLOW_BUDGET_EXHAUSTED, 409, false)
        }
        WorkflowStoreErrorKind::Invalid => (ErrorCode::WORKFLOW_VALIDATION_FAILED, 400, false),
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
