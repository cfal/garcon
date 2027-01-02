use std::io::Write;

use garcon_contract::{
    chat_id::ChatId, chat_view::TranscriptMessage,
    transcript_entry_categories::TranscriptEntryOptionalCategory, workspace_reads::ReadChatRequest,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    args::connection_options::CliConnectionOptions,
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{CliOutput, terminal::terminal_body, transcript_message::format_transcript_message},
};

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "read", rename_all = "camelCase")]
pub struct ReadCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub chat_id: ChatId,
    pub anchor_ordinal: u64,
    pub before_context: usize,
    pub after_context: usize,
    pub included_categories: Vec<TranscriptEntryOptionalCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_view_id: Option<String>,
    pub json: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliChatReadResult<'a> {
    pub chat_id: &'a str,
    pub transcript_view_id: String,
    pub anchor_ordinal: u64,
    pub before_context: usize,
    pub after_context: usize,
    pub included_categories: &'a [TranscriptEntryOptionalCategory],
    pub messages: Vec<TranscriptMessage>,
    #[serde(skip)]
    pub truncated: bool,
}

fn read_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::ChatRead,
        message,
        CliExitCode::ConnectionFailure,
    )
}

pub(crate) async fn read_chat_window<'a>(
    command: &'a ReadCliCommand,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
) -> Result<CliChatReadResult<'a>, GarconClientError> {
    let request = ReadChatRequest {
        text_limit: None,
        chat_id: command.chat_id.clone(),
        ordinal: Some(command.anchor_ordinal),
        before: u32::try_from(command.before_context)
            .map_err(|_| argument_error("invalid before-context"))?,
        after: u32::try_from(command.after_context)
            .map_err(|_| argument_error("invalid after-context"))?,
        limit: None,
        include_errors: false,
        included_categories: command.included_categories.clone(),
        transcript_view_id: command.transcript_view_id.clone(),
    };
    let window = client.read_chat(&request, signal).await.map_err(|error| {
        let GarconClientError::Http(http) = &error else {
            return error;
        };
        let diagnostic = match http.error_code.as_deref() {
            Some("VALIDATION_FAILED") => argument_error(
                http.response_error
                    .clone()
                    .unwrap_or_else(|| http.diagnostic.message.clone()),
            ),
            Some("TRANSCRIPT_UNAVAILABLE") => read_error(
                http.response_error
                    .clone()
                    .unwrap_or_else(|| http.diagnostic.message.clone()),
            ),
            _ => return error,
        };
        diagnostic.with_cause(error).into()
    })?;
    Ok(CliChatReadResult {
        chat_id: command.chat_id.as_str(),
        transcript_view_id: window.transcript_view_id,
        anchor_ordinal: command.anchor_ordinal,
        before_context: command.before_context,
        after_context: command.after_context,
        included_categories: &command.included_categories,
        messages: window.messages.into_iter().map(|row| row.entry).collect(),
        truncated: window.truncated,
    })
}

pub(crate) fn format_chat_read_result(
    result: &CliChatReadResult<'_>,
    json: bool,
) -> Result<String, serde_json::Error> {
    if json {
        return serde_json::to_string_pretty(result);
    }
    let mut lines = vec![
        format!("chat id: {}", result.chat_id),
        format!("transcript view: {}", result.transcript_view_id),
        format!("anchor ordinal: {}", result.anchor_ordinal),
    ];
    for entry in &result.messages {
        lines.extend([String::new(), format_transcript_message(entry)?]);
    }
    Ok(terminal_body(&lines.join("\n")))
}

pub(crate) async fn run_chat_read(
    command: &ReadCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let result = read_chat_window(command, client, signal).await.map_err(|error| {
        if matches!(&error, GarconClientError::Http(http) if http.error_code.as_deref() == Some("STALE_TRANSCRIPT_VIEW")) {
            read_error("the transcript view changed; rerun search or read without --transcript-view-id").with_cause(error).into()
        } else { error }
    })?;
    let text = format_chat_read_result(&result, command.json)
        .map_err(|error| read_error(error.to_string()).with_cause(error))?;
    output
        .result(&text)
        .map_err(|error| read_error(error.to_string()).with_cause(error))?;
    if result.truncated {
        output
            .diagnostic("transcript window truncated by the server's scan or byte limit")
            .map_err(|error| read_error(error.to_string()).with_cause(error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
