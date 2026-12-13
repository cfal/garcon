use std::{error::Error, rc::Rc};

use garcon_contract::{
    error_codes::ErrorCode, request_json::RequestJson, trimmed_string::NonEmptyTrimmedString,
};
use garcon_js::{Clock, clock::to_iso_string};
use garcon_stores::settings::{ChatFolder, FolderPatch, SettingsStore, sanitize_folder_filter};
use http::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::{
    compose_routes::RouteMap,
    http_route::route_error,
    http_route_types::{Route, RouteResult},
    json_route::{json_response, read_json_request},
    listener::HttpRequest,
    route_error::RouteError,
};

use super::executor_target::query_value;

#[derive(Clone, Copy)]
enum Mutation {
    Create,
    Update,
    Remove,
}

#[derive(Deserialize)]
struct CreateFolderRequest {
    name: NonEmptyTrimmedString,
    #[serde(default)]
    filter: Option<RequestJson>,
}

#[derive(Deserialize)]
struct UpdateFolderRequest {
    id: NonEmptyTrimmedString,
    #[serde(default)]
    name: Option<NonEmptyTrimmedString>,
    #[serde(default)]
    filter: Option<RequestJson>,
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
            async move { mutate(&settings, clock.as_ref(), operation, request, &url).await }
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
    request: HttpRequest,
    url: &Url,
) -> RouteResult {
    let reply = match operation {
        Mutation::Create => {
            let request = read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            create(settings, clock, request).await
        }
        Mutation::Update => {
            let request = read_json_request(request, ErrorCode::VALIDATION_FAILED.as_str()).await?;
            update(settings, request).await
        }
        Mutation::Remove => remove(settings, url).await,
    };
    match reply {
        Ok(reply) => Ok(reply),
        Err(error) => route_failure(error).into_response(),
    }
}

fn route_failure(error: Box<dyn Error>) -> RouteError {
    RouteError::reported(error)
}

async fn create(
    settings: &Rc<SettingsStore>,
    clock: &dyn Clock,
    request: CreateFolderRequest,
) -> RouteResult {
    let folder = settings
        .add_folder(ChatFolder {
            id: Uuid::new_v4().to_string(),
            name: request.name.into_string(),
            filter: sanitize_folder_filter(
                request
                    .filter
                    .as_ref()
                    .map_or(&Value::Null, RequestJson::as_value),
            ),
            created_at: to_iso_string(clock.now_ms())?,
        })
        .await?;
    folder_mutation(folder)
}

async fn update(settings: &Rc<SettingsStore>, request: UpdateFolderRequest) -> RouteResult {
    let filter = request.filter.filter(|filter| {
        let filter = filter.as_value();
        filter.is_object() || filter.is_array()
    });
    let folder = settings
        .update_folder(
            request.id.into_string(),
            FolderPatch {
                name: request.name.map(NonEmptyTrimmedString::into_string),
                filter: filter
                    .as_ref()
                    .map(|filter| sanitize_folder_filter(filter.as_value())),
            },
        )
        .await?;
    folder_mutation(folder)
}

async fn remove(settings: &Rc<SettingsStore>, url: &Url) -> RouteResult {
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
    Ok(json_response(StatusCode::OK, &Success { success: true })?)
}

fn folder_mutation(folder: ChatFolder) -> RouteResult {
    Ok(json_response(
        StatusCode::OK,
        &FolderMutation {
            success: true,
            folder,
        },
    )?)
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use garcon_js::clock::ManualClock;
    use http::{HeaderMap, Request, header::CONTENT_TYPE};
    use serde_json::json;
    use tokio::task::LocalSet;

    use crate::{
        http_route::invoke_raw_route,
        http_route_types::{HttpRouteContext, RouteBody},
        listener::RequestBody,
    };

    use super::*;

    const PATH: &str = "/api/v1/app/folders";

    async fn raw_request(
        routes: &RouteMap<Route>,
        method: &Method,
        body: &str,
    ) -> (StatusCode, HeaderMap, Bytes) {
        let url = Url::parse(&format!("http://fixture.test{PATH}")).unwrap();
        let request = Request::builder()
            .method(method)
            .uri(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::buffered(
                body.to_owned().into(),
                Default::default(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &routes[PATH][method],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 12345).into()),
        )
        .await
        .unwrap();
        let RouteBody::Buffered(Some(body)) = reply.body() else {
            panic!("folder responses are buffered JSON");
        };
        (reply.status(), reply.headers().clone(), body.clone())
    }

    async fn request(routes: &RouteMap<Route>, method: &Method, body: &str) -> (StatusCode, Value) {
        let (status, _, body) = raw_request(routes, method, body).await;
        (status, garcon_js::json::from_slice(&body).unwrap())
    }

    async fn with_routes(test: impl AsyncFnOnce(&Rc<SettingsStore>, &RouteMap<Route>)) {
        LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let workspace = root.path().to_str().unwrap();
                let settings = SettingsStore::open(workspace, Default::default())
                    .await
                    .unwrap();
                let routes = create_folder_routes(&settings, Rc::new(ManualClock::new(1_000)));
                test(&settings, &routes).await;
            })
            .await;
    }

    #[tokio::test]
    async fn reports_folder_store_failures_with_the_original_envelopes() {
        with_routes(async |settings, _| {
            let folder = ChatFolder {
                id: "fixture".into(),
                name: "Fixture".into(),
                filter: sanitize_folder_filter(&Value::Null),
                created_at: "1970-01-01T00:00:01.000Z".into(),
            };
            settings.add_folder(folder.clone()).await.unwrap();
            for (error, status, expected) in [
                (
                    settings.add_folder(folder).await.unwrap_err(),
                    StatusCode::CONFLICT,
                    r#"{"success":false,"error":"Folder with ID fixture already exists","errorCode":"FOLDER_ALREADY_EXISTS","retryable":false}"#,
                ),
                (
                    settings
                        .update_folder("missing".into(), FolderPatch { name: None, filter: None })
                        .await
                        .unwrap_err(),
                    StatusCode::NOT_FOUND,
                    r#"{"success":false,"error":"Folder not found: missing","errorCode":"FOLDER_NOT_FOUND","retryable":false}"#,
                ),
            ] {
                let reply = route_failure(error.into()).into_response().unwrap();
                assert_eq!(reply.status(), status);
                assert_eq!(reply.headers()[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(reply.body().as_deref(), Some(expected.as_bytes()));
            }
        })
        .await;
    }

    #[tokio::test]
    async fn reports_a_missing_folder_update_through_the_route() {
        with_routes(async |settings, routes| {
            let (status, headers, body) =
                raw_request(routes, &Method::PUT, r#"{"id":"missing","name":"Renamed"}"#).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
            assert_eq!(
                body.as_ref(),
                br#"{"success":false,"error":"Folder not found: missing","errorCode":"FOLDER_NOT_FOUND","retryable":false}"#
            );
            assert!(settings.folders().is_empty());
        })
        .await;
    }

    #[test]
    fn reports_unexpected_folder_failures_as_internal_errors() {
        let root = tempfile::tempdir().unwrap();
        let error = std::fs::read(root.path().join("missing")).unwrap_err();
        let reply = route_failure(error.into()).into_response().unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            reply.body().as_deref(),
            Some(
                r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#
                    .as_bytes()
            )
        );
    }

    #[tokio::test]
    async fn sanitizes_folder_filters_on_create_and_update() {
        with_routes(async |settings, routes| {
            let create = json!({
                "name":" Important review ",
                "filter":{
                    "textTokens":[" bug ","",7],"tags":[" triage ",null],"agents":[" codex "],
                    "models":[" gpt-5.4 ",false],"status":" unread ","ignored":["value"]
                }
            });
            let (status, _) = request(routes, &Method::POST, &create.to_string()).await;
            assert_eq!(status, StatusCode::OK);
            let folder = &settings.folders()[0];
            assert_eq!(folder.name, "Important review");
            assert_eq!(folder.created_at, "1970-01-01T00:00:01.000Z");
            assert_eq!(
                serde_json::to_value(&folder.filter).unwrap(),
                json!({
                    "textTokens":["bug"],"tags":["triage"],"agents":["codex"],
                    "models":["gpt-5.4"],"status":"unread"
                })
            );

            let update = json!({
                "id":folder.id,
                "filter":{"textTokens":[" one "],"tags":[" alpha ",""],"agents":[" codex "],
                    "models":[" gpt-5 "],"status":"invalid"}
            });
            let (status, _) = request(routes, &Method::PUT, &update.to_string()).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                serde_json::to_value(&settings.folders()[0].filter).unwrap(),
                json!({
                    "textTokens":["one"],"tags":["alpha"],"agents":["codex"],"models":["gpt-5"]
                })
            );
        })
        .await;
    }

    #[tokio::test]
    async fn refuses_a_body_that_is_not_a_folder_request() {
        with_routes(async |settings, routes| {
            for (method, body, field) in [
                (Method::POST, r#"{"filter":{"tags":["x"]}}"#, "`name`"),
                (Method::POST, r#"{"name":"   "}"#, "name"),
                (Method::POST, r#"{"name":42}"#, "name"),
                (Method::POST, r#"["x"]"#, "array"),
                (Method::POST, "null", "null"),
                (Method::PUT, r#"{"name":"Renamed"}"#, "`id`"),
                (Method::PUT, r#"{"id":"  ","name":"Renamed"}"#, "id"),
                (Method::PUT, r#"{"id":42,"name":"Renamed"}"#, "id"),
                (Method::PUT, r#"{"id":"folder","name":" "}"#, "name"),
                (Method::PUT, r#"{"id":"folder","name":7}"#, "name"),
            ] {
                let (status, reply) = request(routes, &method, body).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(
                    reply["errorCode"],
                    ErrorCode::VALIDATION_FAILED.as_str(),
                    "{body}"
                );
                let message = reply["error"].as_str().unwrap();
                assert!(message.contains(field), "{body}: {message}");
            }
            assert!(settings.folders().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn trims_the_id_and_ignores_a_filter_that_is_not_a_container() {
        with_routes(async |settings, routes| {
            let create = r#"{"name":"Folder","filter":{"tags":["kept"]}}"#;
            assert_eq!(
                request(routes, &Method::POST, create).await.0,
                StatusCode::OK
            );
            let id = settings.folders()[0].id.clone();
            for filter in [r#""x""#, "null", "7"] {
                let update = format!(r#"{{"id":"  {id}  ","name":" Renamed ","filter":{filter}}}"#);
                let (status, reply) = request(routes, &Method::PUT, &update).await;
                assert_eq!(status, StatusCode::OK, "{filter}");
                assert_eq!(reply["folder"]["name"], "Renamed");
                assert_eq!(reply["folder"]["filter"]["tags"], json!(["kept"]));
            }
        })
        .await;
    }
}
