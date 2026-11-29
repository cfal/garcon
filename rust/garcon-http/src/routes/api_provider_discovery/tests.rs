use std::cell::Cell;

use garcon_base::domain_error::DomainError;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome};
use http::Request;
use serde_json::json;
use url::Url;

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

async fn post(routes: &RouteMap<Route>, path: &str, executor: &str) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}?executorId={executor}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::buffered(
            bytes::Bytes::from_static(br#"{"synthetic":true}"#),
            Default::default(),
        ))
        .unwrap();
    let response = invoke_raw_route(
        &routes[path][&Method::POST],
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected JSON response");
    };
    (
        response.status(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

#[tokio::test]
async fn qualifies_s_by_executor_and_preserves_typed_failures() {
    for (path, action) in [
        ("/api/v1/api-providers/test", DiscoveryAction::Test),
        ("/api/v1/api-providers/models", DiscoveryAction::Models),
    ] {
        let calls = Rc::new(Cell::new(0));
        let dispatched = calls.clone();
        let routes = discovery_routes(async move |actual_action, body, executor| {
            assert_eq!(actual_action, action);
            assert_eq!(executor, REMOTE);
            assert_eq!(*body, json!({"synthetic": true}));
            let call = dispatched.get();
            dispatched.set(call + 1);
            match call {
                0 => Ok(ApiProviderModelDiscoveryResponse {
                    success: true,
                    models: None,
                    error: None,
                }),
                1 => Err(DomainError::new(
                    ErrorCode::EXECUTOR_UNAVAILABLE,
                    "Executor unavailable",
                    503,
                    true,
                )
                .into()),
                2 => Err(AgentCallError::new(
                    AgentDeliveryOutcome::Unknown,
                    "Executor disconnected",
                )
                .into()),
                _ => panic!("unexpected probe dispatch"),
            }
        });
        assert_eq!(
            post(&routes, path, REMOTE).await,
            (StatusCode::OK, json!({"success": true}))
        );
        let (status, response) = post(&routes, path, REMOTE).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response["errorCode"], "EXECUTOR_UNAVAILABLE");
        let (status, response) = post(&routes, path, REMOTE).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response["errorCode"], "OUTCOME_UNKNOWN");
        let (status, _) = post(&routes, path, "invalid").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(calls.get(), 3);
    }
}
