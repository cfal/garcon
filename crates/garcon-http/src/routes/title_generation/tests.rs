use std::cell::Cell;

use http::Request;
use serde_json::Value;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chats/title/generate";
const CHAT: &str = "1000000000000001";
const MESSAGE: &str = "Plan the synthetic release";

async fn post(routes: &RouteMap<Route>, input: Value) -> (StatusCode, Value) {
    let uri = format!("http://localhost{PATH}");
    let request = Request::post(uri.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::buffered(
            input.to_string().into_bytes().into(),
            Default::default(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&Method::POST],
        request,
        Url::parse(&uri).unwrap(),
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected JSON");
    };
    (reply.status(), garcon_js::json::from_slice(body).unwrap())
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
