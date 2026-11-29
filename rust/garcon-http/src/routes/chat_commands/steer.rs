use std::{error::Error, rc::Rc};

use garcon_chats::store::ChatRegistry;
use garcon_contract::chat_command_contracts::{
    PartialChatRelationships, SteerDeliveryOutcome, parse_queue_entry_steer_command_request,
    parse_steer_command_request,
};
use garcon_execution::{
    control_projection::ClientChatExecutionControlState,
    control_state::to_client_chat_execution_control_state,
    queue_steer_error::QueueEntrySteerError,
    steer_commands::{QueuedSteerResponse, SteerCommands, SteerResponse},
    steering_errors::SteerDeliveryError,
    types::ChatExecutionQueries,
};
use http::{Method, StatusCode};
use serde::Serialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body},
};

use super::{command_error, relationships, validation};

#[derive(Serialize)]
struct QueuedSteer {
    #[serde(flatten)]
    response: QueuedSteerResponse,
    #[serde(flatten)]
    relationships: PartialChatRelationships,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueSteerError<'a> {
    success: bool,
    error: &'a str,
    error_code: &'static str,
    retryable: bool,
    delivery_outcome: SteerDeliveryOutcome,
    server_instance_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    control: Option<ClientChatExecutionControlState>,
}

pub fn create_chat_steer_routes(
    registry: Rc<ChatRegistry>,
    commands: Rc<SteerCommands>,
    queries: Rc<dyn ChatExecutionQueries>,
) -> RouteMap<Route> {
    let inline = commands.clone();
    let steer = Route::new(Default::default(), move |request, _, _| {
        let registry = registry.clone();
        let commands = inline.clone();
        async move {
            let body = read_json_body(request).await?;
            let input = match parse_steer_command_request(&body) {
                Ok(input) => input,
                Err(error) => return command_error(&validation(error)),
            };
            let chat_id = input.chat_id.clone();
            let response = match commands.submit(input).await {
                Ok(response) => response,
                Err(error) => return inline_steer_error(error.as_ref()),
            };
            let relationships = relationships(&registry, chat_id.as_str());
            Ok(match response {
                SteerResponse::Delivered(mut response) => {
                    response.relationships = relationships;
                    json_response(StatusCode::ACCEPTED, &response)?
                }
                SteerResponse::Queued(response) => json_response(
                    StatusCode::ACCEPTED,
                    &QueuedSteer {
                        response,
                        relationships,
                    },
                )?,
            })
        }
    });
    let entry = Route::new(Default::default(), move |request, _, _| {
        let commands = commands.clone();
        let queries = queries.clone();
        async move {
            let body = read_json_body(request).await?;
            let input = match parse_queue_entry_steer_command_request(&body) {
                Ok(input) => input,
                Err(error) => return command_error(&validation(error)),
            };
            let chat_id = input.chat_id.clone();
            match commands.submit_queue_entry(input).await {
                Ok(response) => Ok(json_response(StatusCode::ACCEPTED, &response)?),
                Err(error) => {
                    let Some(error) = error.downcast_ref::<QueueEntrySteerError>() else {
                        return command_error(error.as_ref());
                    };
                    let server_instance_id = match &error.control {
                        Some(control) => control.server_instance_id.clone(),
                        None => {
                            queries
                                .read_chat_execution_control(chat_id.as_str())
                                .await?
                                .server_instance_id
                        }
                    };
                    Ok(json_response(
                        StatusCode::from_u16(error.domain.status)?,
                        &QueueSteerError {
                            success: false,
                            error: &error.domain.message,
                            error_code: error.domain.code.as_str(),
                            retryable: error.domain.retryable,
                            delivery_outcome: error.delivery_outcome,
                            server_instance_id,
                            control: error
                                .control
                                .as_deref()
                                .map(to_client_chat_execution_control_state),
                        },
                    )?)
                }
            }
        }
    });
    RouteMap::from([
        ("/api/v1/chats/steer".into(), [(Method::POST, steer)].into()),
        (
            "/api/v1/chats/queue/entries/steer".into(),
            [(Method::POST, entry)].into(),
        ),
    ])
}

fn inline_steer_error(error: &(dyn Error + 'static)) -> RouteResult {
    match error.downcast_ref::<SteerDeliveryError>() {
        Some(error) => command_error(&error.domain),
        None => command_error(error),
    }
}

#[cfg(test)]
mod tests {
    use garcon_execution::steering_errors::{
        STEER_NOT_DELIVERED_MESSAGE, STEER_OUTCOME_UNKNOWN_MESSAGE, SteerDeliveryFailureOutcome,
    };
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn sanitizes_strict_steering_delivery_failures_without_making_them_retryable() {
        for (outcome, cause, code, public_message) in [
            (
                SteerDeliveryFailureOutcome::NotSent,
                "/synthetic/private/pre-send failure",
                "STEER_NOT_DELIVERED",
                STEER_NOT_DELIVERED_MESSAGE,
            ),
            (
                SteerDeliveryFailureOutcome::Unknown,
                "turn/steer transport closed",
                "STEER_OUTCOME_UNKNOWN",
                STEER_OUTCOME_UNKNOWN_MESSAGE,
            ),
        ] {
            let error = SteerDeliveryError::new(std::io::Error::other(cause).into(), outcome);
            let response = inline_steer_error(&error).unwrap();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                garcon_js::json::from_slice::<Value>(response.body().as_ref().unwrap()).unwrap(),
                json!({"success":false, "error":public_message, "errorCode":code, "retryable":false})
            );
        }
    }
}
