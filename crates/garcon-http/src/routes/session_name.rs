use std::rc::Rc;

use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_title_contracts::{UpdateChatTitleRequest, UpdateChatTitleResponse},
    error_codes::ErrorCode,
};
use garcon_stores::settings::SettingsStore;
use http::{Method, StatusCode};

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::{InvalidRequestBody, json_response, read_json_request},
    route_error::RouteError,
};

pub fn create_session_name_routes(
    settings: &Rc<SettingsStore>,
    registry: Rc<ChatRegistry>,
) -> RouteMap<Route> {
    let settings = settings.clone();
    let route = Route::new(Default::default(), move |request, _, context| {
        let (settings, registry) = (settings.clone(), registry.clone());
        async move {
            let parsed = match read_json_request::<UpdateChatTitleRequest>(
                request,
                ErrorCode::VALIDATION_FAILED.as_str(),
            )
            .await
            {
                Err(error) if !error.is::<InvalidRequestBody>() => return Err(error),
                parsed => parsed,
            };
            context
                .workspace_write(async move {
                    match rename(&settings, &registry, parsed?).await {
                        Ok(response) => Ok(response),
                        Err(error) => RouteError::reported(error).into_response(),
                    }
                })
                .await
        }
    })
    .workspace_mutation();
    RouteMap::from([(
        "/api/v1/app/session-name".into(),
        [(Method::PUT, route)].into(),
    )])
}

async fn rename(
    settings: &SettingsStore,
    registry: &ChatRegistry,
    request: UpdateChatTitleRequest,
) -> RouteResult {
    if registry.get_chat(&request.chat_id).is_none() {
        return Ok(route_error(
            "Session not found",
            StatusCode::NOT_FOUND,
            Some(ErrorCode::SESSION_NOT_FOUND.as_str()),
            None,
        ));
    }
    let update = settings
        .set_session_name(&request.chat_id, &request.title)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &UpdateChatTitleResponse {
            success: true,
            chat_id: request.chat_id,
            title: update.title,
            changed: update.changed,
        },
    )?)
}

#[cfg(test)]
mod tests;
