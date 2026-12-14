use std::rc::Rc;

use garcon_chats::chat_parent_mutation_service::ChatParentMutationService;
use garcon_contract::{chat_parent_contracts::SetChatParentRequest, error_codes::ErrorCode};
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route_types::Route,
    json_route::{InvalidRequestBody, json_response},
    route_error::RouteError,
};

pub fn create_chat_parent_routes(service: Rc<ChatParentMutationService>) -> RouteMap<Route> {
    let route = Route::shared(Default::default(), move |mut request, context| {
        let service = service.clone();
        async move {
            let input = match request
                .read_json_request::<SetChatParentRequest>(ErrorCode::VALIDATION_FAILED.as_str())
                .await
            {
                Ok(input) => input,
                Err(error)
                    if error
                        .downcast_ref::<InvalidRequestBody>()
                        .is_some_and(|error| !error.is_unsupported_shape()) =>
                {
                    return RouteError::envelope(
                        StatusCode::BAD_REQUEST,
                        ErrorCode::VALIDATION_FAILED.as_str(),
                        "Valid chatId and parentChatId (or null) are required",
                        false,
                    )
                    .into_response();
                }
                Err(error) => return Err(error),
            };
            let authority = context.executor_authority();
            context
                .workspace_write(async move {
                    match service.set_with_authority(input, authority).await {
                        Ok(value) => Ok(json_response(StatusCode::OK, &value)?),
                        Err(error) => RouteError::reported(error).into_response(),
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
