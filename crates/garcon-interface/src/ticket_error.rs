use std::{error::Error, fmt, ops::Deref};

use garcon_base::errors::{DiagnosticError, ErrorMetadata};
use garcon_contract::{
    error_codes::ErrorCode,
    public_refusal::{ErrorStatus, PublicRefusal},
    ticket_validation::TicketValidationError,
    tickets::{Ticket, TicketComment, TicketErrorCode},
};

use crate::domain_error::DomainError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketErrorPolicy {
    pub status: ErrorStatus,
    pub retryable: bool,
}

pub fn ticket_error_policy(code: TicketErrorCode) -> TicketErrorPolicy {
    let (status, retryable) = match ErrorCode::from(code) {
        ErrorCode::TICKET_VALIDATION_FAILED => (ErrorStatus::BAD_REQUEST, false),
        ErrorCode::TICKET_UNAUTHORIZED => (ErrorStatus::UNAUTHORIZED, false),
        ErrorCode::TICKET_FORBIDDEN | ErrorCode::TICKET_COMMANDS_DISABLED => {
            (ErrorStatus::FORBIDDEN, false)
        }
        ErrorCode::TICKET_NOT_FOUND
        | ErrorCode::TICKET_COMMENT_NOT_FOUND
        | ErrorCode::TICKET_CHAT_NOT_FOUND => (ErrorStatus::NOT_FOUND, false),
        ErrorCode::TICKET_STORE_CHANGED
        | ErrorCode::TICKET_REVISION_CONFLICT
        | ErrorCode::TICKET_COMMENT_REVISION_CONFLICT
        | ErrorCode::TICKET_ALREADY_CLAIMED
        | ErrorCode::TICKET_REQUEST_CONFLICT
        | ErrorCode::TICKET_RELATIONSHIP_CYCLE
        | ErrorCode::TICKET_INVALID_TRANSITION
        | ErrorCode::TICKET_LIMIT_REACHED
        | ErrorCode::TICKET_SOURCE_UNAVAILABLE => (ErrorStatus::CONFLICT, false),
        ErrorCode::TICKET_COLLECTION_CHANGED => (ErrorStatus::CONFLICT, true),
        ErrorCode::TICKET_REQUEST_TOO_LARGE | ErrorCode::TICKET_RESULT_TOO_LARGE => {
            (ErrorStatus::PAYLOAD_TOO_LARGE, false)
        }
        ErrorCode::TICKET_PROJECT_UNAVAILABLE => (ErrorStatus::SERVICE_UNAVAILABLE, true),
        ErrorCode::TICKET_STORAGE_UNAVAILABLE => (ErrorStatus::SERVICE_UNAVAILABLE, false),
        ErrorCode::TICKET_INTERNAL_ERROR => (ErrorStatus::INTERNAL_SERVER_ERROR, false),
        _ => unreachable!("registered ticket code has no error policy"),
    };
    TicketErrorPolicy { status, retryable }
}

#[derive(Debug)]
pub struct TicketDomainError {
    domain: DomainError,
    pub code: TicketErrorCode,
    pub current_ticket: Option<Ticket>,
    pub current_comment: Option<TicketComment>,
}

impl TicketDomainError {
    pub const NAME: &'static str = "TicketDomainError";

    pub fn new(
        code: TicketErrorCode,
        message: impl Into<String>,
        current_ticket: Option<Ticket>,
        current_comment: Option<TicketComment>,
    ) -> Self {
        let policy = ticket_error_policy(code);
        Self {
            domain: DomainError::new(
                code.into(),
                message,
                policy.status.as_u16(),
                policy.retryable,
            ),
            code,
            current_ticket,
            current_comment,
        }
    }
}

impl Deref for TicketDomainError {
    type Target = DomainError;
    fn deref(&self) -> &DomainError {
        &self.domain
    }
}

impl fmt::Display for TicketDomainError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.domain, formatter)
    }
}

impl Error for TicketDomainError {}

impl From<TicketValidationError> for TicketDomainError {
    fn from(error: TicketValidationError) -> Self {
        let code = TicketErrorCode::try_from(ErrorCode::TICKET_VALIDATION_FAILED)
            .expect("ticket validation code");
        Self::new(code, error.to_string(), None, None)
    }
}

pub fn validate_ticket_input<T, E: Into<Box<dyn Error>>>(
    parse: impl FnOnce() -> Result<T, E>,
) -> Result<T, Box<dyn Error>> {
    parse().map_err(
        |error| match error.into().downcast::<TicketValidationError>() {
            Ok(error) => Box::new(TicketDomainError::from(*error)),
            Err(error) => error,
        },
    )
}

impl DiagnosticError for TicketDomainError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::coded(Self::NAME, self.domain.code.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketRefusal<'a> {
    pub refusal: PublicRefusal<'a>,
    pub current_ticket: Option<&'a Ticket>,
    pub current_comment: Option<&'a TicketComment>,
}

pub fn ticket_refusal<'a>(error: &'a (dyn Error + 'static)) -> Option<TicketRefusal<'a>> {
    let domain = crate::domain_error::as_domain_error(error)?;
    let conflict = error.downcast_ref::<TicketDomainError>();
    Some(TicketRefusal {
        refusal: PublicRefusal {
            status: ErrorStatus::or_internal_server_error(domain.status).as_u16(),
            code: domain.code.as_str(),
            message: &domain.message,
            retryable: domain.retryable,
        },
        current_ticket: conflict.and_then(|error| error.current_ticket.as_ref()),
        current_comment: conflict.and_then(|error| error.current_comment.as_ref()),
    })
}

#[cfg(test)]
mod tests;
