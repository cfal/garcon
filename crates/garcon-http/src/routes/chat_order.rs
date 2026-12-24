use std::{future::Future, rc::Rc};

use garcon_base::{KeyedLock, event_loop::spawn_started};
use garcon_chats::{
    chat_order_ranking::build_entry_order_comparator, metadata_store::MetadataIndex,
    store::ChatRegistry,
};
use garcon_contract::{
    chat_order_contracts::{
        ChatOrderPlacement, ReorderChatErrorResponse, ReorderChatRequest, SetChatArchivedRequest,
        SetChatPinnedRequest, SortChatOrderRequest, SortChatOrderResponse,
    },
    chat_order_sort::ChatOrderSortKey,
    error_codes::ErrorCode,
    strict_json,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::execution_errors::server_shutting_down_error;
use garcon_interface::domain_error::AssertAuthority;
use garcon_stores::settings::{ChatOrderStateMutationResult, FailedChatReorder, SettingsStore};
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult, own_detached_route},
    json_route::json_response,
    route_error::RouteError,
    route_request::RouteRequest,
};

use super::executor_target::query_value;

pub struct ChatOrderRoutes {
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub pending: TaskTracker,
    pub cancel_lock_waits: CancellationToken,
}

#[derive(Clone, Copy)]
enum OrderGroup {
    Pinned,
    Archived,
}

impl ChatOrderRoutes {
    pub fn routes(self: Rc<Self>) -> RouteMap<Route> {
        let toggle = |group| {
            json_order_route(self.clone(), move |routes, body, request, _| {
                let query_chat_id = query_chat_id(request);
                async move { routes.toggle(group, &body, query_chat_id).await }
            })
        };
        let set = |group| {
            json_order_route(self.clone(), move |routes, body, _, authority| async move {
                routes.set_state(group, &body, authority).await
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
                    json_order_route(self.clone(), |routes, body, _, _| async move {
                        routes.reorder(&body).await
                    }),
                )]
                .into(),
            ),
            (
                "/api/v1/chats/sort".into(),
                [(
                    Method::POST,
                    json_order_route(self, |routes, body, _, _| async move {
                        routes.sort(&body).await
                    }),
                )]
                .into(),
            ),
        ])
    }

    async fn toggle(
        self: Rc<Self>,
        group: OrderGroup,
        body: &Value,
        query_chat_id: Option<String>,
    ) -> RouteResult {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ToggleRequest {
            chat_id: NonEmptyTrimmedString,
        }
        let chat_id = strict_json::decode::<ToggleRequest>(body)
            .ok()
            .map(|input| input.chat_id.into_string())
            .or(query_chat_id);
        let Some(chat_id) = chat_id else {
            return validation("chatId is required").into_response();
        };
        let pending = self.pending.clone();
        let toggle = async move {
            self.chat_mutation_lock
                .run_exclusive(
                    &format!("chat:{chat_id}"),
                    || async {
                        let known = match group {
                            OrderGroup::Pinned => self.registry.has_entry(&chat_id),
                            OrderGroup::Archived => self.registry.has_chat(&chat_id),
                        };
                        if !known {
                            return missing_chat("Session not found").into_response();
                        }
                        if !self.registry.has_chat(&chat_id) && self.settings.is_archived(&chat_id)
                        {
                            return validation("Archived runs cannot be pinned").into_response();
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
                    Some(&self.cancel_lock_waits),
                )
                .await
                .map_err(|_| server_shutting_down_error())?
        };
        spawn_started(pending.track_future(own_detached_route("http.chat_order.toggle", toggle)))
            .await?
    }

    async fn set_state(
        &self,
        group: OrderGroup,
        body: &Value,
        authority: Option<AssertAuthority>,
    ) -> RouteResult {
        let registry = self.registry.clone();
        let result = match group {
            OrderGroup::Pinned => {
                let Ok(input) = strict_json::decode::<SetChatPinnedRequest>(body) else {
                    return validation("Invalid desired pinned state").into_response();
                };
                let settings = self.settings.clone();
                self.settings
                    .set_pinned_with_authority(
                        input.chat_id,
                        input.is_pinned,
                        move |id| {
                            registry.has_chat(id)
                                || (registry.has_entry(id) && !settings.is_archived(id))
                        },
                        authority,
                    )
                    .await?
            }
            OrderGroup::Archived => {
                let Ok(input) = strict_json::decode::<SetChatArchivedRequest>(body) else {
                    return validation("Invalid desired archived state").into_response();
                };
                self.settings
                    .set_archived_with_authority(
                        input.chat_id,
                        input.is_archived,
                        move |id| registry.has_chat(id),
                        authority,
                    )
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
        let Ok(request) = strict_json::decode::<ReorderChatRequest>(body) else {
            return validation("Invalid chat reorder request").into_response();
        };
        if !self.registry.has_entry(&request.chat_id) {
            return missing_chat("Chat not found").into_response();
        }
        if let ChatOrderPlacement::Relative(relative) = &request.placement
            && !self.registry.has_entry(&relative.reference_chat_id)
        {
            return missing_chat("Reference chat not found").into_response();
        }
        let registry = self.registry.clone();
        match self
            .settings
            .reorder_chat(request, move |id| registry.has_entry(id))
            .await?
        {
            Ok(response) => Ok(json_response(StatusCode::OK, &response)?),
            Err(failure) => refused(failure),
        }
    }

    async fn sort(self: Rc<Self>, body: &Value) -> RouteResult {
        let Ok(request) = strict_json::decode::<SortChatOrderRequest>(body) else {
            return validation("Invalid chat order sort request").into_response();
        };
        let metadata = self.metadata.validated_metadata();
        let reverse_pinned = request.sort_key == ChatOrderSortKey::Activity
            && self.settings.snapshot().ui["pinnedInsertPosition"].as_str() == Some("bottom");
        let pending = self.pending.clone();
        let sort = async move {
            let compare = build_entry_order_comparator(request.sort_key, &metadata);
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
        };
        spawn_started(pending.track_future(own_detached_route("http.chat_order.sort", sort)))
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

fn validation(message: &'static str) -> RouteError {
    RouteError::envelope(
        StatusCode::BAD_REQUEST,
        ErrorCode::VALIDATION_FAILED.as_str(),
        message,
        false,
    )
}

fn missing_chat(message: &'static str) -> RouteError {
    RouteError::envelope(
        StatusCode::NOT_FOUND,
        ErrorCode::SESSION_NOT_FOUND.as_str(),
        message,
        false,
    )
}

fn refused(failure: FailedChatReorder) -> RouteResult {
    Ok(json_response(
        StatusCode::from_u16(failure.status)?,
        &ReorderChatErrorResponse::new(failure.error, failure.error_code, false, None),
    )?)
}

fn query_chat_id(request: &RouteRequest) -> Option<String> {
    query_value(request, "chatId")
        .map(|id| garcon_js::trim(&id).to_owned())
        .filter(|id| !id.is_empty())
}

fn json_order_route<F>(
    routes: Rc<ChatOrderRoutes>,
    handler: impl Fn(Rc<ChatOrderRoutes>, Value, &RouteRequest, Option<AssertAuthority>) -> F
    + Copy
    + 'static,
) -> Route
where
    F: Future<Output = RouteResult> + 'static,
{
    Route::shared(Default::default(), move |mut request, context| {
        let routes = routes.clone();
        async move {
            let body = request.read_json_body().await?;
            let work = handler(routes, body, &request, context.executor_authority());
            context
                .workspace_write(async move {
                    match work.await {
                        Ok(reply) => Ok(reply),
                        Err(error) => RouteError::reported(error).into_response(),
                    }
                })
                .await
        }
    })
    .workspace_mutation()
}
