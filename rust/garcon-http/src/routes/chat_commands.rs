//! Ports the controller's chat command and Clear HTTP boundaries.

use std::{error::Error, rc::Rc};

use bytes::Bytes;
use garcon_base::{
    domain_error::DomainError,
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_clear::parse_clear_chat_request,
    chat_command_contracts::{
        PartialChatRelationships, parse_agent_run_command_request,
        parse_queue_entry_create_command_request, parse_queue_entry_delete_command_request,
        parse_queue_entry_move_command_request, parse_queue_entry_replace_command_request,
        parse_queue_mutation_request, parse_queue_resume_request,
    },
    error_codes::ErrorCode,
};
use garcon_execution::{
    command_validation_error::CommandValidationError,
    control_projection::ClientChatExecutionControlState,
    control_state::{StoredChatExecutionControlState, to_client_chat_execution_control_state},
    queue_commands::{QueueAction, QueueCommands},
    session_commands::{CommandExecutionControlError, SessionCommands},
    types::{ChatExecutionQueries, QueueEntryMutationError, QueuePauseChangedError},
};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_ledger::clear::TranscriptClearService;
use http::{HeaderValue, Method, Request, StatusCode, header::LOCATION};
use hyper::body::Body;
use serde::Serialize;
use serde_json::Value;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult, UnportedRequest},
    json_route::json_response,
};

mod attachments;
mod fork_handoff;
mod steer;
use attachments::validate_attachments;
pub use fork_handoff::{ForkHandoffRoutes, create_fork_handoff_routes};
pub use steer::create_chat_steer_routes;

pub fn create_chat_queue_routes(
    registry: Rc<ChatRegistry>,
    queries: Rc<dyn ChatExecutionQueries>,
    commands: Rc<QueueCommands>,
) -> RouteMap<Route> {
    let read = Route::new(Default::default(), move |_, url, _| {
        let registry = registry.clone();
        let queries = queries.clone();
        async move { read_queue(&registry, queries.as_ref(), &url).await }
    });
    let write = |command| {
        let commands = commands.clone();
        Route::new(Default::default(), move |request, _, _| {
            let commands = commands.clone();
            async move {
                let body = read_body(request).await?;
                match write_queue(&commands, command, &body).await {
                    Ok(reply) => Ok(reply),
                    Err(error) => queue_error(error.as_ref()),
                }
            }
        })
    };
    RouteMap::from([
        ("/api/v1/chats/queue".into(), [(Method::GET, read)].into()),
        (
            "/api/v1/chats/queue/entries".into(),
            [
                (Method::POST, write(QueueCommand::Create)),
                (Method::PUT, write(QueueCommand::Replace)),
                (Method::DELETE, write(QueueCommand::Delete)),
            ]
            .into(),
        ),
        (
            "/api/v1/chats/queue/entries/move".into(),
            [(Method::PUT, write(QueueCommand::Move))].into(),
        ),
        (
            "/api/v1/chats/queue/clear".into(),
            [(Method::POST, write(QueueCommand::Clear))].into(),
        ),
        (
            "/api/v1/chats/queue/pause".into(),
            [(Method::POST, write(QueueCommand::Pause))].into(),
        ),
        (
            "/api/v1/chats/queue/resume".into(),
            [(Method::POST, write(QueueCommand::Resume))].into(),
        ),
    ])
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueReadResponse<'a> {
    success: bool,
    chat_id: &'a str,
    control: ClientChatExecutionControlState,
}

async fn read_queue(
    registry: &ChatRegistry,
    queries: &dyn ChatExecutionQueries,
    url: &Url,
) -> RouteResult {
    let chat_id = url
        .query_pairs()
        .find_map(|(key, value)| (key == "chatId").then_some(value));
    let Some(chat_id) = chat_id.as_deref().filter(|chat_id| !chat_id.is_empty()) else {
        return Ok(json_error(
            "chatId query parameter is required",
            400.0,
            None,
            None,
            None,
        )?
        .map(Some));
    };
    if !registry.has_chat(chat_id) {
        return Ok(json_error(
            "Session not found",
            404.0,
            Some("SESSION_NOT_FOUND"),
            None,
            None,
        )?
        .map(Some));
    }
    let control = queries.read_chat_execution_control(chat_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &QueueReadResponse {
            success: true,
            chat_id,
            control: to_client_chat_execution_control_state(&control),
        },
    )?)
}

#[derive(Clone, Copy)]
enum QueueCommand {
    Create,
    Replace,
    Delete,
    Move,
    Clear,
    Pause,
    Resume,
}

async fn write_queue(
    commands: &Rc<QueueCommands>,
    command: QueueCommand,
    body: &Value,
) -> RouteResult {
    use QueueCommand::*;
    match command {
        Create => {
            let mut input = parse_queue_entry_create_command_request(body).map_err(validation)?;
            validate_attachments(&mut input.images)?;
            Ok(json_response(
                StatusCode::ACCEPTED,
                &commands.create(input).await?,
            )?)
        }
        Replace => {
            let input = parse_queue_entry_replace_command_request(body).map_err(validation)?;
            Ok(json_response(
                StatusCode::OK,
                &commands.replace(input).await?,
            )?)
        }
        Delete => {
            let input = parse_queue_entry_delete_command_request(body).map_err(validation)?;
            Ok(json_response(
                StatusCode::OK,
                &commands.delete(input).await?,
            )?)
        }
        Move => {
            let input = parse_queue_entry_move_command_request(body).map_err(validation)?;
            Ok(json_response(
                StatusCode::OK,
                &commands.move_entry(input).await?,
            )?)
        }
        Clear | Pause => {
            let input = parse_queue_mutation_request(body).map_err(validation)?;
            let action = if matches!(command, Clear) {
                QueueAction::Clear
            } else {
                QueueAction::Pause
            };
            Ok(json_response(
                StatusCode::OK,
                &commands.mutate(input.chat_id, action).await?,
            )?)
        }
        Resume => {
            let input = parse_queue_resume_request(body).map_err(validation)?;
            Ok(json_response(
                StatusCode::OK,
                &commands
                    .mutate(
                        input.chat_id,
                        QueueAction::Resume {
                            pause_id: input.pause_id,
                        },
                    )
                    .await?,
            )?)
        }
    }
}

pub fn create_chat_run_routes(
    registry: Rc<ChatRegistry>,
    commands: Rc<SessionCommands>,
) -> RouteMap<Route> {
    let post = Route::new(Default::default(), move |request, mut url, _| {
        let registry = registry.clone();
        let commands = commands.clone();
        async move {
            // Routing stripped the mount prefix, but Location is relative to the browser request.
            url.set_path(request.uri().path());
            let body = read_body(request).await?;
            match run_chat(&registry, &commands, &url, &body).await {
                Ok(reply) => Ok(reply),
                Err(error) if error.is::<UnportedRequest>() => Err(error),
                Err(error) => command_error_with_control(error.as_ref()),
            }
        }
    });
    RouteMap::from([("/api/v1/chats/run".into(), [(Method::POST, post)].into())])
}

async fn run_chat(
    registry: &ChatRegistry,
    commands: &Rc<SessionCommands>,
    url: &Url,
    body: &Value,
) -> RouteResult {
    let mut input = parse_agent_run_command_request(body).map_err(validation)?;
    validate_attachments(&mut input.images)?;
    if input.handoff.is_some() {
        return Err(Box::new(UnportedRequest));
    }
    let chat_id = input.chat_id.clone();
    let mut result = commands.submit_direct_run(input).await?;
    result.relationships = relationships(registry, chat_id.as_str());
    let mut receipt = url.join("turn-receipt")?;
    receipt
        .query_pairs_mut()
        .append_pair("chatId", result.accepted.chat_id.as_str())
        .append_pair("turnId", &result.accepted.turn_id);
    let mut reply = json_response(StatusCode::ACCEPTED, &result)?;
    reply.headers_mut().insert(
        LOCATION,
        HeaderValue::from_str(&receipt[url::Position::BeforePath..])?,
    );
    Ok(reply)
}

fn relationships(registry: &ChatRegistry, chat_id: &str) -> PartialChatRelationships {
    let chat = registry.get_chat(chat_id);
    PartialChatRelationships {
        parent_chat_id: chat
            .as_ref()
            .and_then(|chat| chat.parent_chat_id.clone())
            .into(),
        lineage: chat.and_then(|chat| chat.lineage).into(),
    }
}

pub fn create_chat_clear_routes(service: Rc<TranscriptClearService>) -> RouteMap<Route> {
    let post = Route::new(Default::default(), move |request, _, _| {
        let service = service.clone();
        async move {
            let signal = request.body().cancellation().clone();
            let body = read_body(request).await?;
            let outcome = async {
                let input = parse_clear_chat_request(&body).map_err(validation)?;
                Ok(json_response(
                    StatusCode::OK,
                    &service.clear(input, signal).await?,
                )?)
            }
            .await;
            outcome.or_else(|error: Box<dyn Error>| {
                Ok(
                    json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None)?
                        .map(Some),
                )
            })
        }
    });
    RouteMap::from([("/api/v1/chats/clear".into(), [(Method::POST, post)].into())])
}

async fn read_body(
    request: Request<impl Body<Data = Bytes, Error = Box<dyn Error + Send + Sync>>>,
) -> Result<Value, Box<dyn Error>> {
    match parse_json_body(request).await {
        Ok(body) => Ok(body),
        Err(JsonBodyError::Malformed(error)) => Err(error.into()),
        Err(JsonBodyError::Read(error)) => Err(error as Box<dyn Error>),
    }
}

fn validation(
    error: garcon_contract::command_request_validation::CommandRequestValidationError,
) -> DomainError {
    DomainError::new_validation(error.to_string())
}

fn command_error(error: &(dyn Error + 'static)) -> RouteResult {
    let validation = error.downcast_ref::<CommandValidationError>().or_else(|| {
        error
            .downcast_ref::<CommandExecutionControlError>()
            .map(|error| &error.validation)
    });
    if let Some(error) = validation {
        return Ok(json_error(
            &error.message,
            f64::from(error.status),
            Some(error.code.as_str()),
            Some(error.retryable),
            None,
        )?
        .map(Some));
    }
    if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
        let status = match error.code {
            AgentIntegrationErrorCode::SESSION_BUSY => Some(409.0),
            AgentIntegrationErrorCode::UNAVAILABLE => Some(503.0),
            AgentIntegrationErrorCode::TIMEOUT => Some(504.0),
            _ => None,
        };
        if let Some(status) = status {
            return Ok(json_error(
                &error.message,
                status,
                Some(error.code.as_str()),
                Some(error.retryable),
                None,
            )?
            .map(Some));
        }
    }
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None)?.map(Some))
}

fn command_error_with_control(error: &(dyn Error + 'static)) -> RouteResult {
    if let Some(error) = error.downcast_ref::<CommandExecutionControlError>() {
        control_error(
            &error.validation.message,
            error.validation.code,
            error.validation.status,
            error.validation.retryable,
            &error.control,
        )
    } else {
        command_error(error)
    }
}

fn queue_error(error: &(dyn Error + 'static)) -> RouteResult {
    let with_control = error
        .downcast_ref::<QueueEntryMutationError>()
        .map(|err| (&err.domain, &err.control))
        .or_else(|| {
            error
                .downcast_ref::<QueuePauseChangedError>()
                .map(|err| (&err.domain, &err.control))
        });
    match with_control {
        Some((domain, control)) => control_error(
            &domain.message,
            domain.code,
            domain.status,
            domain.retryable,
            control,
        ),
        None => command_error(error),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ControlErrorResponse<'a> {
    success: bool,
    error: &'a str,
    error_code: &'static str,
    retryable: bool,
    control: ClientChatExecutionControlState,
}

fn control_error(
    error: &str,
    error_code: ErrorCode,
    status: u16,
    retryable: bool,
    control: &StoredChatExecutionControlState,
) -> RouteResult {
    Ok(json_response(
        StatusCode::from_u16(status)?,
        &ControlErrorResponse {
            success: false,
            error,
            error_code: error_code.as_str(),
            retryable,
            control: to_client_chat_execution_control_state(control),
        },
    )?)
}
