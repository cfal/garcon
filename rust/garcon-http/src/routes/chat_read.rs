//! Ports POST /api/v1/chats/read from the chat routes.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::{ErrorInput, NamedError, js_string},
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_chats::store::{ChatRegistry, ChatRegistryPatch};
use garcon_contract::{
    chat_id::parse_chat_id,
    chat_list::{MarkChatsReadEntry, MarkChatsReadResponse},
};
use garcon_js::{Clock, OptionalNullable, clock::to_iso_string, json::as_number, trim, utf16};
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route::malformed_json_response,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

pub fn create_chat_read_routes(
    registry: &Rc<ChatRegistry>,
    clock: Rc<dyn Clock>,
) -> RouteMap<Route> {
    let registry = registry.clone();
    let read = Route::new(Default::default(), move |request, _, _| {
        let (registry, clock) = (registry.clone(), clock.clone());
        async move {
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                Err(JsonBodyError::Read(error)) => return Err::<_, Box<dyn Error>>(error),
            };
            match mark_read(&registry, clock.as_ref(), &body) {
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
    RouteMap::from([("/api/v1/chats/read".into(), [(Method::POST, read)].into())])
}

fn mark_read(registry: &Rc<ChatRegistry>, clock: &dyn Clock, body: &Value) -> RouteResult {
    let null_property = |property| NamedError {
        name: "TypeError".into(),
        message: format!("null is not an object (evaluating '{property}')"),
        code: None,
    };
    if body.is_null() {
        return Err(null_property("body.entries").into());
    }
    let mut results = Vec::new();
    if let Some(entries) = body["entries"]
        .as_array()
        .filter(|entries| !entries.is_empty())
    {
        let now = to_iso_string(clock.now_ms())?;
        for entry in entries {
            if entry.is_null() {
                return Err(null_property("entry.chatId").into());
            }
            let value = &entry["chatId"];
            if matches!(value, Value::Null | Value::Bool(false)) || as_number(value) == Some(0.0) {
                continue;
            }
            let value = js_string(ErrorInput::Json(value));
            let id = trim(&value);
            if id.is_empty() {
                continue;
            }
            let Some(session) = registry.get_chat(id) else {
                continue;
            };
            let read = session.last_read_at.as_deref();
            let merged = read
                .filter(|read| utf16::cmp(read, &now).is_gt())
                .unwrap_or(&now);
            if read != Some(merged) {
                registry.update_chat(
                    id,
                    ChatRegistryPatch {
                        last_read_at: Some(OptionalNullable::some(merged.to_owned())),
                        ..Default::default()
                    },
                )?;
            }
            results.push(MarkChatsReadEntry {
                chat_id: parse_chat_id(&Value::String(id.to_owned()))?,
                last_read_at: merged.to_owned(),
            });
        }
    }
    Ok(json_response(
        StatusCode::OK,
        &MarkChatsReadResponse {
            success: true,
            results,
        },
    )?)
}
