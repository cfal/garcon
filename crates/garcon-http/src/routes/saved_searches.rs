use std::rc::Rc;

use garcon_contract::{
    error_codes::ErrorCode, request_json::RequestJson, trimmed_string::NonEmptyTrimmedString,
};
use garcon_js::{Clock, clock::to_iso_string, trim};
use garcon_stores::settings::{SavedChatSearch, SavedSearchPatch, SettingsStore};
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
    route_error::RouteError,
};

pub fn create_saved_search_routes(
    settings: &Rc<SettingsStore>,
    clock: Rc<dyn Clock>,
) -> RouteMap<Route> {
    create_saved_search_routes_with_id(settings, clock, Rc::new(|| Uuid::new_v4().to_string()))
}

fn create_saved_search_routes_with_id(
    settings: &Rc<SettingsStore>,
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
                let id = url
                    .query_pairs()
                    .find_map(|(key, value)| (key == "id").then_some(value));
                let request = SavedSearchRequest::read(action, request).await?;
                match mutate(
                    &settings,
                    clock.as_ref(),
                    new_id.as_ref(),
                    request,
                    id.as_deref(),
                )
                .await
                {
                    Ok(response) => Ok(response),
                    Err(error) => RouteError::reported(error).into_response(),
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

enum SavedSearchRequest {
    Create(CreateSavedSearchRequest),
    Update(UpdateSavedSearchRequest),
    Remove,
    Reorder(ReorderSavedSearchesRequest),
}

impl SavedSearchRequest {
    async fn read(
        action: Mutation,
        request: HttpRequest,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let code = ErrorCode::VALIDATION_FAILED.as_str();
        Ok(match action {
            Mutation::Create => Self::Create(read_json_request(request, code).await?),
            Mutation::Update => Self::Update(read_json_request(request, code).await?),
            Mutation::Remove => Self::Remove,
            Mutation::Reorder => Self::Reorder(read_json_request(request, code).await?),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSavedSearchRequest {
    query: NonEmptyTrimmedString,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    show_as_sidebar_pill: Option<bool>,
    #[serde(default)]
    show_in_sidebar_menu: Option<bool>,
    #[serde(default)]
    show_in_search_dialog: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSavedSearchRequest {
    id: NonEmptyTrimmedString,
    #[serde(default)]
    query: Option<NonEmptyTrimmedString>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    show_as_sidebar_pill: Option<bool>,
    #[serde(default)]
    show_in_sidebar_menu: Option<bool>,
    #[serde(default)]
    show_in_search_dialog: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReorderSavedSearchesRequest {
    #[serde(default)]
    old_order: Option<RequestJson>,
    #[serde(default)]
    new_order: Option<RequestJson>,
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
    settings: &Rc<SettingsStore>,
    clock: &dyn Clock,
    new_id: &dyn Fn() -> String,
    request: SavedSearchRequest,
    query_id: Option<&str>,
) -> RouteResult {
    match request {
        SavedSearchRequest::Create(request) => create(settings, clock, new_id, request).await,
        SavedSearchRequest::Update(request) => update(settings, clock, request).await,
        SavedSearchRequest::Remove => {
            let Some(id) = query_id.filter(|id| !id.is_empty()) else {
                return bad_request("id query parameter is required").into_response();
            };
            if !settings.remove_saved_search(id.into()).await? {
                return not_found().into_response();
            }
            Ok(json_response(StatusCode::OK, &Success { success: true })?)
        }
        SavedSearchRequest::Reorder(request) => {
            if let Err(message) = settings
                .reorder_saved_searches(
                    order_value(request.old_order.as_ref()),
                    order_value(request.new_order.as_ref()),
                )
                .await?
            {
                return RouteError::envelope(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::ORDER_INVALID_INPUT.as_str(),
                    message,
                    false,
                )
                .into_response();
            }
            Ok(json_response(StatusCode::OK, &Success { success: true })?)
        }
    }
}

fn order_value(order: Option<&RequestJson>) -> &Value {
    order.map_or(&Value::Null, RequestJson::as_value)
}

async fn create(
    settings: &Rc<SettingsStore>,
    clock: &dyn Clock,
    new_id: &dyn Fn() -> String,
    request: CreateSavedSearchRequest,
) -> RouteResult {
    let [
        show_as_sidebar_pill,
        show_in_sidebar_menu,
        show_in_search_dialog,
    ] = [
        request.show_as_sidebar_pill,
        request.show_in_sidebar_menu,
        request.show_in_search_dialog,
    ]
    .map(Option::unwrap_or_default);
    if !(show_as_sidebar_pill || show_in_sidebar_menu || show_in_search_dialog) {
        return bad_request("at least one visibility option is required").into_response();
    }
    let now = to_iso_string(clock.now_ms())?;
    let saved_search = settings
        .add_saved_search(SavedChatSearch {
            id: new_id(),
            title: request.title.as_deref().and_then(non_blank_title),
            query: request.query.into_string(),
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

async fn update(
    settings: &Rc<SettingsStore>,
    clock: &dyn Clock,
    request: UpdateSavedSearchRequest,
) -> RouteResult {
    let id = request.id.into_string();
    let (show_as_sidebar_pill, show_in_sidebar_menu, show_in_search_dialog) = (
        request.show_as_sidebar_pill,
        request.show_in_sidebar_menu,
        request.show_in_search_dialog,
    );
    let Some(existing) = settings
        .saved_searches()
        .into_iter()
        .find(|entry| entry.id == id)
    else {
        return not_found().into_response();
    };
    if !(show_as_sidebar_pill.unwrap_or(existing.show_as_sidebar_pill)
        || show_in_sidebar_menu.unwrap_or(existing.show_in_sidebar_menu)
        || show_in_search_dialog.unwrap_or(existing.show_in_search_dialog))
    {
        return bad_request("at least one visibility option is required").into_response();
    }
    let saved_search = settings
        .update_saved_search(
            id,
            SavedSearchPatch {
                title: request.title.as_deref().map(non_blank_title),
                query: request.query.map(NonEmptyTrimmedString::into_string),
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

fn non_blank_title(title: &str) -> Option<String> {
    Some(trim(title))
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
}

fn bad_request(message: &'static str) -> RouteError {
    RouteError::envelope(
        StatusCode::BAD_REQUEST,
        ErrorCode::VALIDATION_FAILED.as_str(),
        message,
        false,
    )
}

fn not_found() -> RouteError {
    RouteError::envelope(
        StatusCode::NOT_FOUND,
        ErrorCode::SAVED_SEARCH_NOT_FOUND.as_str(),
        "Saved search not found",
        false,
    )
}

#[cfg(test)]
mod tests;
