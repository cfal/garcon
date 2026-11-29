use std::io::Write;

use garcon_contract::{
    chat_filter_query::{
        ChatFilterLineage, ChatFilterSpec, ChatFilterTarget, matches_chat_filter,
        parse_chat_filter_query,
    },
    chat_list::{ChatListEntry, ChatListResponse},
    chat_order_sort::{ChatOrderTimestamps, chat_activity_time_ms},
    chat_parentage::ChatLineage,
    executors::effective_executor_id,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    connection_options::CliConnectionOptions,
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    garcon_client::{GarconClient, GarconClientError},
    output::CliOutput,
    text_table::format_text_table,
};

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "chats", rename_all = "camelCase")]
pub struct ChatsCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub filter: String,
    pub limit: u64,
    pub offset: u64,
    pub json: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliChatSummary<'a> {
    pub chat_id: &'a str,
    pub executor_id: String,
    pub parent_chat_id: Option<&'a str>,
    pub lineage: &'a Option<ChatLineage>,
    pub title: &'a str,
    pub project_path: &'a str,
    pub agent_id: &'a str,
    pub model: Option<&'a str>,
    pub provider_id: Option<&'a str>,
    pub endpoint_id: Option<&'a str>,
    pub tags: &'a [String],
    pub created_at: Option<&'a str>,
    pub last_activity_at: Option<&'a str>,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub is_processing: bool,
    pub is_unread: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliChatPage {
    pub offset: u64,
    pub limit: u64,
    pub total: u64,
    pub has_more: bool,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct CliChatCatalogResult<'a> {
    pub filter: &'a str,
    pub page: CliChatPage,
    pub chats: Vec<CliChatSummary<'a>>,
}

pub fn parse_cli_chat_filter(filter: &str) -> Result<ChatFilterSpec, CliError> {
    let parsed = parse_chat_filter_query(filter);
    if let Some(token) = parsed.invalid_tokens.first() {
        return Err(argument_error(format!(
            "invalid chat filter token: {token}"
        )));
    }
    Ok(parsed.spec)
}

fn target(chat: &ChatListEntry) -> ChatFilterTarget {
    ChatFilterTarget {
        id: chat.id.as_str().into(),
        parent_chat_id: chat.parent_chat_id.as_ref().map(|id| id.as_str().into()),
        lineage: chat.lineage.as_ref().map(|lineage| ChatFilterLineage {
            source_chat_id: lineage.source_chat_id.as_str().into(),
        }),
        title: chat.title.clone(),
        project_path: chat.project_path.clone(),
        agent_id: chat.agent_id.clone(),
        model: chat.model.clone(),
        tags: chat.tags.clone(),
        is_processing: chat.is_processing,
        is_unread: chat.is_unread,
        is_pinned: chat.is_pinned,
        is_archived: chat.is_archived,
        created_at: chat.activity.created_at.clone(),
        last_activity_at: chat.activity.last_activity_at.clone(),
        first_message: chat.preview.first_message.clone(),
        last_message: Some(chat.preview.last_message.clone()),
    }
}

pub fn filter_and_sort_chats<'a>(
    chats: &'a [ChatListEntry],
    filter: &ChatFilterSpec,
) -> Vec<&'a ChatListEntry> {
    let mut matches = chats
        .iter()
        .filter(|chat| matches_chat_filter(&target(chat), filter))
        .map(|chat| {
            let time = chat_activity_time_ms(&ChatOrderTimestamps {
                id: chat.id.as_str().into(),
                created_at: chat.activity.created_at.clone(),
                last_activity_at: chat.activity.last_activity_at.clone(),
            });
            (time, chat)
        })
        .collect::<Vec<_>>();
    matches.sort_by(|(left, chat), (right, other)| {
        right.cmp(left).then_with(|| chat.id.cmp(&other.id))
    });
    matches.into_iter().map(|(_, chat)| chat).collect()
}

pub fn project_cli_chat(chat: &ChatListEntry) -> CliChatSummary<'_> {
    CliChatSummary {
        chat_id: chat.id.as_str(),
        executor_id: effective_executor_id(chat.executor_id.as_deref()),
        parent_chat_id: chat.parent_chat_id.as_ref().map(|id| id.as_str()),
        lineage: &chat.lineage,
        title: &chat.title,
        project_path: &chat.project_path,
        agent_id: &chat.agent_id,
        model: chat.model.as_deref(),
        provider_id: chat.api_provider_id.as_deref(),
        endpoint_id: chat.model_endpoint_id.as_deref(),
        tags: &chat.tags,
        created_at: chat.activity.created_at.as_deref(),
        last_activity_at: chat.activity.last_activity_at.as_deref(),
        is_pinned: chat.is_pinned,
        is_archived: chat.is_archived,
        is_processing: chat.is_processing,
        is_unread: chat.is_unread,
    }
}

pub fn build_chat_catalog_result<'a>(
    command: &'a ChatsCliCommand,
    response: &'a ChatListResponse,
) -> Result<CliChatCatalogResult<'a>, CliError> {
    let matches =
        filter_and_sort_chats(&response.sessions, &parse_cli_chat_filter(&command.filter)?);
    let total = matches.len() as u64;
    let chats = matches
        .into_iter()
        .skip(usize::try_from(command.offset).unwrap_or(usize::MAX))
        .take(usize::try_from(command.limit).unwrap_or(usize::MAX))
        .map(project_cli_chat)
        .collect::<Vec<_>>();
    let next_offset = command.offset + chats.len() as u64;
    let has_more = next_offset < total;
    Ok(CliChatCatalogResult {
        filter: &command.filter,
        page: CliChatPage {
            offset: command.offset,
            limit: command.limit,
            total,
            has_more,
            next_offset: has_more.then_some(next_offset),
        },
        chats,
    })
}

pub fn format_chat_catalog_result(
    result: &CliChatCatalogResult<'_>,
    json: bool,
) -> Result<String, serde_json::Error> {
    if json {
        return serde_json::to_string_pretty(result);
    }
    let headers = ["ACTIVITY", "CHAT", "EXECUTOR", "AGENT", "PROJECT", "TITLE"].map(str::to_owned);
    let rows = result
        .chats
        .iter()
        .map(|chat| {
            vec![
                chat.last_activity_at
                    .or(chat.created_at)
                    .unwrap_or_default()
                    .into(),
                chat.chat_id.into(),
                chat.executor_id.clone(),
                chat.agent_id.into(),
                chat.project_path.into(),
                chat.title.into(),
            ]
        })
        .collect::<Vec<_>>();
    let table = format_text_table(&headers, &rows);
    if rows.is_empty() {
        return Ok(format!("{table}\n\nshowing 0 of {}", result.page.total));
    }
    Ok(format!(
        "{table}\n\nshowing {}-{} of {}",
        result.page.offset + 1,
        result.page.offset + rows.len() as u64,
        result.page.total
    ))
}

pub async fn run_chat_catalog(
    command: &ChatsCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let response = client.list_chats(signal).await?;
    let result = build_chat_catalog_result(command, &response)?;
    let diagnostic = |message| {
        CliError::new(
            CliErrorPhase::ChatDiscovery,
            message,
            CliExitCode::ConnectionFailure,
        )
    };
    let text = format_chat_catalog_result(&result, command.json)
        .map_err(|error| diagnostic(error.to_string()).with_cause(error))?;
    output
        .result(&text)
        .map_err(|error| diagnostic(error.to_string()).with_cause(error))?;
    Ok(())
}
