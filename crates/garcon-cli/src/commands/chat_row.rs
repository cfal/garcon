use std::io::Write;

use garcon_contract::{
    chat_id::ChatId,
    chat_row_contracts::{
        AddChatRowRequest, AddChatRowResponse, AddChatRowStatus, parse_chat_row_content,
    },
    cli_presentation::{CliBodyDisclosure, CliPresentation, CliRowFormat},
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{CliOutput, terminal::terminal_line},
};

#[derive(Debug)]
pub struct AddRowCliCommand {
    pub chat_id: ChatId,
    pub presentation: CliPresentation,
    pub format: CliRowFormat,
    pub disclosure: CliBodyDisclosure,
    pub title: Option<String>,
}

pub(crate) fn validate_add_row_content(content: &str) -> Result<(), CliError> {
    parse_chat_row_content(&json!(content))
        .map(|_| ())
        .map_err(|error| argument_error(error.to_string()).with_cause(error))
}

pub(crate) async fn add_row(
    command: &AddRowCliCommand,
    content: &str,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
    create_id: impl Fn() -> String,
) -> Result<AddChatRowResponse, GarconClientError> {
    validate_add_row_content(content)?;
    let target = client.get_chat_row_target(&command.chat_id, signal).await?;
    client
        .add_chat_row(
            &AddChatRowRequest {
                client_request_id: create_id(),
                client_message_id: create_id(),
                chat_id: command.chat_id.clone(),
                transcript_view_id: target.transcript_view_id,
                presentation: command.presentation.clone(),
                format: command.format,
                disclosure: command.disclosure,
                title: command.title.clone(),
                content: content.into(),
            },
            signal,
        )
        .await
}

pub(crate) fn write_added_row(
    response: &AddChatRowResponse,
    output: &mut CliOutput<impl Write, impl Write>,
) -> Result<(), CliError> {
    let style = match response.presentation {
        CliPresentation::Info => "info",
        CliPresentation::Notice => "notice",
        CliPresentation::Error => "error",
        CliPresentation::Custom { .. } => "custom",
    };
    let format = match response.format {
        CliRowFormat::Plain => "plain",
        CliRowFormat::Markdown => "markdown",
    };
    let disclosure = match response.disclosure {
        CliBodyDisclosure::Expanded => "expanded",
        CliBodyDisclosure::Collapsed => "collapsed",
    };
    let status = match response.status {
        AddChatRowStatus::Appended => "appended",
        AddChatRowStatus::Duplicate => "duplicate",
    };
    let lines = [
        format!("chat id: {}", response.chat_id),
        format!("transcript view id: {}", response.transcript_view_id),
        format!("ordinal: {}", response.ordinal),
        format!("type: {style}"),
        format!("format: {format}"),
        format!("disclosure: {disclosure}"),
        format!("status: {status}"),
    ];
    output
        .result(
            &lines
                .iter()
                .map(|line| terminal_line(line))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .map_err(|error| {
            CliError::new(
                CliErrorPhase::Submission,
                error.to_string(),
                CliExitCode::ConnectionFailure,
            )
            .with_cause(error)
        })
}
