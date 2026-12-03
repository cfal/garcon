//! Ports `server/legacy/server/controller/routes/chat-tags.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::chat_board_error::as_chat_board_error;
use garcon_chats::chat_tag_mutation_service::ChatTagMutationService;
use garcon_contract::{
    chat_boards::{ChatBoardCatalog, is_chat_board_id},
    chat_tag_mutations::{
        ApplyChatTagDeltaRequest, CHAT_TAG_ERROR_CODES, ChatTagTransitionTarget,
        ReplaceChatTagsRequest, TransitionChatTagsRequest,
    },
    chat_tags_contracts::{SetChatTagsRequest, parse_set_chat_tags_request},
    tags::normalize_tags,
};
use garcon_js::{is_safe_integer, json::as_number, trim};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResponse, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
};

#[derive(Clone, Copy)]
enum Mutation {
    Set,
    Replace,
    Delta,
    Transition,
}

pub fn create_chat_tag_routes(service: &Rc<ChatTagMutationService>) -> RouteMap<Route> {
    let recovery = {
        let service = service.clone();
        Route::new(Default::default(), move |_, url, context| {
            let service = service.clone();
            async move {
                let mut id = None;
                for (key, value) in url.query_pairs() {
                    if key != "chatId" {
                        return Ok(validation_error("chatId is required"));
                    }
                    id.get_or_insert(value);
                }
                let Some(id) = id else {
                    return Ok(validation_error("chatId is required"));
                };
                let id = trim(&id);
                if id.is_empty() {
                    return Ok(validation_error("chatId is required"));
                }
                let id = id.to_owned();
                context
                    .workspace_write(async move { reply(service.recover(&id).await) })
                    .await
            }
        })
        .workspace_mutation()
    };
    let mutation = |kind| {
        let service = service.clone();
        mutation_route(kind, async move |mutation| match mutation {
            TagWrite::Set(input) => reply(service.set(input).await),
            TagWrite::Replace(input) => reply(service.replace(input).await),
            TagWrite::Delta(input) => reply(service.apply_delta(input).await),
            TagWrite::Transition(input) => reply(service.transition(input).await),
        })
    };
    RouteMap::from([
        (
            "/api/v1/chats/tags".into(),
            [
                (Method::PUT, mutation(Mutation::Set)),
                (Method::GET, recovery),
                (Method::PATCH, mutation(Mutation::Replace)),
            ]
            .into(),
        ),
        (
            "/api/v1/chats/tags/delta".into(),
            [(Method::PATCH, mutation(Mutation::Delta))].into(),
        ),
        (
            "/api/v1/chats/tag-transition".into(),
            [(Method::POST, mutation(Mutation::Transition))].into(),
        ),
    ])
}

enum TagWrite {
    Set(SetChatTagsRequest),
    Replace(ReplaceChatTagsRequest),
    Delta(ApplyChatTagDeltaRequest),
    Transition(TransitionChatTagsRequest),
}

fn mutation_route(
    kind: Mutation,
    mutate: impl AsyncFn(TagWrite) -> RouteResult + 'static,
) -> Route {
    let mutate = Rc::new(mutate);
    Route::new(Default::default(), move |request, _, context| {
        let mutate = mutate.clone();
        async move {
            let body = read_json_body(request).await?;
            let parsed = match kind {
                Mutation::Set => parse_set_chat_tags_request(&body)
                    .map(TagWrite::Set)
                    .ok_or("chatId and tags are required"),
                Mutation::Replace => replace_request(&body)
                    .map(TagWrite::Replace)
                    .ok_or("chatId, expectedTags, and tags are required"),
                Mutation::Delta => delta_request(&body)
                    .map(TagWrite::Delta)
                    .ok_or("chatId and at least one tag change are required"),
                Mutation::Transition => transition_request(&body)
                    .map(TagWrite::Transition)
                    .ok_or("The chat transition request is invalid"),
            };
            match parsed {
                Ok(input) => {
                    context
                        .workspace_write(async move { mutate(input).await })
                        .await
                }
                Err(message) => Ok(validation_error(message)),
            }
        }
    })
    .workspace_mutation()
}

fn record_with_only_keys<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    value
        .as_object()
        .filter(|record| record.keys().all(|key| keys.contains(&key.as_str())))
}

fn chat_id(body: &Map<String, Value>) -> Option<String> {
    let id = trim(body.get("chatId")?.as_str()?);
    (!id.is_empty()).then(|| id.to_owned())
}

fn tags(value: &Value) -> Option<Vec<String>> {
    let raw = value.as_array()?;
    raw.iter()
        .all(Value::is_string)
        .then(|| normalize_tags(raw))
}

fn optional_tags(body: &Map<String, Value>, key: &str) -> Option<Option<Vec<String>>> {
    match body.get(key) {
        Some(value) => Some(Some(tags(value)?)),
        None => Some(None),
    }
}

fn board_id(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|_| is_chat_board_id(value))
        .map(str::to_owned)
}

fn replace_request(body: &Value) -> Option<ReplaceChatTagsRequest> {
    let body = record_with_only_keys(body, &["chatId", "expectedTags", "tags"])?;
    Some(ReplaceChatTagsRequest {
        chat_id: chat_id(body)?,
        expected_tags: tags(body.get("expectedTags")?)?,
        tags: tags(body.get("tags")?)?,
    })
}

fn delta_request(body: &Value) -> Option<ApplyChatTagDeltaRequest> {
    let body = record_with_only_keys(body, &["chatId", "addTags", "removeTags"])?;
    let add_tags = optional_tags(body, "addTags")?;
    let remove_tags = optional_tags(body, "removeTags")?;
    if add_tags.as_ref().is_none_or(Vec::is_empty) && remove_tags.as_ref().is_none_or(Vec::is_empty)
    {
        return None;
    }
    Some(ApplyChatTagDeltaRequest {
        chat_id: chat_id(body)?,
        add_tags,
        remove_tags,
    })
}

fn transition_request(body: &Value) -> Option<TransitionChatTagsRequest> {
    let body = record_with_only_keys(
        body,
        &[
            "chatId",
            "boardId",
            "sourceColumnId",
            "target",
            "expectedCatalogRevision",
            "expectedTags",
        ],
    )?;
    let expected_catalog_revision = as_number(body.get("expectedCatalogRevision")?)?;
    if !is_safe_integer(expected_catalog_revision) || expected_catalog_revision < 0.0 {
        return None;
    }
    Some(TransitionChatTagsRequest {
        chat_id: chat_id(body)?,
        board_id: board_id(body.get("boardId")?)?,
        source_column_id: board_id(body.get("sourceColumnId")?)?,
        target: transition_target(body.get("target")?)?,
        expected_catalog_revision: expected_catalog_revision as u64,
        expected_tags: tags(body.get("expectedTags")?)?,
    })
}

fn transition_target(value: &Value) -> Option<ChatTagTransitionTarget> {
    match value.get("kind")?.as_str()? {
        "none" => {
            record_with_only_keys(value, &["kind"])?;
            Some(ChatTagTransitionTarget::None)
        }
        "column" => {
            let body = record_with_only_keys(value, &["kind", "columnId", "selectedTargetTags"])?;
            Some(ChatTagTransitionTarget::Column {
                column_id: board_id(body.get("columnId")?)?,
                selected_target_tags: optional_tags(body, "selectedTargetTags")?,
            })
        }
        _ => None,
    }
}

fn validation_error(message: &'static str) -> RouteResponse {
    route_error(
        message,
        400.0,
        Some(CHAT_TAG_ERROR_CODES.validation_failed),
        Some(false),
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TagError<'a> {
    success: bool,
    error: &'a str,
    error_code: &'a str,
    retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_tags: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog: Option<&'a ChatBoardCatalog>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery_required: Option<bool>,
}

fn reply(result: Result<impl Serialize, Box<dyn Error>>) -> RouteResult {
    let error = match result {
        Ok(value) => return Ok(json_response(StatusCode::OK, &value)?),
        Err(error) => error,
    };
    if let Some(error) = as_chat_board_error(error.as_ref()) {
        return Ok(json_response(
            StatusCode::from_u16(error.status)?,
            &TagError {
                success: false,
                error: &error.message,
                error_code: &error.code,
                retryable: error.retryable,
                current_tags: error.current_tags.as_deref(),
                catalog: error.catalog.as_ref(),
                recovery_required: (error.code == CHAT_TAG_ERROR_CODES.save_unknown)
                    .then_some(true),
            },
        )?);
    }
    unknown_error_response(error.as_ref())
}

#[cfg(test)]
mod tests;
