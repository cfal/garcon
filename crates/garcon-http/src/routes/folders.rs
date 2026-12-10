//! The app folders route.

use std::rc::Rc;

use garcon_base::errors::{ErrorInput, js_string};
use garcon_contract::error_codes::ErrorCode;
use garcon_js::{Clock, clock::to_iso_string, json::is_truthy, trim};
use garcon_stores::settings::{ChatFolder, FolderPatch, SettingsStore, sanitize_folder_filter};
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_body, unknown_error_response},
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
                    read_json_body(request).await?
                };
                match mutate(&settings, clock.as_ref(), operation, &body, &url).await {
                    Ok(reply) => Ok(reply),
                    Err(error) => unknown_error_response(error.as_ref()),
                }
            }
        })
        .workspace_mutation()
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
                return Ok(route_error(
                    "name is required",
                    StatusCode::BAD_REQUEST,
                    None,
                    None,
                ));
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
                return Ok(route_error(
                    "id is required",
                    StatusCode::BAD_REQUEST,
                    None,
                    None,
                ));
            }
            let name = body["name"].as_str().map(trim);
            if name == Some("") {
                return Ok(route_error(
                    "name is required",
                    StatusCode::BAD_REQUEST,
                    None,
                    None,
                ));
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
                    StatusCode::BAD_REQUEST,
                    None,
                    None,
                ));
            };
            if !settings.remove_folder(id.into_owned()).await? {
                return Ok(route_error(
                    "Folder not found",
                    StatusCode::NOT_FOUND,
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
    if !is_truthy(value) {
        return String::new();
    }
    trim(&js_string(ErrorInput::Json(value))).to_owned()
}

#[cfg(test)]
mod tests {
    use garcon_js::clock::ManualClock;
    use serde_json::json;
    use tokio::task::LocalSet;

    use super::*;

    #[tokio::test]
    async fn sanitizes_folder_filters_on_create_and_update() {
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let settings = SettingsStore::open(workspace, Default::default()).await.unwrap();
            let clock = ManualClock::new(1_000);
            let url = Url::parse("http://fixture.test/api/v1/app/folders").unwrap();
            let create = mutate(&settings, &clock, Mutation::Create, &json!({
                "name":" Important review ",
                "filter":{
                    "textTokens":[" bug ","",7],"tags":[" triage ",null],"agents":[" codex "],
                    "models":[" gpt-5.4 ",false],"status":" unread ","ignored":["value"]
                }
            }), &url).await.unwrap();
            assert_eq!(create.status(), StatusCode::OK);
            let folder = &settings.folders()[0];
            assert_eq!(folder.name, "Important review");
            assert_eq!(folder.created_at, "1970-01-01T00:00:01.000Z");
            assert_eq!(serde_json::to_value(&folder.filter).unwrap(), json!({
                "textTokens":["bug"],"tags":["triage"],"agents":["codex"],"models":["gpt-5.4"],"status":"unread"
            }));

            let update = mutate(&settings, &clock, Mutation::Update, &json!({
                "id":folder.id,
                "filter":{"textTokens":[" one "],"tags":[" alpha ",""],"agents":[" codex "],
                    "models":[" gpt-5 "],"status":"invalid"}
            }), &url).await.unwrap();
            assert_eq!(update.status(), StatusCode::OK);
            let disk = SettingsStore::open(workspace, Default::default()).await.unwrap();
            assert_eq!(serde_json::to_value(&disk.folders()[0].filter).unwrap(), json!({
                "textTokens":["one"],"tags":["alpha"],"agents":["codex"],"models":["gpt-5"]
            }));
        }).await;
    }
}
