use http::Request;
use serde_json::Value;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    controller_cli_routes::tests::cli_route_failure,
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::{ForwardedDispatch, HttpRouteContext, RouteBody},
    listener::RequestBody,
    route_request::ForwardedCall,
};

use super::*;

fn context() -> HttpRouteContext {
    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into())
}

fn decoded(body: Option<&[u8]>) -> Value {
    body.map_or(Value::Null, |body| {
        garcon_js::json::from_slice(body).unwrap()
    })
}

async fn through_http(
    route: &Route,
    body: &Value,
    signal: CancellationToken,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{CHAT_CATALOG_PATH}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(garcon_js::json::to_vec(body).unwrap().into()),
            signal,
        ))
        .unwrap();
    let reply = invoke_raw_route(route, request, url, context())
        .await
        .map(|reply| {
            reply.map(|body| {
                let RouteBody::Buffered(body) = body else {
                    panic!("expected a buffered reply");
                };
                body
            })
        })
        .unwrap_or_else(|error| cli_route_failure(error.as_ref()));
    (reply.status(), decoded(reply.body().as_deref()))
}

async fn forwarded(route: &Route, body: &Value, signal: CancellationToken) -> (StatusCode, Value) {
    let call = ForwardedCall {
        path: CHAT_CATALOG_PATH.into(),
        query: Vec::new(),
        body: garcon_js::json::Opaque::from_value(body.clone()),
        signal,
    };
    let ForwardedDispatch::Shared(reply) = route.handle_forwarded(call, context()) else {
        panic!("the catalog route must be a shared route");
    };
    let reply = invoke_shared_route(reply)
        .await
        .unwrap_or_else(|error| cli_route_failure(error.as_ref()));
    (reply.status(), decoded(reply.body().as_deref()))
}

#[tokio::test]
async fn forwarded_and_http_catalog_pages_answer_alike() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let routes = create_chat_list_routes(&Rc::new(test_routes(dir.path()).await));
            let route = &routes[CHAT_CATALOG_PATH][&Method::POST];
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let oversized = json!({"limit":2,"offset":0,"filter":"x".repeat(64 * 1024)});
            for (body, signal, status) in [
                (
                    json!({"limit":2,"offset":0}),
                    CancellationToken::new(),
                    Some(200),
                ),
                (oversized, CancellationToken::new(), Some(413)),
                (
                    json!({"limit":"synthetic","offset":0}),
                    CancellationToken::new(),
                    Some(400),
                ),
                (json!({"limit":2,"offset":0}), cancelled, None),
            ] {
                let http = through_http(route, &body, signal.clone()).await;
                if let Some(status) = status {
                    assert_eq!(http.0, status, "{body}");
                }
                assert_eq!(forwarded(route, &body, signal).await, http, "{body}");
            }
        })
        .await;
}
