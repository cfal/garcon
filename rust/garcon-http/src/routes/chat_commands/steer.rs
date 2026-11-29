use std::rc::Rc;

use garcon_chats::store::ChatRegistry;
use garcon_contract::chat_command_contracts::{
    PartialChatRelationships, parse_steer_command_request,
};
use garcon_execution::{
    steer_commands::{QueuedSteerResponse, SteerCommands, SteerResponse},
    steering_errors::SteerDeliveryError,
};
use http::{Method, StatusCode};
use serde::Serialize;

use crate::{compose_routes::RouteMap, http_route_types::Route, json_route::json_response};

use super::{command_error, read_body, relationships, validation};

#[derive(Serialize)]
struct QueuedSteer {
    #[serde(flatten)]
    response: QueuedSteerResponse,
    #[serde(flatten)]
    relationships: PartialChatRelationships,
}

pub fn create_chat_steer_routes(
    registry: Rc<ChatRegistry>,
    commands: Rc<SteerCommands>,
) -> RouteMap<Route> {
    let post = Route::new(Default::default(), move |request, _, _| {
        let registry = registry.clone();
        let commands = commands.clone();
        async move {
            let body = read_body(request).await?;
            let input = match parse_steer_command_request(&body) {
                Ok(input) => input,
                Err(error) => return command_error(&validation(error)),
            };
            let chat_id = input.chat_id.clone();
            let response = match commands.submit(input).await {
                Ok(response) => response,
                Err(error) => {
                    if let Some(error) = error.downcast_ref::<SteerDeliveryError>() {
                        return command_error(&error.domain);
                    }
                    return command_error(error.as_ref());
                }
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
    RouteMap::from([("/api/v1/chats/steer".into(), [(Method::POST, post)].into())])
}
