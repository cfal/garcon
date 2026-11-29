//! Orders chats through the durable settings owner.

use std::{error::Error, future::Future, rc::Rc};

use garcon_base::{
    KeyedLock,
    errors::ErrorInput,
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_chats::{
    chat_order_ranking::build_chat_order_comparator, metadata_store::MetadataIndex,
    store::ChatRegistry,
};
use garcon_contract::{
    chat_order_contracts::{
        ChatOrderPlacement, ReorderChatErrorResponse, SortChatOrderResponse,
        parse_reorder_chat_request, parse_set_chat_archived_request, parse_set_chat_pinned_request,
        parse_sort_chat_order_request,
    },
    chat_order_sort::ChatOrderSortKey,
    error_codes::ErrorCode,
};
use garcon_stores::settings::{ChatOrderStateMutationResult, FailedChatReorder, SettingsStore};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::Value;
use tokio_util::task::TaskTracker;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::{malformed_json_response, route_error},
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::executor_target::query_value;

pub struct ChatOrderRoutes {
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub pending: TaskTracker,
}

#[derive(Clone, Copy)]
enum OrderGroup {
    Pinned,
    Archived,
}

impl ChatOrderRoutes {
    pub fn routes(self: Rc<Self>) -> RouteMap<Route> {
        let toggle = |group| {
            json_order_route(self.clone(), move |routes, body, url| async move {
                routes.toggle(group, &body, &url).await
            })
        };
        let set = |group| {
            json_order_route(self.clone(), move |routes, body, _| async move {
                routes.set_state(group, &body).await
            })
        };
        RouteMap::from([
            (
                "/api/v1/chats/archive".into(),
                [
                    (Method::POST, toggle(OrderGroup::Archived)),
                    (Method::PUT, set(OrderGroup::Archived)),
                ]
                .into(),
            ),
            (
                "/api/v1/chats/pin".into(),
                [
                    (Method::POST, toggle(OrderGroup::Pinned)),
                    (Method::PUT, set(OrderGroup::Pinned)),
                ]
                .into(),
            ),
            (
                "/api/v1/chats/reorder".into(),
                [(
                    Method::POST,
                    json_order_route(self.clone(), |routes, body, _| async move {
                        routes.reorder(&body).await
                    }),
                )]
                .into(),
            ),
            (
                "/api/v1/chats/sort".into(),
                [(
                    Method::POST,
                    json_order_route(
                        self,
                        |routes, body, _| async move { routes.sort(&body).await },
                    ),
                )]
                .into(),
            ),
        ])
    }

    async fn toggle(self: Rc<Self>, group: OrderGroup, body: &Value, url: &Url) -> RouteResult {
        let chat_id = body["chatId"]
            .as_str()
            .map(garcon_js::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                query_value(url, "chatId")
                    .map(|id| garcon_js::trim(&id).to_owned())
                    .filter(|id| !id.is_empty())
            });
        let Some(chat_id) = chat_id else {
            return Ok(route_error("chatId is required", 400.0, None, None));
        };
        // Keeps the chat lock through the settings write if the requester disconnects.
        self.pending
            .clone()
            .spawn_local(async move {
                self.chat_mutation_lock
                    .run_exclusive(
                        &format!("chat:{chat_id}"),
                        || async {
                            if !self.registry.has_chat(&chat_id) {
                                return Ok(missing_chat("Session not found"));
                            }
                            let result = match group {
                                OrderGroup::Pinned => ToggledOrder::Pinned {
                                    success: true,
                                    is_pinned: self.settings.toggle_pin(&chat_id).await?,
                                },
                                OrderGroup::Archived => ToggledOrder::Archived {
                                    success: true,
                                    is_archived: self.settings.toggle_archive(&chat_id).await?,
                                },
                            };
                            Ok(json_response(StatusCode::OK, &result)?)
                        },
                        None,
                    )
                    .await?
            })
            .await?
    }

    async fn set_state(&self, group: OrderGroup, body: &Value) -> RouteResult {
        let registry = self.registry.clone();
        let result = match group {
            OrderGroup::Pinned => {
                let Some(input) = parse_set_chat_pinned_request(body) else {
                    return Ok(validation("Invalid desired pinned state"));
                };
                self.settings
                    .set_pinned(input.chat_id, input.is_pinned, move |id| {
                        registry.has_chat(id)
                    })
                    .await?
            }
            OrderGroup::Archived => {
                let Some(input) = parse_set_chat_archived_request(body) else {
                    return Ok(validation("Invalid desired archived state"));
                };
                self.settings
                    .set_archived(input.chat_id, input.is_archived, move |id| {
                        registry.has_chat(id)
                    })
                    .await?
            }
        };
        match result {
            ChatOrderStateMutationResult::Saved(response) => {
                Ok(json_response(StatusCode::OK, &response)?)
            }
            ChatOrderStateMutationResult::Failed(failure) => refused(failure),
        }
    }

    async fn reorder(&self, body: &Value) -> RouteResult {
        let Some(request) = parse_reorder_chat_request(body) else {
            return Ok(validation("Invalid chat reorder request"));
        };
        if !self.registry.has_chat(&request.chat_id) {
            return Ok(missing_chat("Chat not found"));
        }
        if let ChatOrderPlacement::Relative(relative) = &request.placement
            && !self.registry.has_chat(&relative.reference_chat_id)
        {
            return Ok(missing_chat("Reference chat not found"));
        }
        let registry = self.registry.clone();
        match self
            .settings
            .reorder_chat(request, move |id| registry.has_chat(id))
            .await?
        {
            Ok(response) => Ok(json_response(StatusCode::OK, &response)?),
            Err(failure) => refused(failure),
        }
    }

    async fn sort(self: Rc<Self>, body: &Value) -> RouteResult {
        let Some(request) = parse_sort_chat_order_request(body) else {
            return Ok(validation("Invalid chat order sort request"));
        };
        let metadata = self.metadata.list_all_chat_metadata();
        let reverse_pinned = request.sort_key == ChatOrderSortKey::Activity
            && self.settings.snapshot().ui["pinnedInsertPosition"].as_str() == Some("bottom");
        self.pending
            .clone()
            .spawn_local(async move {
                let compare = build_chat_order_comparator(request.sort_key, &metadata);
                let compare_pinned = |left: &str, right: &str| compare(right, left);
                let changed = self
                    .settings
                    .sort_chat_order(
                        &compare,
                        if reverse_pinned {
                            Some(&compare_pinned)
                        } else {
                            None
                        },
                    )
                    .await?;
                Ok(json_response(
                    StatusCode::OK,
                    &SortChatOrderResponse {
                        success: true,
                        sort_key: request.sort_key,
                        changed,
                    },
                )?)
            })
            .await?
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum ToggledOrder {
    Pinned {
        success: bool,
        #[serde(rename = "isPinned")]
        is_pinned: bool,
    },
    Archived {
        success: bool,
        #[serde(rename = "isArchived")]
        is_archived: bool,
    },
}

fn validation(message: &'static str) -> crate::http_route_types::RouteResponse {
    route_error(
        message,
        400.0,
        Some(ErrorCode::VALIDATION_FAILED.as_str()),
        Some(false),
    )
}

fn missing_chat(message: &'static str) -> crate::http_route_types::RouteResponse {
    route_error(
        message,
        404.0,
        Some(ErrorCode::SESSION_NOT_FOUND.as_str()),
        Some(false),
    )
}

fn refused(failure: FailedChatReorder) -> RouteResult {
    Ok(json_response(
        StatusCode::from_u16(failure.status)?,
        &ReorderChatErrorResponse::new(failure.error, failure.error_code, false, None),
    )?)
}

fn json_order_route<F>(
    routes: Rc<ChatOrderRoutes>,
    handler: impl Fn(Rc<ChatOrderRoutes>, Value, Url) -> F + Copy + 'static,
) -> Route
where
    F: Future<Output = RouteResult> + 'static,
{
    Route::new(Default::default(), move |request, url, _| {
        let routes = routes.clone();
        async move {
            let body = match parse_json_body(request).await {
                Ok(body) => body,
                Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                Err(JsonBodyError::Read(error)) => return Err::<_, Box<dyn Error>>(error),
            };
            match handler(routes, body, url).await {
                Ok(reply) => Ok(reply),
                Err(error) => Ok(json_error_from_unknown(
                    ErrorInput::Error(error.as_ref()),
                    None,
                    None,
                    None,
                )?
                .map(Some)),
            }
        }
    })
}
