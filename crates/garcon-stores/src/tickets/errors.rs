use garcon_contract::{
    error_codes::ErrorCode,
    ticket_validation::MAX_SAFE_TICKET_INTEGER,
    tickets::{Ticket, TicketComment, TicketErrorCode},
};
use garcon_interface::ticket_error::TicketDomainError;

use crate::error::{StoreError, StoreResult};

pub(crate) type Result<T> = StoreResult<T>;

pub(super) enum TicketFault {
    Storage,
    Domain {
        code: TicketErrorCode,
        message: String,
        ticket: Option<Box<Ticket>>,
        comment: Option<Box<TicketComment>>,
    },
}

impl TicketFault {
    pub(super) fn capture(error: StoreError) -> Self {
        match error {
            StoreError::Ticket(error) => Self::domain(*error),
            StoreError::Erased(error) => match error.downcast::<TicketDomainError>() {
                Ok(error) => Self::domain(*error),
                Err(_) => Self::Storage,
            },
            StoreError::Domain(_)
            | StoreError::TicketValidation(_)
            | StoreError::ChatBoard(_)
            | StoreError::Snippet(_)
            | StoreError::Preamble(_)
            | StoreError::ScheduledPrompt(_)
            | StoreError::Canvas(_)
            | StoreError::ModelSelection(_)
            | StoreError::AgentCall(_)
            | StoreError::AuthValidation(_)
            | StoreError::AuthSnapshotChanged(_)
            | StoreError::ExecutorConfigUpgrade(_)
            | StoreError::InvalidUrl(_)
            | StoreError::UrlParse(_)
            | StoreError::Token(_)
            | StoreError::TemplateExpansion(_)
            | StoreError::LoadChatBoards(_)
            | StoreError::ChatBoardCommittedUnknown(_)
            | StoreError::SnippetCommittedUnknown(_)
            | StoreError::PreambleCommittedUnknown(_)
            | StoreError::InvalidTime(_)
            | StoreError::Named(_)
            | StoreError::MalformedStoredJson(_)
            | StoreError::ReadState(_)
            | StoreError::Write(_)
            | StoreError::AtomicWrite(_)
            | StoreError::Io(_)
            | StoreError::Json(_)
            | StoreError::Sqlite(_)
            | StoreError::Join(_)
            | StoreError::Message(_) => Self::Storage,
        }
    }

    fn domain(error: TicketDomainError) -> Self {
        Self::Domain {
            code: error.code,
            message: error.message.clone(),
            ticket: error.current_ticket.map(Box::new),
            comment: error.current_comment.map(Box::new),
        }
    }

    pub(super) fn into_error(self) -> StoreError {
        match self {
            Self::Storage => ticket_storage_unavailable().into(),
            Self::Domain {
                code,
                message,
                ticket,
                comment,
            } => TicketDomainError::new(
                code,
                message,
                ticket.map(|value| *value),
                comment.map(|value| *value),
            )
            .into(),
        }
    }
}

pub fn ticket_error(code: ErrorCode, message: &str) -> TicketDomainError {
    ticket_conflict(code, message, None, None)
}

pub(crate) fn ticket_conflict(
    code: ErrorCode,
    message: &str,
    ticket: Option<Ticket>,
    comment: Option<TicketComment>,
) -> TicketDomainError {
    let code = TicketErrorCode::try_from(code).expect("registered ticket code");
    TicketDomainError::new(code, message, ticket, comment)
}

pub(super) fn ticket_storage_unavailable() -> TicketDomainError {
    ticket_error(
        ErrorCode::TICKET_STORAGE_UNAVAILABLE,
        "Ticket storage is unavailable. Restart the server or restore a valid database.",
    )
}

pub(super) fn next_ticket_counter(value: f64) -> Result<u64> {
    if !garcon_js::is_safe_integer(value) || value < 0.0 || value >= MAX_SAFE_TICKET_INTEGER - 1.0 {
        return Err(ticket_error(
            ErrorCode::TICKET_LIMIT_REACHED,
            "The ticket counter limit has been reached.",
        )
        .into());
    }
    Ok(value as u64 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_cases::{CaseError, javascript_number, markers::undefined, replay};
    use serde_json::json;

    fn captured_code(error: StoreError) -> Option<TicketErrorCode> {
        match TicketFault::capture(error) {
            TicketFault::Domain { code, .. } => Some(code),
            TicketFault::Storage => None,
        }
    }

    #[test]
    fn a_ticket_domain_error_is_captured_whether_typed_or_erased() {
        let ticket = || ticket_error(ErrorCode::TICKET_NOT_FOUND, "Missing");
        let expected = TicketErrorCode::try_from(ErrorCode::TICKET_NOT_FOUND).ok();
        assert_eq!(captured_code(ticket().into()), expected);
        let erased: Box<dyn std::error::Error> = Box::new(ticket());
        assert_eq!(captured_code(erased.into()), expected);
        let foreign: Box<dyn std::error::Error> = Box::new(std::fmt::Error);
        assert_eq!(captured_code(foreign.into()), None);
        assert_eq!(captured_code("Inconsistent ticket record.".into()), None);
    }

    #[test]
    fn next_counter_matches_the_recorded_original() {
        replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/ticket-counter"),
            |function, args| {
                if function != "nextTicketCounter" {
                    return Err(CaseError::unhandled(function));
                }
                let number = javascript_number(function, args.first())?;
                match next_ticket_counter(number) {
                    Ok(value) => Ok(json!(value)),
                    Err(error) => {
                        let StoreError::Ticket(error) = error else {
                            return Err(CaseError::unhandled(function));
                        };
                        Ok(
                            json!({"$":"error","name":TicketDomainError::NAME,"message":error.message,
                        "properties":{"code":ErrorCode::from(error.code).as_str(),"status":error.status,"retryable":error.retryable,
                        "currentTicket":error.current_ticket.as_ref().map_or_else(undefined, |value| json!(value)),
                        "currentComment":error.current_comment.as_ref().map_or_else(undefined, |value| json!(value))}}),
                        )
                    }
                }
            },
        );
    }
}
