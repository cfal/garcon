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
        .body(RequestBody::buffered(
            serde_json::to_vec(&body).unwrap().into(),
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
