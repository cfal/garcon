use std::io::Write;

use garcon_contract::{
    chat_id::ChatId,
    chat_order_contracts::{SetChatArchivedRequest, SetChatPinnedRequest},
    chat_parent_contracts::SetChatParentRequest,
    chat_tags_contracts::SetChatTagsRequest,
    chat_title_contracts::UpdateChatTitleRequest,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    errors::{CliError, CliErrorPhase, CliExitCode},
    garcon_client::{GarconClient, GarconClientError},
    output::CliOutput,
    terminal_output::terminal_line,
};

#[derive(Debug)]
pub enum ChatMetadataCommand {
    Pin(bool),
    Archive(bool),
    Rename(String),
    SetTags(Vec<String>),
    SetParent(Option<ChatId>),
}

pub async fn run_chat_metadata(
    command: &ChatMetadataCommand,
    chat_id: &ChatId,
    json: bool,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    match command {
        ChatMetadataCommand::Pin(value) => {
            let response = client
                .set_chat_pinned(
                    &SetChatPinnedRequest {
                        chat_id: chat_id.to_string(),
                        is_pinned: *value,
                    },
                    signal,
                )
                .await?;
            write_result(
                output,
                json,
                &response,
                &response.chat_id,
                format!("order group: {}", response.order_group.as_str()),
                response.changed,
            )
        }
        ChatMetadataCommand::Archive(value) => {
            let response = client
                .set_chat_archived(
                    &SetChatArchivedRequest {
                        chat_id: chat_id.to_string(),
                        is_archived: *value,
                    },
                    signal,
                )
                .await?;
            write_result(
                output,
                json,
                &response,
                &response.chat_id,
                format!("order group: {}", response.order_group.as_str()),
                response.changed,
            )
        }
        ChatMetadataCommand::Rename(title) => {
            let response = client
                .update_chat_title(
                    &UpdateChatTitleRequest {
                        chat_id: chat_id.to_string(),
                        title: title.clone(),
                    },
                    signal,
                )
                .await?;
            write_result(
                output,
                json,
                &response,
                &response.chat_id,
                format!("title: {}", response.title),
                response.changed,
            )
        }
        ChatMetadataCommand::SetTags(tags) => {
            let response = client
                .set_chat_tags(
                    &SetChatTagsRequest {
                        chat_id: chat_id.to_string(),
                        tags: tags.clone(),
                    },
                    signal,
                )
                .await?;
            let tags = if response.tags.is_empty() {
                "none".into()
            } else {
                response.tags.join(", ")
            };
            write_result(
                output,
                json,
                &response,
                &response.chat_id,
                format!("tags: {tags}"),
                response.changed,
            )
        }
        ChatMetadataCommand::SetParent(parent) => {
            let response = client
                .set_chat_parent(
                    &SetChatParentRequest {
                        chat_id: chat_id.clone(),
                        parent_chat_id: parent.clone(),
                    },
                    signal,
                )
                .await?;
            let parent = response
                .parent_chat_id
                .as_ref()
                .map_or("none", ChatId::as_str);
            write_result(
                output,
                json,
                &response,
                response.chat_id.as_str(),
                format!("parent chat id: {parent}"),
                response.changed,
            )
        }
    }
}

fn write_result(
    output: &mut CliOutput<impl Write, impl Write>,
    json: bool,
    response: &impl Serialize,
    chat_id: &str,
    detail: String,
    changed: bool,
) -> Result<(), GarconClientError> {
    let text = if json {
        serde_json::to_string_pretty(response).map_err(output_error)?
    } else {
        [
            terminal_line(&format!("chat id: {chat_id}")),
            terminal_line(&detail),
            format!("changed: {}", if changed { "yes" } else { "no" }),
        ]
        .join("\n")
    };
    output.result(&text).map_err(output_error)?;
    Ok(())
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::Submission,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}
