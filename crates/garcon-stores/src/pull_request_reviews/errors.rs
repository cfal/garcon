use garcon_contract::error_codes::ErrorCode;
use garcon_interface::domain_error::DomainError;

pub fn review_storage_unavailable() -> DomainError {
    DomainError::new(
        ErrorCode::PULL_REQUEST_REVIEW_STORAGE_UNAVAILABLE,
        "Pull request review storage is unavailable until the controller restarts.",
        503,
        false,
    )
}

pub fn review_invalid(message: impl Into<String>) -> DomainError {
    DomainError::new(
        ErrorCode::PULL_REQUEST_REVIEW_VALIDATION_FAILED,
        message,
        400,
        false,
    )
}

pub fn review_not_found(subject: &str) -> DomainError {
    DomainError::new(
        ErrorCode::PULL_REQUEST_REVIEW_NOT_FOUND,
        format!("{subject} not found"),
        404,
        false,
    )
}

pub fn review_conflict(message: impl Into<String>) -> DomainError {
    DomainError::new(ErrorCode::PULL_REQUEST_REVIEW_CONFLICT, message, 409, false)
}
