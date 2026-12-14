use std::cell::Cell;

use garcon_base::panic_containment::test_fault;
use http::Request;
use serde_json::Value;
use tokio::task::LocalSet;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody, WorkspaceWriteFence},
    listener::{RequestBody, panic_child},
};

use super::*;

const PATH: &str = "/api/v1/chats/title/generate";
const CHAT: &str = "1000000000000001";
const MESSAGE: &str = "Plan the synthetic release";

type Reply = (StatusCode, http::HeaderMap, String);

async fn exchange(
    routes: &RouteMap<Route>,
    input: Value,
    writes: Option<WorkspaceWriteFence>,
) -> Reply {
    let uri = format!("http://localhost{PATH}");
    let request = Request::post(uri.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(input.to_string().into_bytes().into()),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&Method::POST],
        request,
        Url::parse(&uri).unwrap(),
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()).with_workspace_writes(writes),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    let body = String::from_utf8(body.to_vec()).unwrap();
    (reply.status(), reply.headers().clone(), body)
}

async fn post(routes: &RouteMap<Route>, input: Value) -> (StatusCode, Value) {
    let (status, _, body) = exchange(routes, input, None).await;
    (
        status,
        garcon_js::json::from_slice(body.as_bytes()).unwrap(),
    )
}

#[tokio::test]
async fn generates_a_title_from_the_supplied_user_message() {
    let calls = Rc::new(Cell::new(0));
    let invoked = calls.clone();
    let routes = title_routes(
        |chat| chat == CHAT,
        async move |chat, message, signal| {
            assert_eq!((chat, message), (CHAT, MESSAGE));
            assert!(!signal.is_cancelled());
            invoked.set(invoked.get() + 1);
            Ok(GenerateChatTitleResult {
                chat_id: chat.into(),
                title: "Synthetic release".into(),
            })
        },
    );
    for sequence in [None, Some(Value::Null), Some(json!(0)), Some(json!(1e30))] {
        let mut input = json!({"chatId": format!(" {CHAT} "), "message": format!(" {MESSAGE} "), "unknown": true});
        if let Some(sequence) = sequence {
            input["messageSeq"] = sequence;
        }
        assert_eq!(
            post(&routes, input).await,
            (
                StatusCode::OK,
                json!({"success":true,"chatId": CHAT,"title":"Synthetic release"})
            )
        );
    }
    assert_eq!(calls.get(), 4);
}

#[tokio::test]
async fn returns_title_generation_errors_from_the_generator() {
    let routes = title_routes(
        |chat| chat == CHAT,
        async |chat, message, _| {
            assert_eq!((chat, message), (CHAT, MESSAGE));
            Err(TitleGenerationError(DomainError::new(
                ErrorCode::TITLE_GENERATION_UNAVAILABLE,
                "Title generation is unavailable because no generation model is configured or ready.",
                409,
                false,
            )))
        },
    );
    let (status, body) = post(&routes, json!({"chatId": CHAT, "message": MESSAGE})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"success": false, "errorCode":"TITLE_GENERATION_UNAVAILABLE", "retryable":false,
        "error":"Title generation is unavailable because no generation model is configured or ready."})
    );
}

#[tokio::test]
async fn rejects_a_missing_chat() {
    let routes = title_routes(
        |chat| {
            assert_eq!(chat, CHAT);
            false
        },
        async |_, _, _| panic!("a missing chat must not reach generation"),
    );
    let (status, body) = post(&routes, json!({"chatId": CHAT, "message": MESSAGE})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errorCode"], "SESSION_NOT_FOUND");
}

#[tokio::test]
async fn rejects_a_null_body_as_nonretryable_validation() {
    let routes = title_routes(
        |_| panic!("invalid input must not reach the registry"),
        async |_, _, _| panic!("invalid input must not reach generation"),
    );
    let (status, body) = post(&routes, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(body["retryable"], false);
}

#[tokio::test]
async fn rejects_a_blank_message() {
    let routes = title_routes(
        |_| panic!("invalid input must not reach the registry"),
        async |_, _, _| panic!("invalid input must not reach generation"),
    );
    let (status, body) = post(&routes, json!({"chatId": CHAT, "message": "   "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert!(body["error"].as_str().unwrap().contains("message"));
}

#[tokio::test]
async fn refuses_invalid_title_sequences_before_registry_lookup() {
    let calls = Rc::new(Cell::new(0));
    let observed = calls.clone();
    let routes = title_routes(
        move |_| {
            observed.set(observed.get() + 1);
            false
        },
        async |_, _, _| panic!("invalid input must not reach generation"),
    );
    for value in [json!(-1), json!(0.5), json!("1"), json!(false), json!({})] {
        let (status, body) = post(
            &routes,
            json!({"chatId": CHAT, "message": MESSAGE, "messageSeq": value}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}: {body}");
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
        assert_eq!(body["retryable"], false);
        assert!(body["error"].as_str().unwrap().contains("messageSeq"));
    }
    assert_eq!(calls.get(), 0);
}

const UNKNOWN_CHAT: &str = "1000000000000002";

#[derive(Clone, Copy)]
enum Writes {
    Open,
    Closed,
    Faulted,
}

struct TitleFailure {
    chat: &'static str,
    writes: Writes,
    status: StatusCode,
    reply: &'static str,
}

const TITLE_FAILURES: [TitleFailure; 4] = [
    TitleFailure {
        chat: CHAT,
        writes: Writes::Open,
        status: StatusCode::CONFLICT,
        reply: r#"{"success":false,"error":"Title generation is unavailable because no generation model is configured or ready.","errorCode":"TITLE_GENERATION_UNAVAILABLE","retryable":false}"#,
    },
    TitleFailure {
        chat: UNKNOWN_CHAT,
        writes: Writes::Open,
        status: StatusCode::NOT_FOUND,
        reply: r#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#,
    },
    TitleFailure {
        chat: CHAT,
        writes: Writes::Closed,
        status: StatusCode::SERVICE_UNAVAILABLE,
        reply: r#"{"success":false,"error":"The server is shutting down","errorCode":"SERVER_SHUTTING_DOWN","retryable":true}"#,
    },
    TitleFailure {
        chat: CHAT,
        writes: Writes::Faulted,
        status: StatusCode::INTERNAL_SERVER_ERROR,
        reply: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
    },
];

async fn title_failures() -> Vec<Reply> {
    let routes = title_routes(
        |chat| chat == CHAT,
        async |chat, message, _| {
            assert_eq!((chat, message), (CHAT, MESSAGE));
            Err(TitleGenerationError(DomainError::new(
                ErrorCode::TITLE_GENERATION_UNAVAILABLE,
                "Title generation is unavailable because no generation model is configured or ready.",
                409,
                false,
            )))
        },
    );
    let mut replies = Vec::new();
    for case in &TITLE_FAILURES {
        let writes = WorkspaceWriteFence::default();
        let _fault = matches!(case.writes, Writes::Faulted)
            .then(|| test_fault::arm_once("http.workspace_write"));
        if matches!(case.writes, Writes::Closed) {
            writes.close();
        }
        let input = json!({"chatId": case.chat, "message": MESSAGE});
        replies.push(exchange(&routes, input, Some(writes)).await);
    }
    replies
}

#[tokio::test]
async fn title_failures_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            let replies = title_failures().await;
            assert_eq!(replies.len(), TITLE_FAILURES.len());
            for ((status, headers, body), case) in replies.into_iter().zip(&TITLE_FAILURES) {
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
fn title_failures_report_only_the_contained_panic() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::title_generation::tests::title_failures_report_only_the_contained_panic",
    ) {
        assert_eq!(
            stderr
                .matches("[lib:http-route] Unhandled route error")
                .count(),
            1,
            "{stderr}"
        );
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    panic_child::run_local(async {
        assert_eq!(title_failures().await.len(), TITLE_FAILURES.len());
    });
}
