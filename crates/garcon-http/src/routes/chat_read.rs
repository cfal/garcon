use std::rc::Rc;

use garcon_chats::store::{ChatRegistry, ChatRegistryPatch};
use garcon_contract::{
    chat_id::ChatId,
    chat_list::{MarkChatsReadEntry, MarkChatsReadResponse},
    error_codes::ErrorCode,
    request_json::RequestJson,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{
    Clock, OptionalNullable, clock::to_iso_string, json::as_number, number_to_string, trim, utf16,
};
use http::{Method, StatusCode};
use serde::Deserialize;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_request},
    route_error::RouteError,
};

#[derive(Deserialize)]
struct MarkReadBody {
    entries: Option<Vec<Option<MarkReadEntry>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkReadEntry {
    chat_id: Option<ReadTarget>,
}

#[derive(Deserialize)]
#[serde(try_from = "RequestJson")]
struct ReadTarget(String);

impl TryFrom<RequestJson> for ReadTarget {
    type Error = &'static str;

    fn try_from(raw: RequestJson) -> Result<Self, Self::Error> {
        let value = raw.as_value();
        if let Some(text) = value.as_str() {
            return Ok(Self(trim(text).to_owned()));
        }
        as_number(value)
            .map(|number| Self(number_to_string(number)))
            .ok_or("expected a string or number")
    }
}

pub fn create_chat_read_routes(
    registry: &Rc<ChatRegistry>,
    clock: Rc<dyn Clock>,
) -> RouteMap<Route> {
    let registry = registry.clone();
    let read = Route::new(Default::default(), move |request, _, context| {
        let (registry, clock) = (registry.clone(), clock.clone());
        async move {
            let body = read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            match context
                .workspace_write(async move { mark_read(&registry, clock.as_ref(), body) })
                .await
            {
                Ok(response) => Ok(response),
                Err(error) => RouteError::reported(error).into_response(),
            }
        }
    })
    .workspace_mutation();
    RouteMap::from([("/api/v1/chats/read".into(), [(Method::POST, read)].into())])
}

fn mark_read(
    registry: &Rc<ChatRegistry>,
    clock: &dyn Clock,
    body: Option<MarkReadBody>,
) -> RouteResult {
    let body = body.ok_or_else(|| DomainError::new_validation("Request body must not be null"))?;
    let entries = body.entries.unwrap_or_default();
    if entries.iter().any(Option::is_none) {
        return Err(DomainError::new(
            ErrorCode::INTERNAL_ERROR,
            "Internal server error",
            500,
            true,
        )
        .into());
    }
    let mut results = Vec::new();
    if !entries.is_empty() {
        let now = to_iso_string(clock.now_ms())?;
        for entry in entries.into_iter().flatten() {
            let Some(ReadTarget(id)) = entry.chat_id else {
                continue;
            };
            if id.is_empty() {
                continue;
            }
            let Some(session) = registry.get_chat(&id) else {
                continue;
            };
            let read = session.last_read_at.as_deref();
            let merged = read
                .filter(|read| utf16::cmp(read, &now).is_gt())
                .unwrap_or(&now);
            if read != Some(merged) {
                registry.update_chat(
                    &id,
                    ChatRegistryPatch {
                        last_read_at: Some(OptionalNullable::some(merged.to_owned())),
                        ..Default::default()
                    },
                )?;
            }
            results.push(MarkChatsReadEntry {
                chat_id: ChatId::parse_str(&id)?,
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
