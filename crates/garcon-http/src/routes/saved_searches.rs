//! Ports `legacy/server/controller/routes/saved-searches.ts`.

use std::rc::Rc;

use garcon_base::{
    domain_error::DomainError,
    errors::{ErrorInput, js_string},
};
use garcon_contract::error_codes::ErrorCode;
use garcon_js::{Clock, clock::to_iso_string, json::as_number, trim};
use garcon_stores::settings::{LocalSettingsStore, SavedChatSearch, SavedSearchPatch};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResponse, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
};

pub fn create_saved_search_routes(
    settings: &Rc<LocalSettingsStore>,
    clock: Rc<dyn Clock>,
) -> RouteMap<Route> {
    create_saved_search_routes_with_id(settings, clock, Rc::new(|| Uuid::new_v4().to_string()))
}

fn create_saved_search_routes_with_id(
    settings: &Rc<LocalSettingsStore>,
    clock: Rc<dyn Clock>,
    new_id: Rc<dyn Fn() -> String>,
) -> RouteMap<Route> {
    let read = {
        let settings = settings.clone();
        Route::new(Default::default(), move |_, _, _| {
            let saved_searches = settings.saved_searches();
            async move {
                Ok(json_response(
                    StatusCode::OK,
                    &SavedSearches { saved_searches },
                )?)
            }
        })
    };
    let mutation = |action| {
        let (settings, clock, new_id) = (settings.clone(), clock.clone(), new_id.clone());
        Route::new(Default::default(), move |request, url, _| {
            let (settings, clock, new_id) = (settings.clone(), clock.clone(), new_id.clone());
            async move {
                let body = if matches!(action, Mutation::Remove) {
                    Value::Null
                } else {
                    read_json_body(request).await?
                };
                let id = url
                    .query_pairs()
                    .find_map(|(key, value)| (key == "id").then_some(value));
                match mutate(
                    &settings,
                    clock.as_ref(),
                    new_id.as_ref(),
                    action,
                    &body,
                    id.as_deref(),
                )
                .await
                {
                    Ok(response) => Ok(response),
                    Err(error) => unknown_error_response(error.as_ref()),
                }
            }
        })
        .workspace_mutation()
    };
    RouteMap::from([
        (
            "/api/v1/app/saved-searches".into(),
            [
                (Method::GET, read),
                (Method::POST, mutation(Mutation::Create)),
                (Method::PUT, mutation(Mutation::Update)),
                (Method::DELETE, mutation(Mutation::Remove)),
            ]
            .into(),
        ),
        (
            "/api/v1/app/saved-searches/reorder".into(),
            [(Method::PUT, mutation(Mutation::Reorder))].into(),
        ),
    ])
}

#[derive(Clone, Copy)]
enum Mutation {
    Create,
    Update,
    Remove,
    Reorder,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedSearches {
    saved_searches: Vec<SavedChatSearch>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedSearchMutation {
    success: bool,
    saved_search: SavedChatSearch,
}

#[derive(Serialize)]
struct Success {
    success: bool,
}

async fn mutate(
    settings: &Rc<LocalSettingsStore>,
    clock: &dyn Clock,
    new_id: &dyn Fn() -> String,
    action: Mutation,
    body: &Value,
    query_id: Option<&str>,
) -> RouteResult {
    match action {
        Mutation::Create => create(settings, clock, new_id, body).await,
        Mutation::Update => update(settings, clock, body).await,
        Mutation::Remove => {
            let Some(id) = query_id.filter(|id| !id.is_empty()) else {
                return Ok(bad_request("id query parameter is required"));
            };
            if !settings.remove_saved_search(id.into()).await? {
                return Ok(not_found());
            }
            Ok(json_response(StatusCode::OK, &Success { success: true })?)
        }
        Mutation::Reorder => {
            if body.is_null() {
                return Err(DomainError::new_validation("Request body must not be null").into());
            }
            if let Err(message) = settings
                .reorder_saved_searches(&body["oldOrder"], &body["newOrder"])
                .await?
            {
                return Ok(route_error(
                    message,
                    400.0,
                    Some("ORDER_INVALID_INPUT"),
                    None,
                ));
            }
            Ok(json_response(StatusCode::OK, &Success { success: true })?)
        }
    }
}

async fn create(
    settings: &Rc<LocalSettingsStore>,
    clock: &dyn Clock,
    new_id: &dyn Fn() -> String,
    body: &Value,
) -> RouteResult {
    let Some(query) = body["query"]
        .as_str()
        .map(trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(bad_request("query is required"));
    };
    let title = body["title"]
        .as_str()
        .map(trim)
        .filter(|value| !value.is_empty());
    let [
        show_as_sidebar_pill,
        show_in_sidebar_menu,
        show_in_search_dialog,
    ] = visibility_patch(body).map(|flag| flag.unwrap_or_default());
    if !(show_as_sidebar_pill || show_in_sidebar_menu || show_in_search_dialog) {
        return Ok(bad_request("at least one visibility option is required"));
    }
    let now = to_iso_string(clock.now_ms())?;
    let saved_search = settings
        .add_saved_search(SavedChatSearch {
            id: new_id(),
            title: title.map(str::to_owned),
            query: query.into(),
            show_as_sidebar_pill,
            show_in_sidebar_menu,
            show_in_search_dialog,
            created_at: now.clone(),
            updated_at: now,
        })
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &SavedSearchMutation {
            success: true,
            saved_search,
        },
    )?)
}

async fn update(settings: &Rc<LocalSettingsStore>, clock: &dyn Clock, body: &Value) -> RouteResult {
    let id = coerced_nonempty_string(&body["id"]);
    if id.is_empty() {
        return Ok(bad_request("id is required"));
    }
    let query = body["query"].as_str().map(trim);
    if query == Some("") {
        return Ok(bad_request("query must not be empty"));
    }
    let title = body["title"]
        .as_str()
        .map(trim)
        .map(|title| (!title.is_empty()).then(|| title.to_owned()));
    let [
        show_as_sidebar_pill,
        show_in_sidebar_menu,
        show_in_search_dialog,
    ] = visibility_patch(body);
    let Some(existing) = settings
        .saved_searches()
        .into_iter()
        .find(|entry| entry.id == id)
    else {
        return Ok(not_found());
    };
    if !(show_as_sidebar_pill.unwrap_or(existing.show_as_sidebar_pill)
        || show_in_sidebar_menu.unwrap_or(existing.show_in_sidebar_menu)
        || show_in_search_dialog.unwrap_or(existing.show_in_search_dialog))
    {
        return Ok(bad_request("at least one visibility option is required"));
    }
    let saved_search = settings
        .update_saved_search(
            id,
            SavedSearchPatch {
                title,
                query: query.map(str::to_owned),
                show_as_sidebar_pill,
                show_in_sidebar_menu,
                show_in_search_dialog,
                updated_at: Some(to_iso_string(clock.now_ms())?),
            },
        )
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &SavedSearchMutation {
            success: true,
            saved_search,
        },
    )?)
}

fn visibility_patch(body: &Value) -> [Option<bool>; 3] {
    [
        "showAsSidebarPill",
        "showInSidebarMenu",
        "showInSearchDialog",
    ]
    .map(|key| body[key].as_bool())
}

fn coerced_nonempty_string(value: &Value) -> String {
    if matches!(value, Value::Null | Value::Bool(false)) || as_number(value) == Some(0.0) {
        return String::new();
    }
    trim(&js_string(ErrorInput::Json(value))).to_owned()
}

fn bad_request(message: &'static str) -> RouteResponse {
    route_error(message, 400.0, None, None)
}

fn not_found() -> RouteResponse {
    route_error(
        "Saved search not found",
        404.0,
        Some(ErrorCode::SAVED_SEARCH_NOT_FOUND.as_str()),
        None,
    )
}

#[cfg(test)]
mod tests;
