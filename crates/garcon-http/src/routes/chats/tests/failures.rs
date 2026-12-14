use garcon_base::{KeyedLock, panic_containment::test_fault};
use http::{HeaderMap, Request, header::CONTENT_TYPE};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{RequestBody, panic_child},
};

use super::{archive::Fixture, *};

const PIN: &str = "/api/v1/chats/pin";
const ARCHIVE: &str = "/api/v1/chats/archive";
const REORDER: &str = "/api/v1/chats/reorder";
const SORT: &str = "/api/v1/chats/sort";
const SELECT: &str = "/api/v1/chats/last-selected";
const UNKNOWN_CHAT: &str = "1000000000000999";
const SHUTTING_DOWN: &str = r#"{"success":false,"error":"The server is shutting down","errorCode":"SERVER_SHUTTING_DOWN","retryable":true}"#;
const INTERNAL: &str = r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#;

type Reply = (StatusCode, HeaderMap, String);

fn text((status, headers, body): (StatusCode, HeaderMap, Vec<u8>)) -> Reply {
    (status, headers, String::from_utf8(body).unwrap())
}

async fn route_reply(routes: &RouteMap<Route>, method: Method, path: &str, body: Value) -> Reply {
    let url = url::Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::builder()
        .method(&method)
        .uri(url.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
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
    text((reply.status(), reply.headers().clone(), bytes.to_vec()))
}

async fn order_failures() -> Vec<Reply> {
    let cancel_lock_waits = CancellationToken::new();
    let f = Fixture::with_locks(Rc::new(KeyedLock::default()), cancel_lock_waits.clone()).await;
    let pin = || serde_json::to_vec(&json!({"chatId": B})).unwrap();
    let contained = {
        let _fault = test_fault::arm_once("http.chat_order.toggle");
        text(f.reply(Method::POST, PIN, pin()).await)
    };
    cancel_lock_waits.cancel();
    let shut_down = text(f.reply(Method::POST, PIN, pin()).await);
    assert!(f.settings.snapshot().pinned_chat_ids.is_empty());
    vec![contained, shut_down]
}

async fn selection_failures() -> Vec<Reply> {
    let dir = tempfile::tempdir().unwrap();
    let routes = create_chat_list_routes(&Rc::new(test_routes(dir.path()).await));
    let mut replies = Vec::new();
    for body in [json!({}), json!({"chatId": "1000000000000999"})] {
        replies.push(route_reply(&routes, Method::PUT, SELECT, body).await);
    }
    replies
}

#[tokio::test]
async fn order_and_selection_failures_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let mut replies = order_failures().await;
            replies.extend(selection_failures().await);
            let expected = [
                (StatusCode::INTERNAL_SERVER_ERROR, INTERNAL),
                (StatusCode::SERVICE_UNAVAILABLE, SHUTTING_DOWN),
                (
                    StatusCode::BAD_REQUEST,
                    r#"{"success":false,"error":"chatId is required","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                ),
                (
                    StatusCode::NOT_FOUND,
                    r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
                ),
            ];
            assert_eq!(replies.len(), expected.len());
            for ((status, headers, body), (expected_status, expected_body)) in
                replies.into_iter().zip(expected)
            {
                assert_eq!(status, expected_status, "{body}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(body, expected_body);
            }
        })
        .await;
}

struct OrderRefusal {
    method: Method,
    path: &'static str,
    body: Value,
    status: StatusCode,
    reply: &'static str,
}

fn order_refusal_cases() -> [OrderRefusal; 8] {
    let refusal = |method, path, body, status, reply| OrderRefusal {
        method,
        path,
        body,
        status,
        reply,
    };
    [
        refusal(
            Method::POST,
            PIN,
            json!({}),
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"error":"chatId is required","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        ),
        refusal(
            Method::POST,
            PIN,
            json!({"chatId": UNKNOWN_CHAT}),
            StatusCode::NOT_FOUND,
            r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
        ),
        refusal(
            Method::PUT,
            PIN,
            json!({"chatId": B}),
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"error":"Invalid desired pinned state","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        ),
        refusal(
            Method::PUT,
            ARCHIVE,
            json!({"chatId": B}),
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"error":"Invalid desired archived state","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        ),
        refusal(
            Method::POST,
            REORDER,
            json!({}),
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"error":"Invalid chat reorder request","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        ),
        refusal(
            Method::POST,
            REORDER,
            json!({"chatId": UNKNOWN_CHAT, "placement": {"kind": "boundary", "boundary": "top"}}),
            StatusCode::NOT_FOUND,
            r#"{"success":false,"error":"Chat not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
        ),
        refusal(
            Method::POST,
            REORDER,
            json!({
                "chatId": A,
                "placement": {"kind": "relative", "referenceChatId": UNKNOWN_CHAT, "position": "after"}
            }),
            StatusCode::NOT_FOUND,
            r#"{"success":false,"error":"Reference chat not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
        ),
        refusal(
            Method::POST,
            SORT,
            json!({}),
            StatusCode::BAD_REQUEST,
            r#"{"success":false,"error":"Invalid chat order sort request","errorCode":"VALIDATION_FAILED","retryable":false}"#,
        ),
    ]
}

async fn order_refusals() -> Vec<Reply> {
    let f = Fixture::new().await;
    let mut replies = Vec::new();
    for case in order_refusal_cases() {
        let body = serde_json::to_vec(&case.body).unwrap();
        replies.push(text(f.reply(case.method, case.path, body).await));
    }
    let state = f.settings.snapshot();
    assert!(state.pinned_chat_ids.is_empty());
    assert!(state.archived_chat_ids.is_empty());
    replies
}

#[tokio::test]
async fn order_refusals_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let replies = order_refusals().await;
            let cases = order_refusal_cases();
            assert_eq!(replies.len(), cases.len());
            for ((status, headers, body), case) in replies.into_iter().zip(cases) {
                assert_eq!(status, case.status, "{body}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(body, case.reply);
            }
        })
        .await;
}

#[test]
fn order_refusals_are_never_reported_as_unhandled() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::chats::tests::failures::order_refusals_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        order_refusals().await;
    });
}

#[test]
fn order_and_selection_failures_log_only_the_contained_panic() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::chats::tests::failures::order_and_selection_failures_log_only_the_contained_panic",
    ) {
        let contained = panic_child::report(
            "[lib:http-route] Unhandled route error",
            "http.chat_order.toggle panicked: test fault at http.chat_order.toggle",
        );
        assert_eq!(stderr.matches(&contained).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        assert!(!stderr.contains("[http:error]"), "{stderr}");
        return;
    }
    panic_child::run_local(async {
        order_failures().await;
        selection_failures().await;
    });
}
