use std::io::Write;

use garcon_contract::workspace_reads::{
    ChatCatalogItem, ChatCatalogPage, ChatPage, ListChatsRequest,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    args::connection_options::CliConnectionOptions,
    client::{GarconClient, GarconClientError},
    errors::{CliError, CliErrorPhase, CliExitCode, argument_error},
    output::{CliOutput, text_table::format_text_table},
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
pub struct CliChatCatalogResult<'a> {
    pub filter: &'a str,
    #[serde(serialize_with = "serialize_page")]
    pub page: ChatPage,
    pub chats: Vec<ChatCatalogItem>,
}

fn serialize_page<S: serde::Serializer>(page: &ChatPage, serializer: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeStruct;
    let mut fields = serializer.serialize_struct("ChatPage", 5)?;
    fields.serialize_field("offset", &page.offset)?;
    fields.serialize_field("limit", &page.limit)?;
    fields.serialize_field("total", &page.total)?;
    fields.serialize_field("hasMore", &page.has_more)?;
    fields.serialize_field("nextOffset", &page.next_offset)?;
    fields.end()
}

pub fn catalog_result(filter: &str, catalog: ChatCatalogPage) -> CliChatCatalogResult<'_> {
    CliChatCatalogResult {
        filter,
        page: catalog.page,
        chats: catalog.chats,
    }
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
                    .as_deref()
                    .or(chat.created_at.as_deref())
                    .unwrap_or_default()
                    .into(),
                chat.chat_id.to_string(),
                chat.executor_id.clone(),
                chat.agent_id.clone(),
                chat.project_path.clone(),
                chat.title.clone(),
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
    let request = ListChatsRequest {
        filter: Some(command.filter.clone()),
        limit: u32::try_from(command.limit)
            .map_err(|_| argument_error("invalid chat catalog limit"))?,
        offset: command.offset,
    };
    let response = client
        .chat_catalog(&request, signal)
        .await
        .map_err(|error| {
            let GarconClientError::Http(http) = &error else {
                return error;
            };
            if http.error_code.as_deref() == Some("VALIDATION_FAILED") {
                argument_error(
                    http.response_error
                        .clone()
                        .unwrap_or_else(|| http.diagnostic.message.clone()),
                )
                .with_cause(error)
                .into()
            } else {
                error
            }
        })?;
    let result = catalog_result(&command.filter, response);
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

#[cfg(test)]
mod tests {
    use garcon_contract::cli_runtime_paths::RuntimeSelection;
    use serde_json::{Value, json};

    use crate::client::fake_runtime::{FakeRuntime, INSTANCE_ID, Reply};

    use super::*;

    #[tokio::test]
    async fn requests_one_catalog_page_after_discovery() {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let command = ChatsCliCommand {
            connection: CliConnectionOptions {
                config_dir: "/synthetic".into(),
                runtime: RuntimeSelection::Controller,
            },
            filter: "agent:shell".into(),
            limit: 1,
            offset: 2,
            json: true,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut output = CliOutput::new(&mut stdout, &mut stderr, false);
        let (result, requests) = runtime
            .serve(
                [Reply::ok(json!({
                    "page":{"offset":2,"limit":1,"total":2,"hasMore":false}, "chats":[],
                }))],
                run_chat_catalog(&command, &client, &mut output, None),
            )
            .await;
        result.unwrap();
        let [request] = requests.as_slice() else {
            panic!("expected one catalog request")
        };
        assert_eq!(request.target, "/api/v1/chats/catalog");
        assert_eq!(request.method, http::Method::POST);
        assert_eq!(request.instance.as_deref(), Some(INSTANCE_ID));
        assert_eq!(
            request.body,
            json!({"filter":"agent:shell","limit":1,"offset":2})
        );
        let page: Value = garcon_js::json::from_slice(&stdout).unwrap();
        assert_eq!(page["page"]["nextOffset"], Value::Null);
        assert!(stderr.is_empty());
    }
}
