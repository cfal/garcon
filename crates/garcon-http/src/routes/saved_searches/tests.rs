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
    listener::{RequestBody, panic_child},
};

use super::*;

const PATH: &str = "/api/v1/app/saved-searches";
const ID: &str = "synthetic-search";

async fn fixture() -> (tempfile::TempDir, Rc<SettingsStore>) {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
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
        .body(RequestBody::new(
            http_body_util::Full::new(body.to_string().into()),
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

fn routes(store: &Rc<SettingsStore>, clock: Rc<dyn Clock>) -> RouteMap<Route> {
    create_saved_search_routes_with_id(store, clock, Rc::new(|| ID.into()))
}

async fn seed(store: &Rc<SettingsStore>) {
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
            let reopened = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(&reopened.saved_searches()[0]).unwrap(),
                body["savedSearch"]
            );
        })
        .await;
}

async fn assert_invalid_create(payload: Value, field: &str) {
    let (_root, store) = fixture().await;
    let (status, body) = call(
        &routes(&store, Rc::new(ManualClock::new(1000))),
        Method::POST,
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
    assert_eq!(
        body["errorCode"],
        ErrorCode::VALIDATION_FAILED.as_str(),
        "{payload}"
    );
    let message = body["error"].as_str().unwrap();
    assert!(message.contains(field), "{payload}: {message}");
    assert!(store.saved_searches().is_empty());
}

#[tokio::test]
async fn rejects_create_when_query_is_empty() {
    LocalSet::new()
        .run_until(async {
            for payload in [
                json!({"query":"","showAsSidebarPill":true}),
                json!({"query":"   ","showAsSidebarPill":true}),
                json!({"query":42,"showAsSidebarPill":true}),
            ] {
                assert_invalid_create(payload, "query").await;
            }
            assert_invalid_create(json!({"showAsSidebarPill":true}), "`query`").await;
        })
        .await;
}

#[tokio::test]
async fn rejects_create_when_no_visibility_options_are_enabled() {
    LocalSet::new().run_until(assert_invalid_create(
        json!({"query":"status:active","showAsSidebarPill":false,"showInSidebarMenu":false,"showInSearchDialog":false}),
        "visibility",
    )).await;
}

#[tokio::test]
async fn refuses_fields_of_the_wrong_type() {
    LocalSet::new()
        .run_until(async {
            assert_invalid_create(json!(["status:open"]), "array").await;
            assert_invalid_create(
                json!({"query":"status:open","showAsSidebarPill":"yes"}),
                "showAsSidebarPill",
            )
            .await;
            assert_invalid_create(
                json!({"query":"status:open","title":7,"showAsSidebarPill":true}),
                "title",
            )
            .await;

            let (_root, store) = fixture().await;
            seed(&store).await;
            for (payload, field) in [
                (json!({"id":42,"title":"Renamed"}), "id"),
                (json!({"id":"   "}), "id"),
                (json!({"id":ID,"query":7}), "query"),
                (json!({"id":ID,"query":"  "}), "query"),
                (json!({"id":ID,"showInSidebarMenu":1}), "showInSidebarMenu"),
            ] {
                let (status, body) = call(
                    &routes(&store, Rc::new(ManualClock::new(2000))),
                    Method::PUT,
                    payload.clone(),
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
                assert_eq!(body["errorCode"], ErrorCode::VALIDATION_FAILED.as_str());
                let message = body["error"].as_str().unwrap();
                assert!(message.contains(field), "{payload}: {message}");
            }
            assert_eq!(store.saved_searches()[0].query, "status:unread");
        })
        .await;
}

#[tokio::test]
async fn trims_the_id_and_clears_a_blank_title() {
    LocalSet::new()
        .run_until(async {
            let (_root, store) = fixture().await;
            seed(&store).await;
            let routes = routes(&store, Rc::new(ManualClock::new(2000)));
            let renamed = json!({"id":format!("  {ID}  "),"title":"  Mine  ","query":" tag:x "});
            let (status, body) = call(&routes, Method::PUT, renamed).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["savedSearch"]["title"], "Mine");
            assert_eq!(body["savedSearch"]["query"], "tag:x");
            for unchanged in [json!({"id":ID}), json!({"id":ID,"title":null})] {
                let (status, body) = call(&routes, Method::PUT, unchanged).await;
                assert_eq!(status, StatusCode::OK, "{body}");
                assert_eq!(body["savedSearch"]["title"], "Mine");
            }
            let (status, body) = call(&routes, Method::PUT, json!({"id":ID,"title":"  "})).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["savedSearch"]["title"], Value::Null);
        })
        .await;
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
        assert_eq!(body["errorCode"], ErrorCode::VALIDATION_FAILED.as_str());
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
async fn refuses_a_reorder_body_that_is_not_an_object_before_the_store() {
    let (_root, store) = fixture().await;
    let routes = routes(&store, Rc::new(ManualClock::new(1000)));
    for (input, code) in [
        (Value::Null, "VALIDATION_FAILED"),
        (json!([[ID], [ID]]), "VALIDATION_FAILED"),
        (json!("order"), "VALIDATION_FAILED"),
        (json!({}), "ORDER_INVALID_INPUT"),
        (json!({"oldOrder":[ID],"newOrder":7}), "ORDER_INVALID_INPUT"),
    ] {
        let (status, body) = call_at(
            &routes,
            Method::PUT,
            "/api/v1/app/saved-searches/reorder",
            input.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{input}");
        assert_eq!(body["errorCode"], code, "{input}");
        assert_eq!(body["retryable"], false, "{input}");
    }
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
            let reopened = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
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
    store: Rc<SettingsStore>,
    calls: Cell<usize>,
}

impl Clock for RemoveOnTimestamp {
    fn now_ms(&self) -> i64 {
        self.calls.set(self.calls.get() + 1);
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
            let reopened = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            assert!(reopened.saved_searches().is_empty());
        })
        .await;
}

async fn raw(
    routes: &RouteMap<Route>,
    method: Method,
    body: Value,
) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    raw_at(routes, method, PATH, "", body).await
}

async fn raw_at(
    routes: &RouteMap<Route>,
    method: Method,
    path: &str,
    query: &str,
    body: Value,
) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let url = Url::parse(&format!("http://localhost{path}{query}")).unwrap();
    let request = Request::builder()
        .method(method.clone())
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body.to_string().into()),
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
    (reply.status(), reply.headers().clone(), bytes.to_vec())
}

const REORDER: &str = "/api/v1/app/saved-searches/reorder";

struct SavedSearchRefusal {
    method: Method,
    path: &'static str,
    query: &'static str,
    body: Value,
    status: StatusCode,
    reply: &'static str,
}

fn saved_search_refusal_cases() -> [SavedSearchRefusal; 6] {
    let no_visibility = r#"{"success":false,"error":"at least one visibility option is required","errorCode":"VALIDATION_FAILED","retryable":false}"#;
    let missing = r#"{"success":false,"error":"Saved search not found","errorCode":"SAVED_SEARCH_NOT_FOUND","retryable":false}"#;
    [
        SavedSearchRefusal {
            method: Method::POST,
            path: PATH,
            query: "",
            body: json!({"query":"status:active","showAsSidebarPill":false}),
            status: StatusCode::BAD_REQUEST,
            reply: no_visibility,
        },
        SavedSearchRefusal {
            method: Method::PUT,
            path: PATH,
            query: "",
            body: json!({"id":ID,"showAsSidebarPill":false,"showInSidebarMenu":false,"showInSearchDialog":false}),
            status: StatusCode::BAD_REQUEST,
            reply: no_visibility,
        },
        SavedSearchRefusal {
            method: Method::PUT,
            path: PATH,
            query: "",
            body: json!({"id":"missing","query":"test"}),
            status: StatusCode::NOT_FOUND,
            reply: missing,
        },
        SavedSearchRefusal {
            method: Method::DELETE,
            path: PATH,
            query: "",
            body: Value::Null,
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"id query parameter is required","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        },
        SavedSearchRefusal {
            method: Method::DELETE,
            path: PATH,
            query: "?id=missing",
            body: Value::Null,
            status: StatusCode::NOT_FOUND,
            reply: missing,
        },
        SavedSearchRefusal {
            method: Method::PUT,
            path: REORDER,
            query: "",
            body: json!({"oldOrder":["other"],"newOrder":["other"]}),
            status: StatusCode::BAD_REQUEST,
            reply: r#"{"success":false,"error":"oldOrder is not a contiguous subsequence of the current list","errorCode":"ORDER_INVALID_INPUT","retryable":false}"#,
        },
    ]
}

async fn saved_search_refusals() -> Vec<(StatusCode, http::HeaderMap, Vec<u8>)> {
    let (_root, store) = fixture().await;
    seed(&store).await;
    let routes = routes(&store, Rc::new(ManualClock::new(2000)));
    let mut replies = Vec::new();
    for case in saved_search_refusal_cases() {
        replies.push(raw_at(&routes, case.method, case.path, case.query, case.body).await);
    }
    assert_eq!(store.saved_searches().len(), 1);
    replies
}

#[tokio::test]
async fn saved_search_refusals_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let replies = saved_search_refusals().await;
            let cases = saved_search_refusal_cases();
            assert_eq!(replies.len(), cases.len());
            for ((status, headers, body), case) in replies.into_iter().zip(cases) {
                let body = String::from_utf8(body).unwrap();
                assert_eq!(status, case.status, "{body}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(
                    headers[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(body, case.reply);
            }
        })
        .await;
}

#[test]
fn saved_search_refusals_are_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::saved_searches::tests::saved_search_refusals_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        saved_search_refusals().await;
    });
}

#[tokio::test]
async fn a_direct_refusal_and_a_reported_failure_each_keep_their_own_envelope() {
    LocalSet::new()
        .run_until(async {
            let (_root, store) = fixture().await;
            let routes = routes(&store, Rc::new(ManualClock::new(1000)));
            let content_type = http::HeaderValue::from_static("application/json;charset=utf-8");
            let (status, headers, body) = raw(
                &routes,
                Method::POST,
                json!({"query":"status:active","showAsSidebarPill":false}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(headers.get(http::header::CONTENT_TYPE), Some(&content_type));
            assert_eq!(
                body.as_slice(),
                br#"{"success":false,"error":"at least one visibility option is required","errorCode":"VALIDATION_FAILED","retryable":false}"#
                    .as_slice()
            );
            seed(&store).await;
            let (status, headers, body) = raw(
                &routes,
                Method::POST,
                json!({"query":"status:active","showInSearchDialog":true}),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(headers.get(http::header::CONTENT_TYPE), Some(&content_type));
            assert_eq!(
                body.as_slice(),
                br#"{"success":false,"error":"Saved search with ID synthetic-search already exists","errorCode":"SAVED_SEARCH_ALREADY_EXISTS","retryable":false}"#
                    .as_slice()
            );
        })
        .await;
}
