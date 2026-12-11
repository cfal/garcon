use std::rc::Rc;

use garcon_base::http_error::json_error;
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal, chat_transient_feed::ChatTransientFeedStore,
    last_selected_chat_state::InMemoryLastSelectedChatState, store::ChatRegistry,
};
use garcon_contract::{
    chat_command_contracts::{
        AgentInterruptAndSendCommandRequest, CompactCommandRequest, PartialChatRelationships,
        parse_agent_stop_command_request, parse_delete_chat_command_request,
        parse_permission_decision_command_request,
    },
    command_request_validation::{CommandChatId, CommandCorrelationId, TrimmedString},
    error_codes::ErrorCode,
};
use garcon_execution::{
    agent_registry::AgentRegistry,
    runtime_router::RegisteredTurnRunner,
    session_commands::{PermissionCommandRouter, SessionCommands, StopCommandResponse},
};
use garcon_js::trim;
use garcon_stores::settings::SettingsStore;
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{json_response, read_json_body, read_json_request},
    routes::executor_target::query_value,
};

use super::{command_error, relationships, validation};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InterruptAndSendBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    #[serde(default)]
    agent_id: Option<TrimmedString>,
}

impl From<InterruptAndSendBody> for AgentInterruptAndSendCommandRequest {
    fn from(body: InterruptAndSendBody) -> Self {
        Self {
            client_request_id: body.client_request_id.into_string(),
            chat_id: body.chat_id.into_chat_id(),
            agent_id: body.agent_id.map(TrimmedString::into_string),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompactBody {
    client_request_id: CommandCorrelationId,
    chat_id: CommandChatId,
    #[serde(default)]
    instructions: Option<String>,
}

impl From<CompactBody> for CompactCommandRequest {
    fn from(body: CompactBody) -> Self {
        Self {
            client_request_id: body.client_request_id.into_string(),
            chat_id: body.chat_id.into_chat_id(),
            instructions: body.instructions,
        }
    }
}

#[derive(Serialize)]
struct StopReply {
    #[serde(flatten)]
    result: StopCommandResponse,
    #[serde(flatten)]
    relationships: PartialChatRelationships,
}

pub fn create_chat_stop_routes(
    registry: Rc<ChatRegistry>,
    commands: Rc<SessionCommands>,
    cancel_handoff: Rc<dyn Fn(&str)>,
) -> RouteMap<Route> {
    let stop = {
        let commands = commands.clone();
        let cancel_handoff = cancel_handoff.clone();
        Route::new(Default::default(), move |request, _, context| {
            let registry = registry.clone();
            let commands = commands.clone();
            let cancel_handoff = cancel_handoff.clone();
            async move {
                let body = read_json_body(request).await?;
                let input = match parse_agent_stop_command_request(&body) {
                    Ok(input) => input,
                    Err(error) => return command_error(&validation(error)),
                };
                if let Err(error) = context.assert_current() {
                    return command_error(&error);
                }
                let chat = input.chat_id.clone();
                match commands.submit_stop(input, cancel_handoff.as_ref()).await {
                    Ok(result) => Ok(json_response(
                        StatusCode::OK,
                        &StopReply {
                            result,
                            relationships: relationships(&registry, chat.as_str()),
                        },
                    )?),
                    Err(error) => command_error(error.as_ref()),
                }
            }
        })
        .workspace_mutation()
    };
    let interrupt = Route::new(Default::default(), move |request, _, context| {
        let commands = commands.clone();
        let cancel_handoff = cancel_handoff.clone();
        async move {
            let input = AgentInterruptAndSendCommandRequest::from(
                read_json_request::<InterruptAndSendBody>(
                    request,
                    ErrorCode::VALIDATION_FAILED.as_str(),
                )
                .await?,
            );
            if let Err(error) = context.assert_current() {
                return command_error(&error);
            }
            match commands
                .submit_interrupt_and_send(input, cancel_handoff.as_ref())
                .await
            {
                Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                Err(error) => command_error(error.as_ref()),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([
        ("/api/v1/chats/stop".into(), [(Method::POST, stop)].into()),
        (
            "/api/v1/chats/interrupt-and-send".into(),
            [(Method::POST, interrupt)].into(),
        ),
    ])
}

pub fn create_chat_permission_routes(
    commands: Rc<SessionCommands>,
    agents: Rc<dyn PermissionCommandRouter>,
    transient: Rc<ChatTransientFeedStore>,
) -> RouteMap<Route> {
    let decision = Route::new(Default::default(), move |request, _, context| {
        let commands = commands.clone();
        let agents = agents.clone();
        let transient = transient.clone();
        async move {
            let body = read_json_body(request).await?;
            let input = match parse_permission_decision_command_request(&body) {
                Ok(input) => input,
                Err(error) => return command_error(&validation(error)),
            };
            if let Err(error) = context.assert_current() {
                return command_error(&error);
            }
            match commands
                .submit_permission_decision(input, agents, transient)
                .await
            {
                Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                Err(error) => command_error(error.as_ref()),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/chats/permissions/decision".into(),
        [(Method::POST, decision)].into(),
    )])
}

pub fn create_chat_compact_routes(
    commands: Rc<SessionCommands>,
    agents: Rc<AgentRegistry>,
    runner: Rc<RegisteredTurnRunner>,
) -> RouteMap<Route> {
    let compact = Route::new(Default::default(), move |request, _, context| {
        let commands = commands.clone();
        let agents = agents.clone();
        let runner = runner.clone();
        async move {
            let input = CompactCommandRequest::from(
                read_json_request::<CompactBody>(request, ErrorCode::VALIDATION_FAILED.as_str())
                    .await?,
            );
            let result = async {
                context.assert_current()?;
                commands.submit_compact(input, agents, runner).await
            }
            .await;
            match result {
                Ok(result) => Ok(json_response(StatusCode::ACCEPTED, &result)?),
                Err(error) => command_error(error.as_ref()),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/chats/compact".into(),
        [(Method::POST, compact)].into(),
    )])
}

pub fn create_chat_delete_routes(
    commands: Rc<SessionCommands>,
    ownership: Rc<AgentOwnershipJournal>,
    settings: Rc<SettingsStore>,
    last_selected: Rc<InMemoryLastSelectedChatState>,
    cancel_handoff: Rc<dyn Fn(&str)>,
) -> RouteMap<Route> {
    let delete = Route::new(Default::default(), move |request, url, context| {
        let commands = commands.clone();
        let ownership = ownership.clone();
        let settings = settings.clone();
        let last_selected = last_selected.clone();
        let cancel_handoff = cancel_handoff.clone();
        async move {
            let body = read_json_body(request).await?;
            let in_query = query_value(&url, "chatId");
            let chat_id = body["chatId"]
                .as_str()
                .map(trim)
                .filter(|chat| !chat.is_empty())
                .or_else(|| in_query.as_deref().map(trim))
                .filter(|chat| !chat.is_empty());
            let Some(chat_id) = chat_id else {
                return Ok(json_error(
                    "chatId is required",
                    StatusCode::BAD_REQUEST,
                    None,
                    None,
                    None,
                )
                .map(Some));
            };
            let result = async {
                let input =
                    parse_delete_chat_command_request(&serde_json::json!({ "chatId": chat_id }))
                        .map_err(validation)?;
                context.assert_current()?;
                context
                    .workspace_write(async move {
                        commands
                            .delete_chat(input, ownership, settings, cancel_handoff.as_ref())
                            .await
                    })
                    .await
            }
            .await;
            match result {
                Ok(_) => {
                    last_selected.clear_if(chat_id);
                    #[derive(Serialize)]
                    struct Deleted {
                        success: bool,
                    }
                    Ok(json_response(StatusCode::OK, &Deleted { success: true })?)
                }
                Err(error) => command_error(error.as_ref()),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats".into(), [(Method::DELETE, delete)].into())])
}
