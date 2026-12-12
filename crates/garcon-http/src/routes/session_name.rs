use std::rc::Rc;

use garcon_base::domain_error::AssertAuthority;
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
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
};

pub fn create_session_name_routes(
    settings: &Rc<SettingsStore>,
    registry: Rc<ChatRegistry>,
) -> RouteMap<Route> {
    let settings = settings.clone();
    let route = Route::new(Default::default(), move |request, _, context| {
        let (settings, registry) = (settings.clone(), registry.clone());
        async move {
            let body = read_json_body(request).await?;
            let authority = context.executor_authority();
            context
                .workspace_write(async move {
                    match rename(&settings, &registry, &body, authority).await {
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
    settings: &SettingsStore,
    registry: &ChatRegistry,
    body: &Value,
    authority: Option<AssertAuthority>,
) -> RouteResult {
    let Some(request) = parse_update_chat_title_request(body) else {
        return Ok(route_error(
            "Invalid chat title request",
            StatusCode::BAD_REQUEST,
            Some(ErrorCode::VALIDATION_FAILED.as_str()),
            Some(false),
        ));
    };
    if registry.get_chat(&request.chat_id).is_none() {
        return Ok(route_error(
            "Session not found",
            StatusCode::NOT_FOUND,
            Some(ErrorCode::SESSION_NOT_FOUND.as_str()),
            None,
        ));
    }
    let update = settings
        .set_session_name_with_authority(&request.chat_id, &request.title, authority)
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
