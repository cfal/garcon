use std::cell::RefCell;

use garcon_stores::chat_boards::{errors::ChatBoardDomainError, store::ChatBoardStore};
use http::Request;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chat-boards";
const BOARD: &str = "11111111-1111-4111-8111-111111111111";
const COLUMN: &str = "22222222-2222-4222-8222-222222222222";

#[test]
fn board_errors_carry_the_envelope_and_the_catalog_when_there_is_one() {
    let mut conflict =
        ChatBoardDomainError::new("CHAT_BOARD_REVISION_CONFLICT", "Boards changed", 409, true);
    conflict.catalog = Some(serde_json::from_value(json!({"revision": 1, "boards": []})).unwrap());
    let response = route_failure(Box::new(conflict)).unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.body().as_deref(),
        Some(br#"{"success":false,"error":"Boards changed","errorCode":"CHAT_BOARD_REVISION_CONFLICT","retryable":true,"catalog":{"revision":1,"boards":[]}}"#.as_slice())
    );

    let missing = ChatBoardDomainError::new("CHAT_BOARD_NOT_FOUND", "Board missing", 404, false);
    let response = route_failure(Box::new(missing)).unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        response.body().as_deref(),
        Some(br#"{"success":false,"error":"Board missing","errorCode":"CHAT_BOARD_NOT_FOUND","retryable":false}"#.as_slice())
    );
}

#[test]
fn other_board_failures_stay_reported_and_answer_the_unhandled_error() {
    let root = tempfile::tempdir().unwrap();
    let error = std::fs::read(root.path().join("missing")).unwrap_err();
    let response = route_failure(Box::new(error)).unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.body().as_deref(),
        Some(br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#.as_slice())
    );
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
    let route = &routes[path][&method];
    let request = Request::builder()
        .method(method)
        .uri(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        route,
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

struct Fixture {
    root: tempfile::TempDir,
    routes: RouteMap<Route>,
    service: Rc<ChatBoardService>,
    events: Rc<RefCell<Vec<Value>>>,
}

impl Fixture {
    async fn new(generate: impl Fn() -> String + 'static) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = ChatBoardStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let events = Rc::new(RefCell::new(Vec::new()));
        let service = ChatBoardService::new(
            store,
            Some(Rc::new(generate)),
            Some(Rc::new({
                let events = events.clone();
                move |event| {
                    events
                        .borrow_mut()
                        .push(serde_json::to_value(event).unwrap());
                    Ok(())
                }
            })),
        );
        let routes = create_chat_board_routes(&service);
        Self {
            root,
            routes,
            service,
            events,
        }
    }

    fn path(&self) -> std::path::PathBuf {
        self.root.path().join("chat-boards.json")
    }
}

fn board() -> Value {
    json!({"id":BOARD,"name":"Delivery","columns":[{"id":COLUMN,"name":"Ready","match":"all","tags":["ready"]}]})
}

#[tokio::test]
async fn returns_the_catalog_and_exact_mutation_envelopes() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new(|| BOARD.into()).await;
        assert_eq!(call(&fixture.routes, Method::GET, Value::Null).await, (StatusCode::OK, json!({"revision":0,"boards":[]})));
        assert_eq!(call(&fixture.routes, Method::POST, json!({"expectedRevision":0,"name":"Delivery"})).await,
            (StatusCode::CREATED, json!({"success":true,"boardId":BOARD,"catalog":{"revision":1,"boards":[{"id":BOARD,"name":"Delivery","columns":[]}]}})));
        let updated = board();
        let expected = json!({"revision":2,"boards":[updated]});
        assert_eq!(call(&fixture.routes, Method::PUT, json!({"expectedRevision":1,"board":updated})).await,
            (StatusCode::OK, json!({"success":true,"catalog":expected})));
        assert_eq!(call(&fixture.routes, Method::GET, Value::Null).await, (StatusCode::OK, expected));
        let events = fixture.events.borrow();
        assert_eq!(events.len(), 2);
        assert_eq!((&events[0]["revision"], &events[1]["revision"]), (&json!(1), &json!(2)));
    }).await;
}

#[tokio::test]
async fn rejects_extra_fields_before_invoking_the_service() {
    LocalSet::new()
        .run_until(async {
            let fixture =
                Fixture::new(|| panic!("invalid input reached board ID generation")).await;
            let (status, result) = call(
                &fixture.routes,
                Method::POST,
                json!({"expectedRevision":0,"name":"Delivery","extra":true}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(result["errorCode"], "CHAT_BOARD_VALIDATION_FAILED");
            assert_eq!(fixture.service.snapshot().revision, 0);
            assert!(fixture.events.borrow().is_empty());
            assert!(!fixture.path().exists());
        })
        .await;
}

#[tokio::test]
async fn preserves_typed_conflicts_and_authoritative_catalogs() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(|| BOARD.into()).await;
            assert_eq!(
                call(
                    &fixture.routes,
                    Method::POST,
                    json!({"expectedRevision":0,"name":"Delivery"})
                )
                .await
                .0,
                StatusCode::CREATED
            );
            let updated = board();
            assert_eq!(
                call(
                    &fixture.routes,
                    Method::PUT,
                    json!({"expectedRevision":1,"board":updated})
                )
                .await
                .0,
                StatusCode::OK
            );
            let bytes = tokio::fs::read(fixture.path()).await.unwrap();
            let (status, result) = call(
                &fixture.routes,
                Method::POST,
                json!({"expectedRevision":0,"name":"Stale"}),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(
                result,
                json!({
                    "success":false,
                    "error":"Chat boards changed in another client; review the latest catalog",
                    "errorCode":"CHAT_BOARD_REVISION_CONFLICT",
                    "retryable":true,
                    "catalog":{"revision":2,"boards":[updated]},
                })
            );
            assert_eq!(tokio::fs::read(fixture.path()).await.unwrap(), bytes);
            assert_eq!(fixture.events.borrow().len(), 2);
        })
        .await;
}

#[tokio::test]
async fn refuses_requests_that_are_not_board_writes_with_the_board_code() {
    LocalSet::new()
        .run_until(async {
            let fixture =
                Fixture::new(|| panic!("invalid input reached board ID generation")).await;
            let reorder = "/api/v1/chat-boards/order";
            for (method, path, body) in [
                (Method::POST, PATH, json!({"name":"Delivery"})),
                (
                    Method::POST,
                    PATH,
                    json!({"expectedRevision":-1,"name":"Delivery"}),
                ),
                (
                    Method::POST,
                    PATH,
                    json!({"expectedRevision":0.5,"name":"Delivery"}),
                ),
                (Method::POST, PATH, json!({"expectedRevision":0,"name":7})),
                (Method::POST, PATH, json!([0, "Delivery"])),
                (
                    Method::PUT,
                    PATH,
                    json!({"expectedRevision":0,"board":{"id":BOARD}}),
                ),
                (
                    Method::PUT,
                    PATH,
                    json!({"expectedRevision":0,"board":[BOARD, "Delivery", []]}),
                ),
                (
                    Method::DELETE,
                    PATH,
                    json!({"expectedRevision":0,"boardId":"board"}),
                ),
                (
                    Method::DELETE,
                    PATH,
                    json!({"expectedRevision":0,"boardId":BOARD,"name":"x"}),
                ),
                (
                    Method::PUT,
                    reorder,
                    json!({"expectedRevision":0,"orderedBoardIds":BOARD}),
                ),
                (
                    Method::PUT,
                    reorder,
                    json!({"expectedRevision":0,"orderedBoardIds":[BOARD, 7]}),
                ),
            ] {
                let (status, result) = call_at(&fixture.routes, method, path, body.clone()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(
                    result["errorCode"], CHAT_BOARD_ERROR_CODES.validation_failed,
                    "{body}"
                );
                assert_eq!(result["retryable"], false, "{body}");
            }
            assert_eq!(fixture.service.snapshot().revision, 0);
            assert!(!fixture.path().exists());
        })
        .await;
}
