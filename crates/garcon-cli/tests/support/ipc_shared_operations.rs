use std::{error::Error, io, path::Path};

use bytes::Bytes;
use garcon_cli::client::{
    GarconClient, GarconClientError,
    discovery::{RuntimeDiscoveryOptions, discover_runtime},
};
use garcon_contract::{
    chat_command_contracts::{
        AgentRunCommandRequest, AgentStopCommandRequest, ForkChatCommandRequest,
    },
    chat_export_contracts::TranscriptExportFormat,
    cli_runtime_paths::RuntimeSelection,
    server_runtime::CLI_SERVER_INSTANCE_HEADER,
    ticket_commands::parse_http_ticket_mutation_request,
};
use garcon_ipc::{Endpoint, Generation, RuntimeKind};
use garcon_js::json::{from_slice, from_str};
use http::{Method, Request, header};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::task::AbortOnDropHandle;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) async fn invoke(
    config: &str,
    runtime: RuntimeSelection,
    kind: RuntimeKind,
    operation: &str,
    input: &str,
) -> Result<()> {
    let raw_operation = match operation {
        "browser-list" => Some((Method::GET, "/api/v1/browser/tabs")),
        "raw-run" => Some((Method::POST, "/api/v1/chats/run")),
        "steer" => Some((Method::POST, "/api/v1/chats/steer")),
        "stale-schedule-delete" => Some((Method::DELETE, "/api/v1/scheduled-prompts")),
        "malformed-ticket" => Some((Method::POST, "/api/v1/tickets/mutate")),
        "invalid-executor-create" => Some((Method::POST, "/api/v1/executors")),
        "raw-fork" => Some((Method::POST, "/api/v1/chats/fork")),
        "raw-fork-run" => Some((Method::POST, "/api/v1/chats/fork-run")),
        "unlisted-password-change" => Some((Method::PATCH, "/api/v1/auth/password")),
        "unlisted-effective-generation" => Some((Method::GET, "/api/v1/app/generation/effective")),
        "retired-chat-list" => Some((Method::GET, "/api/v1/chats")),
        "retired-chat-messages" => Some((
            Method::GET,
            "/api/v1/chats/messages?chatId=1000000000000001&limit=1",
        )),
        _ => None,
    };
    let value = if let Some((method, path)) = raw_operation {
        let (path, input) = if operation == "browser-list" {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct BrowserListQuery {
                executor_id: String,
            }
            let query: BrowserListQuery = from_str(input)?;
            let encoded = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("executorId", &query.executor_id)
                .finish();
            (
                format!("{path}?{encoded}"),
                RawBody {
                    instance: None,
                    body: String::new(),
                },
            )
        } else {
            (path.to_owned(), from_str::<RawBody>(input)?)
        };
        let endpoint = Endpoint::resolve(Path::new(config), kind).await?;
        let generation = endpoint.connect(None).await?.generation;
        let instance = match (operation, input.instance) {
            ("steer", Some(instance)) => instance,
            (_, instance) => {
                let client = discover_client(config, runtime).await?;
                instance.unwrap_or_else(|| client.server_instance_id().to_owned())
            }
        };
        raw_request(&endpoint, generation, method, &path, &instance, input.body).await?
    } else {
        let client = discover_client(config, runtime).await?;
        shipped_operation(&client, operation, input).await?
    };
    super::report(value)?;
    Ok(())
}

async fn discover_client(config: &str, runtime: RuntimeSelection) -> Result<GarconClient> {
    let discovered = discover_runtime(RuntimeDiscoveryOptions {
        config_dir: config,
        runtime,
        signal: None,
    })
    .await?;
    Ok(GarconClient::new(discovered.connection))
}

fn response(value: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

async fn shipped_operation(client: &GarconClient, operation: &str, input: &str) -> Result<Value> {
    match operation {
        "handoff" => {
            let request: AgentRunCommandRequest = from_str(input)?;
            response(client.run_chat(&request, None).await?)
        }
        "export" => {
            let chat_id: String = from_str(input)?;
            response(
                client
                    .get_transcript_export(&chat_id, TranscriptExportFormat::Markdown, &[], None)
                    .await?,
            )
        }
        "receipt" => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Receipt {
                chat_id: String,
                turn_id: String,
            }
            let receipt: Receipt = from_str(input)?;
            response(
                client
                    .get_turn_receipt(&receipt.chat_id, &receipt.turn_id, None)
                    .await?,
            )
        }
        "stop" => {
            let request: AgentStopCommandRequest = from_str(input)?;
            response(client.stop_chat(&request, None).await?)
        }
        "fork" => {
            let request: ForkChatCommandRequest = from_str(input)?;
            response(client.fork_chat(&request, None).await?)
        }
        "ticket-bootstrap" => response(client.get_ticket_bootstrap(None).await?),
        "ticket-mutate" => {
            let request = parse_http_ticket_mutation_request(&from_str(input)?)?;
            response(client.mutate_ticket(&request, None).await?)
        }
        _ => Err(io::Error::other("unknown shared-test probe operation").into()),
    }
}

pub(super) async fn create_stale_executor(
    client: &GarconClient,
) -> std::result::Result<(), GarconClientError> {
    let request =
        serde_json::from_value(json!({ "label": "Stale", "direction": "executor-connects" }))
            .expect("valid test executor definition");
    client.create_executor(&request, None).await.map(|_| ())
}

#[derive(Deserialize)]
struct RawBody {
    instance: Option<String>,
    body: String,
}

async fn raw_request(
    endpoint: &Endpoint,
    generation: Generation,
    method: Method,
    path: &str,
    instance: &str,
    body: String,
) -> Result<Value> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONNECTION, "close")
        .header(header::CONTENT_TYPE, "application/json")
        .header(CLI_SERVER_INSTANCE_HEADER, instance)
        .body(Full::new(Bytes::from(body)))?;
    let connected = endpoint.connect(Some(generation)).await?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(connected.stream)).await?;
    let _driver = AbortOnDropHandle::new(tokio::spawn(connection));
    let reply = sender.send_request(request).await?;
    let status = reply.status().as_u16();
    let body = reply.into_body().collect().await?.to_bytes();
    Ok(json!({
        "status": status,
        "body": if body.is_empty() { Value::Null } else { from_slice::<Value>(&body)? },
    }))
}
