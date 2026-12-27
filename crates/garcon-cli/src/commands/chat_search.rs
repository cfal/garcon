use std::{collections::HashMap, io::Write};

use garcon_contract::{
    chat_search::{
        ChatSearchClauseV1, ChatSearchIndexStatus, ChatSearchPage, ChatSearchQueryV1,
        ChatSearchResult, ChatSearchSnippet, ChatSearchSnippetRole, ChatSearchSort,
        ChatSearchTokenMatch, compile_chat_search_query,
    },
    workspace_reads::{ChatCatalogItem, SearchTranscriptsPage, SearchTranscriptsRequest},
};
use garcon_js::{json, trim};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    args::connection_options::{
        CliConnectionOptions, connection_command_prefix, connection_option_entries,
    },
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{CliOutput, shell_quote::shell_quote, terminal::terminal_line},
};

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename = "search", rename_all = "camelCase")]
pub struct SearchCliCommand {
    #[serde(flatten)]
    pub connection: CliConnectionOptions,
    pub query: String,
    pub filter: String,
    pub sort: ChatSearchSort,
    pub offset: u64,
    pub limit: u64,
    pub snippet_limit: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<garcon_contract::chat_search::ChatSearchRole>,
    pub json: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliChatSearchHit {
    #[serde(flatten)]
    pub result: ChatSearchResult,
    pub chat: Option<ChatCatalogItem>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliChatSearchResult<'a> {
    pub query: String,
    pub filter: &'a str,
    pub sort: ChatSearchSort,
    pub interpreted_query: ChatSearchQueryV1,
    pub candidate_chat_count: usize,
    pub page: ChatSearchPage,
    pub index: ChatSearchIndexStatus,
    pub removed_stale_result_count: u64,
    pub results: Vec<CliChatSearchHit>,
}

fn build_chat_search_result(
    command: &SearchCliCommand,
    response: SearchTranscriptsPage,
) -> CliChatSearchResult<'_> {
    let mut metadata: HashMap<_, _> = response
        .metadata
        .into_iter()
        .map(|chat| (chat.chat_id.to_string(), chat))
        .collect();
    let search = response.search;
    CliChatSearchResult {
        query: search.query,
        filter: &command.filter,
        sort: command.sort,
        interpreted_query: compile_chat_search_query(&command.query, None),
        candidate_chat_count: response.candidate_chat_count,
        page: search.page,
        index: search.index,
        removed_stale_result_count: search.removed_stale_result_count,
        results: search
            .results
            .into_iter()
            .map(|result| CliChatSearchHit {
                chat: metadata.remove(&result.chat_id),
                result,
            })
            .collect(),
    }
}

pub(crate) fn format_chat_search_result(
    result: &CliChatSearchResult<'_>,
    as_json: bool,
    connection: &CliConnectionOptions,
) -> Result<String, serde_json::Error> {
    if as_json {
        return serde_json::to_string_pretty(result);
    }
    let missing = "[metadata unavailable]";
    let mut lines = vec![
        format!("query: {}", result.query),
        format!(
            "interpreted as: {}",
            format_interpreted_query(&result.interpreted_query)
        ),
        format!("candidates: {}", result.candidate_chat_count),
        format!("matches: {}", result.page.total),
    ];
    for hit in &result.results {
        let chat = hit.chat.as_ref();
        let row = &hit.result;
        lines.extend([
            String::new(),
            format!("chat id: {}", row.chat_id),
            format!(
                "executor: {}",
                chat.map_or(missing, |chat| chat.executor_id.as_str())
            ),
            format!(
                "title: {}",
                chat.map_or(missing, |chat| chat.title.as_str())
            ),
            format!(
                "project path: {}",
                chat.map_or(missing, |chat| chat.project_path.as_str())
            ),
            format!(
                "agent: {}",
                chat.map_or(missing, |chat| chat.agent_id.as_str())
            ),
            format!(
                "chat activity: {}",
                chat.and_then(|chat| chat
                    .last_activity_at
                    .as_deref()
                    .or(chat.created_at.as_deref()))
                    .unwrap_or("unknown")
            ),
            format!("matched rows (sampled): {}", row.matched_message_count),
        ]);
        for snippet in &row.snippets {
            let text = snippet
                .text
                .split(|ch: char| trim(ch.encode_utf8(&mut [0; 4])).is_empty())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            lines.push(format!(
                "  [{}] {} {} {text}",
                snippet.ordinal,
                role_text(&snippet.role),
                snippet.timestamp.as_deref().unwrap_or("unknown")
            ));
        }
        if let Some(anchor) = row.snippets.first() {
            let tokens = search_read_tokens(connection, row, anchor);
            let read = std::iter::once("garcon-cli".into())
                .chain(
                    tokens
                        .into_iter()
                        .map(|(value, syntax)| if syntax { value } else { shell_quote(&value) }),
                )
                .collect::<Vec<_>>()
                .join(" ");
            lines.push(format!("  read: {read}"));
        }
    }
    Ok(lines
        .iter()
        .map(|line| terminal_line(line))
        .collect::<Vec<_>>()
        .join("\n"))
}

pub(crate) fn search_diagnostics(result: &CliChatSearchResult<'_>) -> Vec<String> {
    let index = &result.index;
    let mut diagnostics = Vec::new();
    if index.pending_chat_count > 0 {
        diagnostics.push(format!(
            "search coverage: {} candidate chats have pending rows; recent messages may be missing",
            index.pending_chat_count
        ));
    }
    if index.failed_chat_count > 0 {
        diagnostics.push(format!(
            "search coverage: {} candidate chats failed indexing",
            index.failed_chat_count
        ));
    }
    for failure in &index.failed_chats {
        let frontier = failure
            .indexed_through_ordinal
            .map_or_else(String::new, |ordinal| {
                let target = failure
                    .target_through_ordinal
                    .map_or_else(|| "null".into(), |value| value.to_string());
                format!("; indexed through {ordinal} of {target}")
            });
        diagnostics.push(format!(
            "search failure: chat {}; {}; {}; recovery {}{frontier}",
            failure.chat_id,
            serialized_label(&failure.stage),
            failure.error_code,
            serialized_label(&failure.recovery)
        ));
    }
    if index.failed_chats_omitted_count > 0 {
        diagnostics.push(format!(
            "search failure: {} additional failed chats omitted from bounded details",
            index.failed_chats_omitted_count
        ));
    }
    for (count, state) in [
        (index.unindexed_chat_count, "not indexed"),
        (index.unsupported_chat_count, "unsupported"),
    ] {
        if count > 0 {
            diagnostics.push(format!(
                "search coverage: {count} candidate chats are {state}"
            ));
        }
    }
    if index.results_truncated {
        diagnostics.push("search coverage: only the newest matches were checked or only some snippets are missing; a missing hit proves nothing and the total is a lower bound; use a rarer word or search single chats".into());
    }
    if result.page.has_more {
        let next = result
            .page
            .next_offset
            .map_or_else(|| "null".into(), |value| value.to_string());
        diagnostics.push(format!(
            "search page: more matches are available at --offset {next}"
        ));
    }
    let removed = result.removed_stale_result_count;
    if removed > 0 {
        let plural = if removed == 1 { "" } else { "s" };
        diagnostics.push(format!("search page: {removed} stale result{plural} removed after paging; rerun the search because transcript views changed"));
    }
    let total = result.page.total;
    let offset = result.page.offset;
    if result.results.is_empty() && total > 0 {
        if offset >= total {
            diagnostics.push(format!("search page: --offset {offset} is beyond {total} matching chats; retry with a lower offset"));
        } else if removed == 0 {
            diagnostics.push(format!("search page: no current results were returned despite {total} matching chats; rerun search because transcript views may have changed"));
        }
    } else if total == 0 && diagnostics.is_empty() {
        diagnostics.push("search complete: no matching indexed transcript content".into());
    }
    diagnostics
}

pub(crate) async fn run_chat_search(
    command: &SearchCliCommand,
    client: &GarconClient,
    output: &mut CliOutput<impl Write, impl Write>,
    signal: Option<&CancellationToken>,
) -> Result<(), GarconClientError> {
    let request = SearchTranscriptsRequest {
        role: command.role,
        query: command.query.clone(),
        filter: Some(command.filter.clone()),
        sort: command.sort,
        offset: command.offset,
        limit: u32::try_from(command.limit).map_err(|_| argument_error("invalid search limit"))?,
        snippet_limit: u32::try_from(command.snippet_limit)
            .map_err(|_| argument_error("invalid snippet limit"))?,
    };
    let response = client.search_transcripts(&request, signal).await.map_err(|error| {
        let GarconClientError::Http(http) = &error else { return error; };
        let (message, code) = match http.error_code.as_deref() {
            Some("TRANSCRIPT_SEARCH_DISABLED") => {
                let mut parts = connection_command_prefix(&command.connection);
                parts.extend(["transcript-search".into(), "enable".into()]);
                (format!("transcript search is disabled; run `{}`", parts.join(" ")), CliExitCode::InvalidArguments)
            }
            Some("SEARCH_TIMEOUT") => (
                "transcript search timed out before coverage could be reported; rerun the search, use a rarer word or phrase, or search single chats".into(),
                CliExitCode::ConnectionFailure,
            ),
            Some("VALIDATION_FAILED") if http.response_error.as_deref().is_some_and(|message| message.starts_with("invalid chat filter token:") || message.starts_with("chat filter selected ")) => {
                return argument_error(http.response_error.clone().unwrap_or_else(|| http.diagnostic.message.clone())).with_cause(error).into();
            }
            _ => return error,
        };
        CliError::new(CliErrorPhase::ChatSearch, message, code).with_cause(error).into()
    })?;
    let result = build_chat_search_result(command, response);
    let text = format_chat_search_result(&result, command.json, &command.connection)
        .map_err(output_error)?;
    output.result(&text).map_err(output_error)?;
    for diagnostic in search_diagnostics(&result) {
        output.diagnostic(&diagnostic).map_err(output_error)?;
    }
    Ok(())
}

fn search_read_tokens(
    connection: &CliConnectionOptions,
    hit: &ChatSearchResult,
    anchor: &ChatSearchSnippet,
) -> Vec<(String, bool)> {
    let syntax = |part: &str| (part.to_owned(), true);
    let data = |part: &str| (part.to_owned(), false);
    let mut parts = connection_option_entries(connection)
        .into_iter()
        .flat_map(|(flag, value)| [syntax(flag), data(value)])
        .collect::<Vec<_>>();
    parts.extend([
        syntax("read"),
        data(&hit.chat_id),
        data(&anchor.ordinal.to_string()),
        syntax("--transcript-view-id"),
        data(&hit.transcript_view_id),
    ]);
    let include = match &anchor.role {
        ChatSearchSnippetRole::Assistant => Some("reasoning"),
        ChatSearchSnippetRole::Tool => Some("tools,permissions"),
        ChatSearchSnippetRole::System => Some("handoffs"),
        ChatSearchSnippetRole::User | ChatSearchSnippetRole::CoercedArray(_) => None,
    };
    if let Some(include) = include {
        parts.extend([syntax("--include"), data(include)]);
    }
    parts
}

fn role_text(role: &ChatSearchSnippetRole) -> &'static str {
    match role {
        ChatSearchSnippetRole::Assistant => "assistant",
        ChatSearchSnippetRole::Tool => "tool",
        ChatSearchSnippetRole::System => "system",
        ChatSearchSnippetRole::User => "user",
        ChatSearchSnippetRole::CoercedArray([inner]) => role_text(inner),
    }
}

fn serialized_label(value: &impl Serialize) -> String {
    let Ok(mut value) = serde_json::to_value(value) else {
        return String::new();
    };
    while let serde_json::Value::Array(items) = &mut value {
        let Some(item) = items.pop() else {
            return String::new();
        };
        value = item;
    }
    value.as_str().unwrap_or_default().into()
}

fn format_interpreted_query(query: &ChatSearchQueryV1) -> String {
    let part = |clause: &ChatSearchClauseV1| {
        if let ChatSearchClauseV1::Literal { text, .. } = clause {
            return format!("literal({})", json::stringify(&serde_json::json!(text)));
        }
        let tokens = clause
            .tokens()
            .iter()
            .map(|token| match token.match_kind {
                ChatSearchTokenMatch::Exact => token.normalized.clone(),
                ChatSearchTokenMatch::Prefix => format!(
                    "prefix({})",
                    json::stringify(&serde_json::json!(token.normalized))
                ),
            })
            .collect::<Vec<_>>();
        if matches!(clause, ChatSearchClauseV1::Phrase { .. }) {
            format!("\"{}\"", tokens.join(" "))
        } else {
            tokens.join(" & ")
        }
    };
    let value = query
        .clauses
        .iter()
        .map(part)
        .collect::<Vec<_>>()
        .join(" AND ");
    if value.is_empty() {
        "[no searchable words]".into()
    } else {
        value
    }
}

fn output_error(error: impl std::error::Error + 'static) -> CliError {
    CliError::new(
        CliErrorPhase::ChatSearch,
        error.to_string(),
        CliExitCode::ConnectionFailure,
    )
    .with_cause(error)
}

#[cfg(test)]
mod single_request_tests {
    use garcon_contract::cli_runtime_paths::RuntimeSelection;
    use serde_json::{Value, json};

    use crate::client::fake_runtime::{FakeRuntime, INSTANCE_ID, Reply};

    use super::*;

    #[tokio::test]
    async fn requests_one_filtered_search_page_after_discovery() {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let command = SearchCliCommand {
            role: None,
            connection: CliConnectionOptions {
                config_dir: "/synthetic".into(),
                runtime: RuntimeSelection::Controller,
            },
            query: "fixture".into(),
            filter: "agent:shell".into(),
            sort: ChatSearchSort::Created,
            offset: 0,
            limit: 2,
            snippet_limit: 1,
            json: true,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut output = CliOutput::new(&mut stdout, &mut stderr, false);
        let (result, requests) = runtime
            .serve(
                [Reply::ok(json!({
                    "candidateChatCount":1, "metadata":[],
                    "search":{
                        "query":"fixture", "mode":"page", "snippetLimit":1, "results":[],
                        "page":{"offset":0,"limit":2,"total":0,"hasMore":false,"nextOffset":null},
                        "index":{
                            "indexedChatCount":0,"pendingChatCount":1,"failedChatCount":0,
                            "unindexedChatCount":0,"unsupportedChatCount":0,"resultsTruncated":false,
                            "failedChats":[], "failedChatsOmittedCount":0,
                        },
                        "removedStaleResultCount":0,
                    }
                }))],
                run_chat_search(&command, &client, &mut output, None),
            )
            .await;
        result.unwrap();
        let [request] = requests.as_slice() else {
            panic!("expected one filtered search request")
        };
        assert_eq!(request.target, "/api/v1/chats/search-page");
        assert_eq!(request.method, http::Method::POST);
        assert_eq!(request.instance.as_deref(), Some(INSTANCE_ID));
        assert_eq!(
            request.body,
            json!({
                "filter":"agent:shell","query":"fixture","sort":"created","offset":0,"limit":2,"snippetLimit":1,
            })
        );
        let report: Value = garcon_js::json::from_slice(&stdout).unwrap();
        assert_eq!(report["candidateChatCount"], 1);
        assert_eq!(report["index"]["pendingChatCount"], 1);
        assert!(
            String::from_utf8(stderr)
                .unwrap()
                .contains("recent messages may be missing")
        );
    }
}
