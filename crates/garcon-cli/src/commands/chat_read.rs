use std::io::Write;

use garcon_contract::{
    chat_id::ChatId,
    chat_view::{
        CHAT_MESSAGES_MAX_LIMIT, ChatHistoryResponse, ChatHistoryState, ChatMessagesRequest,
        CompleteChatHistoryResponse, TranscriptMessage,
    },
    transcript_entry_categories::{
        TranscriptEntryCategory, TranscriptEntryOptionalCategory,
        transcript_entry_category_for_message,
    },
};
use garcon_js::Number;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    args::connection_options::CliConnectionOptions,
    client::{GarconClient, GarconClientError},
    commands::chat_export::export_category_name,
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
}

fn read_error(message: impl Into<String>) -> CliError {
    CliError::new(
        CliErrorPhase::ChatRead,
        message,
        CliExitCode::ConnectionFailure,
    )
}

async fn get_complete_history(
    client: &GarconClient,
    chat_id: &str,
    view: Option<&str>,
    before: Option<u64>,
    limit: u64,
    signal: Option<&CancellationToken>,
) -> Result<CompleteChatHistoryResponse, GarconClientError> {
    let response = client
        .get_chat_messages(
            &ChatMessagesRequest {
                chat_id: chat_id.into(),
                transcript_view_id: view.map(str::to_owned),
                before_ordinal: before.map(|before| Number(before as f64)),
                limit: Some(Number(limit as f64)),
                purpose: None,
            },
            signal,
        )
        .await?;
    match response {
        ChatHistoryResponse::Complete(response) => Ok(response),
        ChatHistoryResponse::Unavailable(response) => match response.history_state {
            ChatHistoryState::Degraded {
                error_code,
                retryable,
                message,
            } => {
                let mut error = format!(
                    "transcript history is unavailable ({error_code}, retryable: {})",
                    if retryable { "yes" } else { "no" }
                );
                if let Some(message) = message {
                    error.push_str(": ");
                    error.push_str(&message);
                }
                Err(read_error(error).into())
            }
            ChatHistoryState::Complete => {
                Err(read_error("server returned an invalid transcript page").into())
            }
        },
    }
}

pub(crate) async fn read_chat_window<'a>(
    command: &'a ReadCliCommand,
    client: &GarconClient,
    signal: Option<&CancellationToken>,
) -> Result<CliChatReadResult<'a>, GarconClientError> {
    let chat_id = command.chat_id.as_str();
    let newest = get_complete_history(
        client,
        chat_id,
        command.transcript_view_id.as_deref(),
        None,
        1,
        signal,
    )
    .await?;
    let ordinal = command.anchor_ordinal;
    if ordinal > newest.last_ordinal {
        return Err(argument_error(format!(
            "anchor ordinal {ordinal} exceeds the transcript watermark {}",
            newest.last_ordinal
        ))
        .into());
    }
    let view = Some(newest.transcript_view_id.as_str());
    let is_retained =
        |entry: &TranscriptMessage| match transcript_entry_category_for_message(&entry.message) {
            TranscriptEntryCategory::Conversation => true,
            TranscriptEntryCategory::Optional(category) => {
                command.included_categories.contains(&category)
            }
        };
    let first = get_complete_history(
        client,
        chat_id,
        view,
        Some(ordinal + 1),
        CHAT_MESSAGES_MAX_LIMIT,
        signal,
    )
    .await?;
    let anchor = first
        .messages
        .iter()
        .find(|entry| entry.ordinal.0 == ordinal as f64)
        .cloned()
        .ok_or_else(|| {
            argument_error(format!(
                "no presented transcript message exists at ordinal {ordinal}"
            ))
        })?;
    if !is_retained(&anchor)
        && let TranscriptEntryCategory::Optional(category) =
            transcript_entry_category_for_message(&anchor.message)
    {
        let category = export_category_name(category);
        return Err(argument_error(format!(
            "anchor ordinal {ordinal} is {category}; rerun with --include {category}"
        ))
        .into());
    }
    let mut before = first
        .messages
        .into_iter()
        .filter(|entry| entry.ordinal.0 < ordinal as f64 && is_retained(entry))
        .collect::<Vec<_>>();
    let mut cursor = first.next_before_ordinal;
    while before.len() < command.before_context
        && let Some(before_ordinal) = cursor
    {
        let page = get_complete_history(
            client,
            chat_id,
            view,
            Some(before_ordinal),
            CHAT_MESSAGES_MAX_LIMIT,
            signal,
        )
        .await?;
        let mut earlier = page
            .messages
            .into_iter()
            .filter(is_retained)
            .collect::<Vec<_>>();
        earlier.append(&mut before);
        before = earlier;
        cursor = page.next_before_ordinal;
    }
    before.drain(..before.len().saturating_sub(command.before_context));
    let mut after = Vec::new();
    let mut lower = ordinal + 1;
    while after.len() < command.after_context && lower <= newest.last_ordinal {
        let upper = (newest.last_ordinal + 1).min(lower + CHAT_MESSAGES_MAX_LIMIT);
        let page =
            get_complete_history(client, chat_id, view, Some(upper), upper - lower, signal).await?;
        after.extend(page.messages.into_iter().filter(|entry| {
            entry.ordinal.0 >= lower as f64 && entry.ordinal.0 < upper as f64 && is_retained(entry)
        }));
        lower = upper;
    }
    before.push(anchor);
    before.extend(after.into_iter().take(command.after_context));
    Ok(CliChatReadResult {
        chat_id,
        transcript_view_id: newest.transcript_view_id,
        anchor_ordinal: ordinal,
        before_context: command.before_context,
        after_context: command.after_context,
        included_categories: &command.included_categories,
        messages: before,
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
    Ok(())
}

#[cfg(test)]
mod tests;
