//! Archive mutations from `server/controller/routes/chats.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    KeyedLock,
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_order_contracts::{ReorderChatErrorResponse, parse_set_chat_archived_request},
    error_codes::ErrorCode,
};
use garcon_stores::settings::{ChatOrderStateMutationResult, SettingsStore};
use http::{Method, StatusCode};
use serde::Serialize;
use tokio_util::task::TaskTracker;

use crate::{
    compose_routes::RouteMap,
    http_route::{malformed_json_response, route_error},
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::executor_target::query_value;

pub fn create_chat_archive_routes(
    registry: &Rc<ChatRegistry>,
    settings: &Rc<SettingsStore>,
    chat_mutation_lock: &Rc<KeyedLock>,
    pending: &TaskTracker,
) -> RouteMap<Route> {
    let set_archive = Route::new(Default::default(), {
        let (registry, settings) = (registry.clone(), settings.clone());
        move |request, _, _| {
            let (registry, settings) = (registry.clone(), settings.clone());
            async move {
                let body = match parse_json_body(request).await {
                    Ok(body) => body,
                    Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                    Err(JsonBodyError::Read(error)) => return Err::<_, Box<dyn Error>>(error),
                };
                let Some(input) = parse_set_chat_archived_request(&body) else {
                    return Ok(route_error(
                        "Invalid desired archived state",
                        400.0,
                        Some(ErrorCode::VALIDATION_FAILED.as_str()),
                        Some(false),
                    ));
                };
                match settings
                    .set_archived(input.chat_id, input.is_archived, move |id| {
                        registry.has_chat(id)
                    })
                    .await
                {
                    Ok(ChatOrderStateMutationResult::Saved(response)) => {
                        Ok(json_response(StatusCode::OK, &response)?)
                    }
                    Ok(ChatOrderStateMutationResult::Failed(failure)) => Ok(json_response(
                        StatusCode::from_u16(failure.status)?,
                        &ReorderChatErrorResponse::new(
                            failure.error,
                            failure.error_code,
                            false,
                            None,
                        ),
                    )?),
                    Err(error) => order_error(error.as_ref()),
                }
            }
        }
    });
    let (registry, settings, lock, pending) = (
        registry.clone(),
        settings.clone(),
        chat_mutation_lock.clone(),
        pending.clone(),
    );
    let toggle_archive = Route::new(Default::default(), move |request, url, _| {
        let (registry, settings, lock, pending) = (
            registry.clone(),
            settings.clone(),
            lock.clone(),
            pending.clone(),
        );
        async move {
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                Err(JsonBodyError::Read(error)) => return Err::<_, Box<dyn Error>>(error),
            };
            let chat_id = body["chatId"]
                .as_str()
                .map(garcon_js::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    query_value(&url, "chatId")
                        .map(|id| garcon_js::trim(&id).to_owned())
                        .filter(|id| !id.is_empty())
                });
            let Some(chat_id) = chat_id else {
                return Ok(route_error("chatId is required", 400.0, None, None));
            };
            // Owns both the chat lock and the settings write even if the requester disconnects.
            pending
                .spawn_local(async move {
                    lock.run_exclusive(
                        &format!("chat:{chat_id}"),
                        || async {
                            if !registry.has_chat(&chat_id) {
                                return Ok(route_error(
                                    "Session not found",
                                    404.0,
                                    Some(ErrorCode::SESSION_NOT_FOUND.as_str()),
                                    None,
                                ));
                            }
                            match settings.toggle_archive(&chat_id).await {
                                Ok(is_archived) => Ok(json_response(
                                    StatusCode::OK,
                                    &ToggledArchive {
                                        success: true,
                                        is_archived,
                                    },
                                )?),
                                Err(error) => order_error(error.as_ref()),
                            }
                        },
                        None,
                    )
                    .await?
                })
                .await?
        }
    });
    RouteMap::from([(
        "/api/v1/chats/archive".into(),
        [(Method::POST, toggle_archive), (Method::PUT, set_archive)].into(),
    )])
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToggledArchive {
    success: bool,
    is_archived: bool,
}

fn order_error(error: &(dyn Error + 'static)) -> RouteResult {
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None)?.map(Some))
}
