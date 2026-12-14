use std::time::Duration;

use garcon_contract::chat_clear::{ClearChatResponse, ClearChatTarget};
use http::Request;
use tokio::{sync::Notify, time::timeout};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/chats/clear";
const CHAT: &str = "1780000000000001";

fn body(ordinal: i32) -> Value {
    serde_json::json!({"chatId": CHAT,"transcriptViewId":"view-1","lastOrdinal":ordinal,"target":{"kind":"all"}})
}

async fn post(
    routes: &RouteMap<Route>,
    body: Value,
    signal: CancellationToken,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
            signal,
        ))
        .unwrap();
    let reply = invoke_raw_route(
        &routes[PATH][&Method::POST],
        request,
        url,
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
async fn refuses_the_object_form_of_a_clear_target_kind_before_dispatch() {
    let routes = clear_routes(async |_, _| panic!("an object-form target reached the mutation"));
    for target in [
        serde_json::json!({"kind": {"all": null}}),
        serde_json::json!({"kind": {"before-message": null}, "ordinal": 2}),
    ] {
        let mut input = body(4);
        input["target"] = target.clone();
        let (status, error) = post(&routes, input, CancellationToken::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{target}");
        assert_eq!(error["errorCode"], "VALIDATION_FAILED", "{target}");
    }
}

#[tokio::test]
async fn validates_before_dispatch_and_passes_the_captured_target_and_cancellation_signal() {
    let invalid = clear_routes(async |_, _| panic!("invalid target reached the mutation"));
    let (status, error) = post(&invalid, body(-1), CancellationToken::new()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["errorCode"], "VALIDATION_FAILED");

    let started = Rc::new(Notify::new());
    let dispatched = started.clone();
    let valid = clear_routes(async move |request, signal| {
        assert_eq!(request.chat_id.as_str(), CHAT);
        assert_eq!(request.transcript_view_id, "view-1");
        assert_eq!(request.last_ordinal, 4);
        assert_eq!(request.target, ClearChatTarget::All);
        assert!(!signal.is_cancelled());
        dispatched.notify_one();
        signal.cancelled().await;
        Ok(ClearChatResponse {
            success: true,
            chat_id: request.chat_id,
            transcript_view_id: "view-2".into(),
        })
    });
    let signal = CancellationToken::new();
    let cancel = async {
        started.notified().await;
        signal.cancel();
    };
    let (reply, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(post(&valid, body(4), signal.clone()), cancel)
    })
    .await
    .unwrap();
    assert_eq!(
        reply,
        (
            StatusCode::OK,
            serde_json::json!({"success":true,"chatId":CHAT,"transcriptViewId":"view-2"})
        )
    );
}

#[tokio::test]
async fn preserves_typed_conflict_errors() {
    let routes = clear_routes(async |_, _| {
        Err(DomainError::new(ErrorCode::CHAT_RUNNING, "Busy", 409, true).into())
    });
    assert_eq!(
        post(&routes, body(4), CancellationToken::new()).await,
        (
            StatusCode::CONFLICT,
            serde_json::json!({"success":false,"error":"Busy","errorCode":"CHAT_RUNNING","retryable":true})
        )
    );
}

fn clear_request(input: &Value) -> Result<ClearChatRequest, Box<dyn Error>> {
    Ok(super::clear_request(typed(input)?)?)
}

fn clear_body() -> Value {
    serde_json::json!({"chatId": CHAT, "transcriptViewId": "view-1", "lastOrdinal": 9, "target": {"kind": "all"}})
}

#[test]
fn requires_an_explicit_bounded_target_without_full_clear_fallbacks() {
    let mut input = clear_body();
    input["target"] = serde_json::json!({"kind": "before-message", "ordinal": 4});
    assert_eq!(
        serde_json::json!(clear_request(&input).unwrap())["target"],
        input["target"]
    );
    for target in [
        Value::Null,
        serde_json::json!({}),
        serde_json::json!({"kind": "all", "ordinal": 4}),
    ] {
        input["target"] = target;
        assert!(clear_request(&input).is_err());
    }
    for ordinal in [
        serde_json::json!(0),
        serde_json::json!(10),
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!("4"),
    ] {
        input["target"] = serde_json::json!({"kind": "before-message", "ordinal": ordinal});
        assert!(clear_request(&input).is_err());
    }
    input.as_object_mut().unwrap().remove("target");
    assert!(clear_request(&input).is_err());
}

#[test]
fn requires_a_captured_view_and_watermark() {
    let mut input = clear_body();
    assert_eq!(serde_json::json!(clear_request(&input).unwrap()), input);
    input["lastOrdinal"] = serde_json::json!(0);
    assert_eq!(clear_request(&input).unwrap().last_ordinal, 0);
}

#[test]
fn rejects_malformed_input() {
    for input in [Value::Null, serde_json::json!({})] {
        assert!(clear_request(&input).is_err());
    }
    for (key, replacement) in [
        ("chatId", serde_json::json!("bad")),
        ("transcriptViewId", serde_json::json!("")),
        ("lastOrdinal", serde_json::json!(-1)),
        ("lastOrdinal", serde_json::json!(0.5)),
        ("lastOrdinal", serde_json::json!(f64::INFINITY)),
        ("lastOrdinal", serde_json::json!("9")),
    ] {
        let mut input = clear_body();
        input[key] = replacement;
        assert!(clear_request(&input).is_err(), "{input}");
    }
    let mut input = clear_body();
    input.as_object_mut().unwrap().remove("lastOrdinal");
    assert!(clear_request(&input).is_err());
}
