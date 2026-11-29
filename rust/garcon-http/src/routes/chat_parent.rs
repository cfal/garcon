//! Ports `server/controller/routes/chat-parent.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_chats::chat_parent_mutation_service::ChatParentMutationService;
use garcon_contract::chat_parent_contracts::parse_set_chat_parent_request;
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route::{malformed_json_response, route_error},
    http_route_types::Route,
    json_route::json_response,
};

pub fn create_chat_parent_routes(service: Rc<ChatParentMutationService>) -> RouteMap<Route> {
    let route = Route::new(Default::default(), move |request, _, _| {
        let service = service.clone();
        async move {
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                Err(JsonBodyError::Read(error)) => return Err::<_, Box<dyn Error>>(error),
            };
            let Some(input) = parse_set_chat_parent_request(&body) else {
                return Ok(route_error(
                    "Valid chatId and parentChatId (or null) are required",
                    400.0,
                    None,
                    None,
                ));
            };
            match service.set(input).await {
                Ok(value) => Ok(json_response(StatusCode::OK, &value)?),
                Err(error) => Ok(json_error_from_unknown(
                    ErrorInput::Error(error.as_ref()),
                    None,
                    None,
                    None,
                )?
                .map(Some)),
            }
        }
    });
    RouteMap::from([("/api/v1/chats/parent".into(), [(Method::PUT, route)].into())])
}
