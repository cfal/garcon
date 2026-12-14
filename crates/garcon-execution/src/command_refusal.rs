use std::error::Error;

use crate::{
    command_project_path::StartProjectUnavailableError,
    command_validation_error::CommandValidationError,
    session_commands::CommandExecutionControlError,
    types::{QueueEntryMutationError, QueuePauseChangedError},
};

#[derive(Debug)]
pub enum CommandRefusal<'a> {
    Validation(&'a CommandValidationError),
    StartProjectUnavailable(&'a StartProjectUnavailableError),
    ExecutionControl(&'a CommandExecutionControlError),
    QueueEntryMutation(&'a QueueEntryMutationError),
    QueuePauseChanged(&'a QueuePauseChangedError),
}

pub fn command_refusal<'a>(error: &'a (dyn Error + 'static)) -> Option<CommandRefusal<'a>> {
    error
        .downcast_ref::<CommandValidationError>()
        .map(CommandRefusal::Validation)
        .or_else(|| {
            error
                .downcast_ref::<StartProjectUnavailableError>()
                .map(CommandRefusal::StartProjectUnavailable)
        })
        .or_else(|| {
            error
                .downcast_ref::<CommandExecutionControlError>()
                .map(CommandRefusal::ExecutionControl)
        })
        .or_else(|| {
            error
                .downcast_ref::<QueueEntryMutationError>()
                .map(CommandRefusal::QueueEntryMutation)
        })
        .or_else(|| {
            error
                .downcast_ref::<QueuePauseChangedError>()
                .map(CommandRefusal::QueuePauseChanged)
        })
}

#[cfg(test)]
mod tests;
