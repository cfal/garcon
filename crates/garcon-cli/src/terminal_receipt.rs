use std::io::Write;

use garcon_contract::agent_turn_receipt::{
    AgentTurnInterruptionReason, AgentTurnOutput, AgentTurnOutputUnavailableReason,
    AgentTurnReceipt, CompletedAgentTurnReceipt,
};

use crate::{
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::CliOutput,
};

pub fn require_completed_turn_receipt(
    receipt: &AgentTurnReceipt,
) -> Result<&CompletedAgentTurnReceipt, CliError> {
    use CliExitCode::{ConnectionFailure, Failure, OperationFailure};
    let error = |message, code| CliError::new(CliErrorPhase::ReceiptPolling, message, code);
    match receipt {
        AgentTurnReceipt::Completed(completed) => {
            if let AgentTurnOutput::Unavailable(output) = &completed.output {
                let reason = match output.reason {
                    AgentTurnOutputUnavailableReason::NoFinalResponse => {
                        "the provider did not expose a final response"
                    }
                    AgentTurnOutputUnavailableReason::TooLarge => {
                        "its result is too large for the CLI receipt"
                    }
                    AgentTurnOutputUnavailableReason::RetentionPressure => {
                        "server retention pressure prevented the CLI from retaining its result"
                    }
                };
                return Err(error(
                    format!(
                        "the turn completed, but {reason}; view the complete transcript in Garcon"
                    ),
                    ConnectionFailure,
                ));
            }
            Ok(completed)
        }
        AgentTurnReceipt::Failed(failed) => Err(error(
            format!(
                "agent turn failed [{}]: {}",
                failed.error_code.as_str(),
                failed.error
            ),
            Failure,
        )),
        AgentTurnReceipt::Interrupted(interrupted) => {
            let reason = match interrupted.reason {
                AgentTurnInterruptionReason::ChatDeleted => "the chat was deleted",
                AgentTurnInterruptionReason::UserStop => "the turn was stopped",
            };
            Err(error(
                format!("agent turn interrupted: {reason}"),
                OperationFailure,
            ))
        }
        AgentTurnReceipt::Pending(_) => Err(error(
            "turn receipt unexpectedly remained pending".into(),
            ConnectionFailure,
        )),
    }
}

/// Prints a completed turn's final response, if it has one.
pub fn write_terminal_result(
    receipt: &AgentTurnReceipt,
    output: &mut CliOutput<impl Write, impl Write>,
) -> Result<(), CliError> {
    let completed = require_completed_turn_receipt(receipt)?;
    if let AgentTurnOutput::Available(output_value) = &completed.output {
        output.completed(&output_value.text).map_err(|error| {
            CliError::new(
                CliErrorPhase::Submission,
                error.to_string(),
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })?;
    }
    Ok(())
}
