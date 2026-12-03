//! Ports POST /api/v1/chats/read from the chat routes.

use std::rc::Rc;

use garcon_base::{
    domain_error::DomainError,
    errors::{ErrorInput, NamedError, js_string},
};
use garcon_chats::store::{ChatRegistry, ChatRegistryPatch};
use garcon_contract::{
    chat_id::ChatId,
    chat_list::{MarkChatsReadEntry, MarkChatsReadResponse},
};
use garcon_js::{Clock, OptionalNullable, clock::to_iso_string, json::as_number, trim, utf16};
use http::{Method, StatusCode};
use serde_json::Value;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
};

pub fn create_chat_read_routes(
    registry: &Rc<ChatRegistry>,
    clock: Rc<dyn Clock>,
) -> RouteMap<Route> {
    let registry = registry.clone();
    let read = Route::new(Default::default(), move |request, _, context| {
        let (registry, clock) = (registry.clone(), clock.clone());
        async move {
            let body = read_json_body(request).await?;
            match context
                .workspace_write(async move { mark_read(&registry, clock.as_ref(), &body) })
                .await
            {
                Ok(response) => Ok(response),
                Err(error) => unknown_error_response(error.as_ref()),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats/read".into(), [(Method::POST, read)].into())])
}

fn mark_read(registry: &Rc<ChatRegistry>, clock: &dyn Clock, body: &Value) -> RouteResult {
    if body.is_null() {
        return Err(DomainError::new_validation("Request body must not be null").into());
    }
    let mut results = Vec::new();
    if let Some(entries) = body["entries"]
        .as_array()
        .filter(|entries| !entries.is_empty())
    {
        let now = to_iso_string(clock.now_ms())?;
        for entry in entries {
            if entry.is_null() {
                return Err(NamedError {
                    name: "TypeError".into(),
                    message: "null is not an object (evaluating 'entry.chatId')".into(),
                    code: None,
                }
                .into());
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
                chat_id: ChatId::parse_str(id)?,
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

#[cfg(test)]
mod tests;
