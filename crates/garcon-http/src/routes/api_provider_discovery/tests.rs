use std::cell::{Cell, RefCell};

use garcon_base::json_file_store::JsonFileStore;
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentCallError, AgentDeliveryOutcome},
};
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
const MODELS: &str = "/api/v1/api-providers/models";

async fn post(routes: &RouteMap<Route>, path: &str, executor: &str) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}?executorId={executor}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(bytes::Bytes::from_static(br#"{"synthetic":true}"#)),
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
async fn codes_existing_provider_input_failures_at_s() {
    let routes = discovery_routes(async |action, body, executor| {
        assert_eq!(action, DiscoveryAction::Models);
        assert_eq!(executor, LOCAL_EXECUTOR_ID);
        assert_eq!(*body, json!({"synthetic": true}));
        Err("endpoint.baseUrl is required".into())
    });
    assert_eq!(
        post(&routes, MODELS, LOCAL_EXECUTOR_ID).await,
        (
            StatusCode::BAD_REQUEST,
            json!({
                "success": false, "error": "endpoint.baseUrl is required",
                "errorCode": "VALIDATION_FAILED", "retryable": false,
            }),
        )
    );
}

#[tokio::test]
async fn reports_corrupt_provider_state_as_an_opaque_server_error_at_s() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("api-providers.json");
    tokio::fs::write(&file, "{broken").await.unwrap();
    let read_error = || async {
        JsonFileStore::default()
            .read_json_state_file(&file, || (), |_| Ok(()))
            .await
            .unwrap_err()
    };
    let expected = json!({
        "success": false, "error": "Internal server error",
        "errorCode": "INTERNAL_ERROR", "retryable": true,
    });
    let profile_reply = provider_storage_error(Box::new(read_error().await)).unwrap();
    assert_eq!(profile_reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let profile_body: Value =
        garcon_js::json::from_slice(profile_reply.body().as_deref().unwrap()).unwrap();
    assert_eq!(profile_body, expected);

    let error = RefCell::new(Some(read_error().await));
    let routes = discovery_routes(async move |action, _, _| {
        assert_eq!(action, DiscoveryAction::Models);
        Err(error.borrow_mut().take().unwrap().into())
    });
    assert_eq!(
        post(&routes, MODELS, LOCAL_EXECUTOR_ID).await,
        (StatusCode::INTERNAL_SERVER_ERROR, expected)
    );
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
