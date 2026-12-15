use std::error::Error;

use garcon_contract::{error_codes::ErrorCode, project_resolution::ProjectUnavailableReason};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
};

use super::{CommandRefusal, command_refusal};
use crate::{
    command_project_path::StartProjectUnavailableError,
    command_validation_error::CommandValidationError,
    control_state::empty_stored_chat_execution_control,
    session_commands::CommandExecutionControlError,
    types::{QueueEntryMutationCode, QueueEntryMutationError, QueuePauseChangedError},
};

fn validation() -> CommandValidationError {
    CommandValidationError::new(
        ErrorCode::VALIDATION_FAILED,
        "Synthetic refusal",
        400,
        false,
    )
}

fn shape(refusal: CommandRefusal<'_>) -> &'static str {
    match refusal {
        CommandRefusal::Validation(_) => "validation",
        CommandRefusal::StartProjectUnavailable(_) => "start project unavailable",
        CommandRefusal::ExecutionControl(_) => "execution control",
        CommandRefusal::QueueEntryMutation(_) => "queue entry mutation",
        CommandRefusal::QueuePauseChanged(_) => "queue pause changed",
    }
}

#[test]
fn each_command_error_resolves_to_its_own_refusal() {
    let control = empty_stored_chat_execution_control("fixture-instance");
    let errors: [(Box<dyn Error>, &str); 5] = [
        (Box::new(validation()), "validation"),
        (
            Box::new(StartProjectUnavailableError {
                reason: ProjectUnavailableReason::NotFound,
                validation: validation(),
            }),
            "start project unavailable",
        ),
        (
            Box::new(CommandExecutionControlError {
                validation: validation(),
                control: Box::new(control.clone()),
            }),
            "execution control",
        ),
        (
            Box::new(QueueEntryMutationError::new(
                QueueEntryMutationCode::NotFound,
                "Synthetic missing entry",
                &control,
            )),
            "queue entry mutation",
        ),
        (
            Box::new(QueuePauseChangedError::new(&control)),
            "queue pause changed",
        ),
    ];
    for (error, expected) in errors {
        assert_eq!(command_refusal(error.as_ref()).map(shape), Some(expected));
    }
}

#[test]
fn other_failures_are_not_command_refusals() {
    let errors: [Box<dyn Error>; 4] = [
        Box::new(DomainError::new_validation("Synthetic domain refusal")),
        Box::new(AgentIntegrationError::new(
            AgentIntegrationErrorCode::SESSION_BUSY,
            "Synthetic agent refusal",
            true,
            None,
        )),
        Box::new(std::io::Error::other("Synthetic unexpected failure")),
        "Synthetic string failure".into(),
    ];
    for error in errors {
        assert!(command_refusal(error.as_ref()).is_none(), "{error}");
    }
}
