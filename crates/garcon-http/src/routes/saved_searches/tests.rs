use std::{
    cell::Cell,
    future::Future,
    pin::pin,
    task::{Context, Waker},
};

use garcon_js::clock::ManualClock;
use http::Request;
use serde_json::json;
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/app/saved-searches";
const ID: &str = "synthetic-search";

async fn fixture() -> (tempfile::TempDir, Rc<LocalSettingsStore>) {
    let root = tempfile::tempdir().unwrap();
    let store = LocalSettingsStore::open(root.path().to_str().unwrap(), Default::default())
        .await
        .unwrap();
    (root, store)
}

async fn call(routes: &RouteMap<Route>, method: Method, body: Value) -> (StatusCode, Value) {
    call_at(routes, method, PATH, body).await
}

async fn call_at(
    routes: &RouteMap<Route>,
    method: Method,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::builder()
        .method(method.clone())
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::buffered(
            body.to_string().into(),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[path][&method],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(bytes)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), garcon_js::json::from_slice(bytes).unwrap())
}

fn routes(store: &Rc<LocalSettingsStore>, clock: Rc<dyn Clock>) -> RouteMap<Route> {
    create_saved_search_routes_with_id(store, clock, Rc::new(|| ID.into()))
}

async fn seed(store: &Rc<LocalSettingsStore>) {
    let (status, body) = call(
        &routes(store, Rc::new(ManualClock::new(1000))),
        Method::POST,
        json!({"query":"status:unread","showAsSidebarPill":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["savedSearch"]["id"], ID);
}

#[tokio::test]
async fn returns_saved_searches() {
    LocalSet::new()
        .run_until(async {
            let (_root, store) = fixture().await;
            seed(&store).await;
            let (status, body) = call(
                &routes(&store, Rc::new(ManualClock::new(1000))),
                Method::GET,
                Value::Null,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, json!({"savedSearches":store.saved_searches()}));
            assert_eq!(body["savedSearches"][0]["id"], ID);
        })
        .await;
}

#[tokio::test]
async fn creates_a_saved_search_with_valid_payload() {
    LocalSet::new()
        .run_until(async {
            let (root, store) = fixture().await;
            let (status, body) = call(
                &routes(&store, Rc::new(ManualClock::new(1000))),
                Method::POST,
                json!({"title":"My search","query":"status:unread","showAsSidebarPill":true,
                "showInSidebarMenu":false,"showInSearchDialog":true}),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                body,
                json!({"success":true,"savedSearch":{
                    "id":ID,"title":"My search","query":"status:unread","showAsSidebarPill":true,
                    "showInSidebarMenu":false,"showInSearchDialog":true,
                    "createdAt":"1970-01-01T00:00:01.000Z","updatedAt":"1970-01-01T00:00:01.000Z",
                }})
            );
            let reopened =
                LocalSettingsStore::open(root.path().to_str().unwrap(), Default::default())
                    .await
                    .unwrap();
            assert_eq!(
                serde_json::to_value(&reopened.saved_searches()[0]).unwrap(),
                body["savedSearch"]
            );
        })
        .await;
}

async fn assert_invalid_create(payload: Value, message: &str) {
    let (_root, store) = fixture().await;
    let (status, body) = call(
        &routes(&store, Rc::new(ManualClock::new(1000))),
        Method::POST,
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], message);
    assert!(store.saved_searches().is_empty());
}

#[tokio::test]
async fn rejects_create_when_query_is_empty() {
    LocalSet::new()
        .run_until(assert_invalid_create(
            json!({"query":""}),
            "query is required",
        ))
        .await;
}

#[tokio::test]
async fn rejects_create_when_no_visibility_options_are_enabled() {
    LocalSet::new().run_until(assert_invalid_create(
        json!({"query":"status:active","showAsSidebarPill":false,"showInSidebarMenu":false,"showInSearchDialog":false}),
        "at least one visibility option is required",
    )).await;
}

#[tokio::test]
async fn rejects_update_that_disables_all_visibility_options() {
    LocalSet::new().run_until(async {
        let (root, store) = fixture().await;
        seed(&store).await;
        let path = root.path().join("project-settings.json");
        let before = tokio::fs::read(&path).await.unwrap();
        let (status, body) = call(&routes(&store, Rc::new(ManualClock::new(2000))),
            Method::PUT, json!({"id":ID,"showAsSidebarPill":false,"showInSidebarMenu":false,"showInSearchDialog":false})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "at least one visibility option is required");
        assert_eq!(tokio::fs::read(path).await.unwrap(), before);
    }).await;
}

#[tokio::test]
async fn allows_update_that_changes_visibility_targets() {
    LocalSet::new().run_until(async {
        let (_root, store) = fixture().await;
        seed(&store).await;
        let (status, body) = call(&routes(&store, Rc::new(ManualClock::new(2000))),
            Method::PUT, json!({"id":ID,"showAsSidebarPill":false,"showInSidebarMenu":true,"showInSearchDialog":true})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["success"], true);
        assert_eq!(body["savedSearch"], json!({
            "id":ID,"title":null,"query":"status:unread","showAsSidebarPill":false,
            "showInSidebarMenu":true,"showInSearchDialog":true,
            "createdAt":"1970-01-01T00:00:01.000Z","updatedAt":"1970-01-01T00:00:02.000Z",
        }));
        assert_eq!(serde_json::to_value(&store.saved_searches()[0]).unwrap(), body["savedSearch"]);
    }).await;
}

#[tokio::test]
async fn returns_404_when_updating_non_existent_saved_search() {
    LocalSet::new()
        .run_until(async {
            let (_root, store) = fixture().await;
            let (status, body) = call(
                &routes(&store, Rc::new(ManualClock::new(1000))),
                Method::PUT,
                json!({"id":"missing","query":"test"}),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["error"], "Saved search not found");
            assert_eq!(body["errorCode"], "SAVED_SEARCH_NOT_FOUND");
        })
        .await;
}

#[tokio::test]
async fn rejects_a_null_reorder_body_as_nonretryable_validation() {
    let (_root, store) = fixture().await;
    let (status, body) = call_at(
        &routes(&store, Rc::new(ManualClock::new(1000))),
        Method::PUT,
        "/api/v1/app/saved-searches/reorder",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(body["retryable"], false);
}

#[tokio::test]
async fn reorders_saved_searches() {
    LocalSet::new()
        .run_until(async {
            let (root, store) = fixture().await;
            seed(&store).await;
            let mut second = store.saved_searches()[0].clone();
            second.id = "second-search".into();
            second.query = "status:active".into();
            store.add_saved_search(second).await.unwrap();
            let (status, body) = call_at(
                &routes(&store, Rc::new(ManualClock::new(1000))),
                Method::PUT,
                "/api/v1/app/saved-searches/reorder",
                json!({"oldOrder":[ID,"second-search"],"newOrder":["second-search",ID]}),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, json!({"success":true}));
            let reopened =
                LocalSettingsStore::open(root.path().to_str().unwrap(), Default::default())
                    .await
                    .unwrap();
            assert!(
                reopened
                    .saved_searches()
                    .iter()
                    .map(|search| search.id.as_str())
                    .eq(["second-search", ID])
            );
        })
        .await;
}

#[tokio::test]
async fn returns_409_when_creating_a_duplicate_saved_search() {
    LocalSet::new()
        .run_until(async {
            let (root, store) = fixture().await;
            seed(&store).await;
            let path = root.path().join("project-settings.json");
            let before = tokio::fs::read(&path).await.unwrap();
            let (status, body) = call(
                &routes(&store, Rc::new(ManualClock::new(2000))),
                Method::POST,
                json!({"query":"status:active","showInSearchDialog":true}),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["errorCode"], "SAVED_SEARCH_ALREADY_EXISTS");
            assert_eq!(tokio::fs::read(path).await.unwrap(), before);
            assert_eq!(store.saved_searches()[0].query, "status:unread");
        })
        .await;
}

struct RemoveOnTimestamp {
    store: Rc<LocalSettingsStore>,
    calls: Cell<usize>,
}

impl Clock for RemoveOnTimestamp {
    fn now_ms(&self) -> i64 {
        self.calls.set(self.calls.get() + 1);
        // The update has read the old snapshot. The earlier removal owns a
        // detached mutation even after its request waiter is dropped.
        let mut remove = pin!(self.store.remove_saved_search(ID.into()));
        assert!(
            remove
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        2000
    }
}

#[tokio::test]
async fn returns_404_when_saved_search_disappears_during_update() {
    LocalSet::new()
        .run_until(async {
            let (root, store) = fixture().await;
            seed(&store).await;
            let clock = Rc::new(RemoveOnTimestamp {
                store: store.clone(),
                calls: Cell::new(0),
            });
            let (status, body) = call(
                &routes(&store, clock.clone()),
                Method::PUT,
                json!({"id":ID,"query":"status:active"}),
            )
            .await;
            assert_eq!(clock.calls.get(), 1);
            assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
            assert_eq!(body["errorCode"], "SAVED_SEARCH_NOT_FOUND");
            assert_eq!(body["error"], format!("Saved search not found: {ID}"));
            let reopened =
                LocalSettingsStore::open(root.path().to_str().unwrap(), Default::default())
                    .await
                    .unwrap();
            assert!(reopened.saved_searches().is_empty());
        })
        .await;
}
