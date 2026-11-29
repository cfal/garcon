//! Ports the chat session-name route of `server/controller/routes/workspace.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_title_contracts::{UpdateChatTitleResponse, parse_update_chat_title_request},
    error_codes::ErrorCode,
};
use garcon_stores::settings::SettingsStore;
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::{malformed_json_response, route_error},
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

pub fn create_session_name_routes(
    settings: &Rc<SettingsStore>,
    registry: Rc<ChatRegistry>,
) -> RouteMap<Route> {
    let settings = settings.clone();
    let route = Route::new(Default::default(), move |request, _, _| {
        let (settings, registry) = (settings.clone(), registry.clone());
        async move {
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                Err(JsonBodyError::Read(error)) => return Err(error as Box<dyn Error>),
            };
            match rename(&settings, &registry, &body).await {
                Ok(response) => Ok(response),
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
    RouteMap::from([(
        "/api/v1/app/session-name".into(),
        [(Method::PUT, route)].into(),
    )])
}

async fn rename(settings: &SettingsStore, registry: &ChatRegistry, body: &Value) -> RouteResult {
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
