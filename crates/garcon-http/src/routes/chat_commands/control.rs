use std::rc::Rc;

use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal, chat_transient_feed::ChatTransientFeedStore,
    last_selected_chat_state::InMemoryLastSelectedChatState, store::ChatRegistry,
};
use garcon_contract::{
    chat_command_contracts::{
        AgentInterruptAndSendCommandRequest, AgentStopCommandRequest, CompactCommandRequest,
        DeleteChatCommandRequest, PartialChatRelationships, PermissionDecisionCommandRequest,
    },
    chat_id::ChatId,
    command_request_validation::{CommandChatId, CommandCorrelationId},
    error_codes::ErrorCode,
};
use garcon_execution::{
    agent_registry::AgentRegistry,
    runtime_router::RegisteredTurnRunner,
    session_commands::{PermissionCommandRouter, SessionCommands, StopCommandResponse},
};
use garcon_interface::domain_error::DomainError;
use garcon_js::trim;
use garcon_stores::settings::SettingsStore;
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{json_response, read_json_request},
    route_error::RouteError,
    routes::executor_target::query_value,
};

use super::{command_error, relationships};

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
        Route::shared(Default::default(), move |mut request, context| {
            let registry = registry.clone();
            let commands = commands.clone();
            let cancel_handoff = cancel_handoff.clone();
            async move {
                let input: AgentStopCommandRequest = request
                    .read_json_request(ErrorCode::VALIDATION_FAILED.as_str())
                    .await?;
                if let Err(error) = context.assert_current() {
                    return command_error(Box::new(error));
                }
                let chat = input.chat_id.clone();
                match commands
                    .submit_stop_with_authority(
                        input,
                        cancel_handoff.as_ref(),
                        context.executor_authority(),
                    )
                    .await
                {
                    Ok(mut result) => {
                        if !context.chat_list_access().transcript_previews {
                            result.control.0.queue =
                                garcon_contract::queue_state::empty_chat_queue_state();
                        }
                        Ok(json_response(
                            StatusCode::OK,
                            &StopReply {
                                result,
                                relationships: relationships(&registry, chat.as_str()),
                            },
                        )?)
                    }
                    Err(error) => command_error(error),
                }
            }
        })
        .workspace_mutation()
    };
    let interrupt = Route::new(Default::default(), move |request, _, context| {
        let commands = commands.clone();
        let cancel_handoff = cancel_handoff.clone();
        async move {
            let input: AgentInterruptAndSendCommandRequest =
                read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            if let Err(error) = context.assert_current() {
                return command_error(Box::new(error));
            }
            match commands
                .submit_interrupt_and_send(input, cancel_handoff.as_ref())
                .await
            {
                Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                Err(error) => command_error(error),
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
    let decision = Route::shared(Default::default(), move |mut request, context| {
        let commands = commands.clone();
        let agents = agents.clone();
        let transient = transient.clone();
        async move {
            let input: PermissionDecisionCommandRequest = request
                .read_json_request(ErrorCode::VALIDATION_FAILED.as_str())
                .await?;
            if let Err(error) = context.assert_current() {
                return command_error(Box::new(error));
            }
            match commands
                .submit_permission_decision_with_authority(
                    input,
                    agents,
                    transient,
                    context.executor_authority(),
                )
                .await
            {
                Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                Err(error) => command_error(error),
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
                Err(error) => command_error(error),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/chats/compact".into(),
        [(Method::POST, compact)].into(),
    )])
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteChatTarget {
    #[serde(default)]
    chat_id: Option<String>,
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
            let target: Option<DeleteChatTarget> =
                read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            let in_query = query_value(&url, "chatId");
            let chat_id = target
                .as_ref()
                .and_then(|target| target.chat_id.as_deref())
                .map(trim)
                .filter(|chat| !chat.is_empty())
                .or_else(|| in_query.as_deref().map(trim))
                .filter(|chat| !chat.is_empty());
            let Some(chat_id) = chat_id else {
                return RouteError::envelope(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::VALIDATION_FAILED.as_str(),
                    "chatId is required",
                    false,
                )
                .into_response();
            };
            let result = async {
                let input = ChatId::parse_str(chat_id)
                    .map(|chat_id| DeleteChatCommandRequest { chat_id })
                    .map_err(|_| {
                        DomainError::new_validation(
                            "chatId must be a valid 16-digit Unix-microsecond timestamp".to_owned(),
                        )
                    })?;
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
                Err(error) => command_error(error),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats".into(), [(Method::DELETE, delete)].into())])
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::json_route::deserialize_request;

    #[test]
    fn a_delete_body_is_null_or_an_object_whose_chat_id_is_a_string() {
        let read = |body: &Value| {
            deserialize_request::<Option<DeleteChatTarget>>(
                body,
                ErrorCode::VALIDATION_FAILED.as_str(),
            )
            .map(|target| target.and_then(|target| target.chat_id))
        };
        for absent in [Value::Null, json!({}), json!({"chatId":null})] {
            assert!(matches!(read(&absent), Ok(None)), "{absent}");
        }
        assert_eq!(
            read(&json!({"chatId":" chat "})).ok().flatten().as_deref(),
            Some(" chat ")
        );
        for refused in [json!({"chatId":5}), json!([]), json!("chat")] {
            assert!(read(&refused).is_err(), "{refused}");
        }
    }
}
