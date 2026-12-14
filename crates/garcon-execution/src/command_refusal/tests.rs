use std::error::Error;

use garcon_contract::{
    chat_command_contracts::{CommandErrorCode, SteerDeliveryOutcome},
    error_codes::ErrorCode,
    project_resolution::ProjectUnavailableReason,
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
};

use super::{CommandRefusal, command_refusal};
use crate::{
    command_project_path::StartProjectUnavailableError,
    command_validation_error::CommandValidationError,
    control_state::empty_stored_chat_execution_control,
    queue_steer_error::QueueEntrySteerError,
    session_commands::CommandExecutionControlError,
    steering_errors::{SteerDeliveryError, SteerDeliveryFailureOutcome},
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
        CommandRefusal::QueueEntrySteer(_) => "queue entry steer",
        CommandRefusal::SteerDelivery(_) => "steer delivery",
    }
}

#[test]
fn each_command_error_resolves_to_its_own_refusal() {
    let control = empty_stored_chat_execution_control("fixture-instance");
    let errors: [(Box<dyn Error>, &str); 7] = [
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
        (
            Box::new(QueueEntrySteerError::new(
                CommandErrorCode::try_from(ErrorCode::QUEUE_STEER_FINALIZATION_FAILED).unwrap(),
                "Synthetic finalization failure",
                500,
                SteerDeliveryOutcome::Accepted,
                Some(&control),
                None,
            )),
            "queue entry steer",
        ),
        (
            Box::new(SteerDeliveryError::new(
                Box::new(std::io::Error::other("Synthetic steer cause")),
                SteerDeliveryFailureOutcome::NotSent,
            )),
            "steer delivery",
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
