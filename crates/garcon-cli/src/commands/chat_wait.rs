use std::io::Write;

use garcon_contract::chat_id::ChatId;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    args::connection_options::CliConnectionOptions,
    client::GarconClientError,
    commands::receipt_poller::{
        ReceiptClient, ReceiptPollerDependencies, poll_existing_turn_receipt,
    },
    errors::{CliError, CliErrorPhase, CliExitCode},
    output::{CliOutput, terminal_receipt::require_completed_turn_receipt},
};

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "wait", rename_all = "camelCase")]
pub struct WaitCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub chat_id: ChatId,
    pub turn_id: String,
    pub json: bool,
}

pub async fn run_chat_wait(
    command: &WaitCliCommand,
    client: &dyn ReceiptClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
    dependencies: &dyn ReceiptPollerDependencies,
) -> Result<(), GarconClientError> {
    let receipt = poll_existing_turn_receipt(
        client,
        command.chat_id.as_str(),
        &command.turn_id,
        signal,
        dependencies,
    )
    .await?;
    if command.json {
        let rendered = serde_json::to_string_pretty(&receipt).map_err(output_error)?;
        output.result(&rendered).map_err(output_error)?;
        require_completed_turn_receipt(&receipt)?;
    } else {
        output
            .accepted(command.chat_id.as_str(), &command.turn_id)
            .map_err(output_error)?;
        let completed = require_completed_turn_receipt(&receipt)?;
        if let garcon_contract::agent_turn_receipt::AgentTurnOutput::Available(value) =
            &completed.output
        {
            output.completed(&value.text).map_err(output_error)?;
        }
    }
    Ok(())
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::ReceiptPolling,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}
