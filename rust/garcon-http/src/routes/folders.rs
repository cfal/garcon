//! Ports `server/controller/routes/folders.ts`.

use std::{error::Error, rc::Rc};

use garcon_base::{
    errors::{ErrorInput, js_string},
    http_body::{JsonBodyError, parse_json_body},
    http_error::json_error_from_unknown,
};
use garcon_contract::error_codes::ErrorCode;
use garcon_js::{Clock, clock::to_iso_string, json::as_number, trim};
use garcon_stores::settings::{ChatFolder, FolderPatch, SettingsStore, sanitize_folder_filter};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::{
    compose_routes::RouteMap,
    http_route::{malformed_json_response, route_error},
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::executor_target::query_value;

#[derive(Clone, Copy)]
enum Mutation {
    Create,
    Update,
    Remove,
}

#[derive(Serialize)]
struct Folders {
    folders: Vec<ChatFolder>,
}

#[derive(Serialize)]
struct FolderMutation {
    success: bool,
    folder: ChatFolder,
}

#[derive(Serialize)]
struct Success {
    success: bool,
}

pub fn create_folder_routes(settings: &Rc<SettingsStore>, clock: Rc<dyn Clock>) -> RouteMap<Route> {
    let read = Route::new(Default::default(), {
        let settings = settings.clone();
        move |_, _, _| {
            let folders = settings.folders();
            async move { Ok(json_response(StatusCode::OK, &Folders { folders })?) }
        }
    });
    let mutation = |operation| {
        let (settings, clock) = (settings.clone(), clock.clone());
        Route::new(Default::default(), move |request, url, _| {
            let (settings, clock) = (settings.clone(), clock.clone());
            async move {
                let body = if matches!(operation, Mutation::Remove) {
                    Value::Null
                } else {
                    match parse_json_body(request).await {
                        Ok(body) => body,
                        Err(JsonBodyError::Malformed(_)) => return Ok(malformed_json_response()),
                        Err(JsonBodyError::Read(error)) => return Err::<_, Box<dyn Error>>(error),
                    }
                };
                match mutate(&settings, clock.as_ref(), operation, &body, &url).await {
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
    };
    RouteMap::from([(
        "/api/v1/app/folders".into(),
        [
            (Method::GET, read),
            (Method::POST, mutation(Mutation::Create)),
            (Method::PUT, mutation(Mutation::Update)),
            (Method::DELETE, mutation(Mutation::Remove)),
        ]
        .into(),
    )])
}

async fn mutate(
    settings: &Rc<SettingsStore>,
    clock: &dyn Clock,
    operation: Mutation,
    body: &Value,
    url: &Url,
) -> RouteResult {
    let folder = match operation {
        Mutation::Create => {
            let name = coerced_text(&body["name"]);
            if name.is_empty() {
                return Ok(route_error("name is required", 400.0, None, None));
            }
            settings
                .add_folder(ChatFolder {
                    id: Uuid::new_v4().to_string(),
                    name,
                    filter: sanitize_folder_filter(&body["filter"]),
                    created_at: to_iso_string(clock.now_ms())?,
                })
                .await?
        }
        Mutation::Update => {
            let id = coerced_text(&body["id"]);
            if id.is_empty() {
                return Ok(route_error("id is required", 400.0, None, None));
            }
            let name = body["name"].as_str().map(trim);
            if name == Some("") {
                return Ok(route_error("name is required", 400.0, None, None));
            }
            let filter = &body["filter"];
            settings
                .update_folder(
                    id,
                    FolderPatch {
                        name: name.map(str::to_owned),
                        filter: matches!(filter, Value::Object(_) | Value::Array(_))
                            .then(|| sanitize_folder_filter(filter)),
                    },
                )
                .await?
        }
        Mutation::Remove => {
            let Some(id) = query_value(url, "id").filter(|id| !id.is_empty()) else {
                return Ok(route_error(
                    "id query parameter is required",
                    400.0,
                    None,
                    None,
                ));
            };
            if !settings.remove_folder(id.into_owned()).await? {
                return Ok(route_error(
                    "Folder not found",
                    404.0,
                    Some(ErrorCode::FOLDER_NOT_FOUND.as_str()),
                    None,
                ));
            }
            return Ok(json_response(StatusCode::OK, &Success { success: true })?);
        }
    };
    Ok(json_response(
        StatusCode::OK,
        &FolderMutation {
            success: true,
            folder,
        },
    )?)
}

fn coerced_text(value: &Value) -> String {
    if matches!(value, Value::Null | Value::Bool(false)) || as_number(value) == Some(0.0) {
        return String::new();
    }
    trim(&js_string(ErrorInput::Json(value))).to_owned()
}
