//! Ports the chat session-name route of `legacy/server/controller/routes/workspace.ts`.

use std::rc::Rc;

use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_title_contracts::{UpdateChatTitleResponse, parse_update_chat_title_request},
    error_codes::ErrorCode,
};
use garcon_stores::settings::LocalSettingsStore;
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
};

pub fn create_session_name_routes(
    settings: &Rc<LocalSettingsStore>,
    registry: Rc<ChatRegistry>,
) -> RouteMap<Route> {
    let settings = settings.clone();
    let route = Route::new(Default::default(), move |request, _, context| {
        let (settings, registry) = (settings.clone(), registry.clone());
        async move {
            let body = read_json_body(request).await?;
            context
                .workspace_write(async move {
                    match rename(&settings, &registry, &body).await {
                        Ok(response) => Ok(response),
                        Err(error) => unknown_error_response(error.as_ref()),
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
    settings: &LocalSettingsStore,
    registry: &ChatRegistry,
    body: &Value,
) -> RouteResult {
    let Some(request) = parse_update_chat_title_request(body) else {
        return Ok(route_error(
            "Invalid chat title request",
            400.0,
            Some(ErrorCode::VALIDATION_FAILED.as_str()),
            Some(false),
        ));
    };
    if registry.get_chat(&request.chat_id).is_none() {
        return Ok(route_error(
            "Session not found",
            404.0,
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
