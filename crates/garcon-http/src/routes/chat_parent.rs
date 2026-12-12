use std::rc::Rc;

use garcon_chats::chat_parent_mutation_service::ChatParentMutationService;
use garcon_contract::chat_parent_contracts::parse_set_chat_parent_request;
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::Route,
    json_route::{json_response, read_json_body, unknown_error_response},
};

pub fn create_chat_parent_routes(service: Rc<ChatParentMutationService>) -> RouteMap<Route> {
    let route = Route::new(Default::default(), move |request, _, context| {
        let service = service.clone();
        async move {
            let body = read_json_body(request).await?;
            let Some(input) = parse_set_chat_parent_request(&body) else {
                return Ok(route_error(
                    "Valid chatId and parentChatId (or null) are required",
                    StatusCode::BAD_REQUEST,
                    None,
                    None,
                ));
            };
            let authority = context.executor_authority();
            context
                .workspace_write(async move {
                    match service.set_with_authority(input, authority).await {
                        Ok(value) => Ok(json_response(StatusCode::OK, &value)?),
                        Err(error) => unknown_error_response(error.as_ref()),
                    }
                })
                .await
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats/parent".into(), [(Method::PUT, route)].into())])
}

#[cfg(test)]
mod tests;
