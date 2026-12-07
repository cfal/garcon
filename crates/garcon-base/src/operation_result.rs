use std::error::Error;

use garcon_contract::error_codes::ErrorCode;

use crate::{domain_error::DomainError, log::Logger, panic_containment::PanicReport};

pub type ExecutionOperationResult<T> = Result<T, Box<dyn Error>>;

/// Logs a contained panic once and answers its caller with a generic internal error.
pub fn contained_result<T>(
    logger: &dyn Logger,
    context: &str,
    result: Result<ExecutionOperationResult<T>, PanicReport>,
) -> ExecutionOperationResult<T> {
    result.unwrap_or_else(|report| {
        report.log(logger, context);
        Err(contained_panic_error().into())
    })
}

pub fn contained_panic_error() -> DomainError {
    DomainError::new(
        ErrorCode::INTERNAL_ERROR,
        "Internal server error",
        500,
        true,
    )
}
