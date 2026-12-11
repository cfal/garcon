use garcon_base::json_file_store::testing::fail_directory_sync;
use garcon_js::ManualClock;
use http::{Request, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet};
use url::Url;

use garcon_stores::{chat_canvas::store::CanvasError, error::StoreError};

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, RouteResponse},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chat-canvases";

fn body(response: &RouteResponse) -> Value {
    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
}

#[test]
fn canvas_errors_keep_their_envelopes_in_typed_and_erased_form() {
    for (status, code, message, retryable) in [
        (
            StatusCode::NOT_FOUND,
            "CANVAS_NOT_FOUND",
            "Canvas not found",
            false,
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "CANVAS_CORRUPT",
            "Canvas data could not be read. Restore it from a backup.",
            true,
        ),
    ] {
        let canvas = || CanvasError::new(code, message, status.as_u16());
        for error in [canvas().into(), StoreError::Erased(Box::new(canvas()))] {
            let response = route_failure(error).into_response().unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(
                body(&response),
                json!({"success": false, "error": message, "errorCode": code, "retryable": retryable})
            );
        }
    }
}

#[test]
fn canvas_routes_use_the_reported_policy_for_other_errors() {
    let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let response = route_failure(error.into()).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": true,
        })
    );
}

async fn request(
    routes: &RouteMap<Route>,
    method: &Method,
    payload: &Value,
) -> (StatusCode, Value) {
    request_text(routes, method, &serde_json::to_string(payload).unwrap()).await
}

async fn request_text(
    routes: &RouteMap<Route>,
    method: &Method,
    text: &str,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let body = RequestBody::buffered(text.to_owned().into(), Default::default());
    let request = Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(body)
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
        panic!("canvas response must be buffered JSON");
    };
    (reply.status(), garcon_js::json::from_slice(body).unwrap())
}

async fn retries_keep_reporting_unconfirmed_directory_durability(method: Method) {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let directory = workspace.path().join("chat-canvases");
            let path = directory.join("board.json");
            let open_store = || {
                CanvasStore::new(
                    &workspace.path().to_string_lossy(),
                    Rc::new(ManualClock::new(0)),
                )
            };
            let store = open_store();
            let routes = create_canvas_routes(&store);
            let seed = json!({"title":"Synthetic board","nodes":[],"connections":[]});
            let initial = json!({"id":"board","content":seed});
            if method != Method::POST {
                assert_eq!(request(&routes, &Method::POST, &initial).await.0, 201);
            }
            let updated = json!({"title":"Updated board","nodes":[],"connections":[]});
            let payload = match method {
                Method::POST => initial,
                Method::PUT => json!({"id":"board","expectedRevision":1,"content":updated}),
                Method::DELETE => json!({"id":"board","expectedRevision":1}),
                _ => unreachable!(),
            };

            let sync_fault = fail_directory_sync(&directory);
            assert_eq!(request(&routes, &method, &payload).await.0, 500);
            if method == Method::DELETE {
                assert_eq!(
                    fs::read(&path).await.unwrap_err().kind(),
                    std::io::ErrorKind::NotFound
                );
            } else {
                let on_disk: Value =
                    garcon_js::json::from_slice(&fs::read(&path).await.unwrap()).unwrap();
                assert_eq!(
                    on_disk["revision"],
                    if method == Method::PUT { 2 } else { 1 }
                );
            }
            assert_eq!(request(&routes, &method, &payload).await.0, 500);
            store.drain().await;
            drop((routes, store));

            let reopened = open_store();
            let routes = create_canvas_routes(&reopened);
            assert_eq!(request(&routes, &method, &payload).await.0, 500);
            drop(sync_fault);
            let (status, restored) = request(&routes, &method, &payload).await;
            match method {
                Method::POST => {
                    assert_eq!(status, 201);
                    assert_eq!(restored["revision"], 1);
                    assert_eq!(restored["content"], seed);
                }
                Method::PUT => {
                    assert_eq!(status, 200);
                    assert_eq!(restored["revision"], 2);
                    assert_eq!(restored["content"], updated);
                }
                Method::DELETE => assert_eq!(status, 404),
                _ => unreachable!(),
            }
            reopened.drain().await;
        })
        .await;
}

#[tokio::test]
async fn post_retries_keep_reporting_unconfirmed_directory_durability() {
    retries_keep_reporting_unconfirmed_directory_durability(Method::POST).await;
}

#[tokio::test]
async fn put_retries_keep_reporting_unconfirmed_directory_durability() {
    retries_keep_reporting_unconfirmed_directory_durability(Method::PUT).await;
}

#[tokio::test]
async fn delete_retries_keep_reporting_unconfirmed_directory_durability() {
    retries_keep_reporting_unconfirmed_directory_durability(Method::DELETE).await;
}

async fn with_routes(test: impl AsyncFnOnce(&RouteMap<Route>)) {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let store = CanvasStore::new(
                &workspace.path().to_string_lossy(),
                Rc::new(ManualClock::new(0)),
            );
            test(&create_canvas_routes(&store)).await;
            store.drain().await;
        })
        .await;
}

const CONTENT: &str = r#"{"title":"Synthetic board","nodes":[],"connections":[]}"#;

#[tokio::test]
async fn refused_bodies_answer_400_with_the_canvas_code_naming_the_field() {
    with_routes(async |routes| {
        let created = format!(r#"{{"id":"board","content":{CONTENT}}}"#);
        assert_eq!(request_text(routes, &Method::POST, &created).await.0, 201);
        let blank_title = r#"{"title":" ","nodes":[],"connections":[]}"#;
        for (method, body, field) in [
            (
                Method::POST,
                format!(r#"{{"id":42,"content":{CONTENT}}}"#),
                "id",
            ),
            (Method::POST, format!(r#"{{"content":{CONTENT}}}"#), "`id`"),
            (Method::POST, format!(r#"["board",{CONTENT}]"#), "array"),
            (
                Method::POST,
                format!(r#"{{"id":"next","content":{blank_title}}}"#),
                "content",
            ),
            (
                Method::PUT,
                format!(r#"{{"id":"board","expectedRevision":"1","content":{CONTENT}}}"#),
                "expectedRevision",
            ),
            (
                Method::PUT,
                format!(
                    r#"{{"id":"board","expectedRevision":9007199254740992,"content":{CONTENT}}}"#
                ),
                "expectedRevision",
            ),
            (
                Method::PUT,
                r#"{"id":"board","expectedRevision":1}"#.into(),
                "`content`",
            ),
            (
                Method::DELETE,
                r#"{"id":"board","expectedRevision":0}"#.into(),
                "expectedRevision",
            ),
            (
                Method::DELETE,
                r#"{"id":"board","expectedRevision":1.5}"#.into(),
                "expectedRevision",
            ),
            (
                Method::DELETE,
                r#"{"id":"no space","expectedRevision":1}"#.into(),
                "id",
            ),
        ] {
            let (status, reply) = request_text(routes, &method, &body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(reply["errorCode"], CANVAS_INVALID, "{body}");
            let message = reply["error"].as_str().unwrap();
            assert!(message.contains(field), "{body}: {message}");
        }
        let (status, reply) = request_text(routes, &Method::PUT, "{").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
    })
    .await;
}

#[tokio::test]
async fn reads_well_formed_bodies_as_json_parse_does() {
    with_routes(async |routes| {
        let lone_surrogate = r#"{"id":"board",
            "content":{"title":"\ud800","nodes":[],"connections":[]}}"#;
        let (status, refused) = request_text(routes, &Method::POST, lone_surrogate).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(refused["errorCode"], "VALIDATION_FAILED");

        let duplicate_id = r#"{"id":"no space","id":"board","unknown":[1],
            "content":{"title":"Board","nodes":[],"connections":[]}}"#;
        let (status, created) = request_text(routes, &Method::POST, duplicate_id).await;
        assert_eq!(status, 201);
        assert_eq!(created["id"], "board");

        let updated = format!(r#"{{"id":"board","expectedRevision":1.0,"content":{CONTENT}}}"#);
        let (status, updated) = request_text(routes, &Method::PUT, &updated).await;
        assert_eq!((status, &updated["revision"]), (StatusCode::OK, &json!(2)));

        let removed = r#"{"id":"board","expectedRevision":2e0}"#;
        let (status, removed) = request_text(routes, &Method::DELETE, removed).await;
        assert_eq!(
            (status, removed),
            (StatusCode::OK, json!({"success": true}))
        );
    })
    .await;
}

#[tokio::test]
async fn refusals_never_echo_what_the_request_sent() {
    with_routes(async |routes| {
        const MARKER: &str = "secret-token-5b1e";
        for (method, body) in [
            (Method::POST, format!(r#""{MARKER}""#)),
            (
                Method::POST,
                format!(r#"{{"id":"{MARKER} x","content":{CONTENT}}}"#),
            ),
            (
                Method::PUT,
                format!(r#"{{"id":"board","expectedRevision":"{MARKER}","content":{CONTENT}}}"#),
            ),
            (
                Method::DELETE,
                format!(r#"{{"id":["{MARKER}"],"expectedRevision":1}}"#),
            ),
        ] {
            let (status, reply) = request_text(routes, &method, &body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(!reply.to_string().contains(MARKER), "{body}: {reply}");
        }
    })
    .await;
}
