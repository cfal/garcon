use garcon_base::json_file_store::testing::fail_directory_sync;
use garcon_js::ManualClock;
use http::{Request, header::CONTENT_TYPE};
use serde_json::json;
use tokio::{fs, task::LocalSet};
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chat-canvases";

async fn request(
    routes: &RouteMap<Route>,
    method: &Method,
    payload: &Value,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let body = RequestBody::buffered(
        serde_json::to_vec(payload).unwrap().into(),
        Default::default(),
    );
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
