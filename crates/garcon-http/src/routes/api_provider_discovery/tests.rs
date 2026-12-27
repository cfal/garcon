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
    post_body(routes, path, executor, &json!({"synthetic":true})).await
}

async fn post_body(
    routes: &RouteMap<Route>,
    path: &str,
    executor: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{path}?executorId={executor}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(body).unwrap().into()),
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

#[tokio::test]
async fn test_and_fetch_gate_saved_keys_on_the_normalized_draft_proxy() {
    tokio::task::LocalSet::new()
        .run_until(check_discovery_routes())
        .await;
}

async fn check_discovery_routes() {
    use garcon_base::reference_retention::ReferenceLease;
    use garcon_contract::provider_proxy::ProviderProxyPolicy;
    use garcon_js::SystemClock;
    use garcon_stores::api_providers::{
        access::ApiProviderAccess,
        assignments::ApiProviderAssignmentStore,
        service::{ApiProviderService, PreparedDiscovery, PreparedDiscoveryCredential},
        store::ApiProviderStore,
    };

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
        .await
        .unwrap();
    let assignments = ApiProviderAssignmentStore::open(dir).await.unwrap();
    assignments
        .bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))))
        .unwrap();
    let profiles = ApiProviderStore::open(dir, Rc::new(SystemClock))
        .await
        .unwrap();
    let service = ApiProviderService::new(ApiProviderAccess::new(
        profiles,
        assignments,
        Rc::new(|id| id == REMOTE),
    ));
    let proxy = json!({"mode":"custom","httpsProxy":"http://proxy.example"});
    let mut endpoint = json!({
        "protocol":"openai-compatible","baseUrl":"https://api.example/v1",
        "defaultModel":"synthetic","apiKey":{"action":"replace","value":"saved-key"}
    });
    let profile = service
        .create(
            json!({
                "templateId":"custom","label":"Example","proxy":proxy,"endpoint":endpoint
            }),
            REMOTE,
        )
        .await
        .unwrap()
        .entry;
    endpoint.as_object_mut().unwrap().shift_remove("apiKey");
    let captured = Rc::new(RefCell::new(Vec::new()));
    let requests = captured.clone();
    let routes = discovery_routes(async move |action, body, executor| {
        assert_eq!(executor, REMOTE);
        let prepared = match action {
            DiscoveryAction::Test => service.prepare_test(body, executor)?,
            DiscoveryAction::Models => service.prepare_discovery(body, executor)?,
        };
        match prepared {
            PreparedDiscovery::Answer(answer) => Ok(answer),
            PreparedDiscovery::Request(request) => {
                let credential = match request.credential {
                    PreparedDiscoveryCredential::None => "none".to_owned(),
                    PreparedDiscoveryCredential::Saved(reference) => {
                        format!("saved:{}", reference.revision)
                    }
                    PreparedDiscoveryCredential::Draft(key) => format!("draft:{}", key.expose()),
                };
                requests
                    .borrow_mut()
                    .push((request.target.proxy, credential));
                Ok(ApiProviderModelDiscoveryResponse {
                    success: true,
                    models: None,
                    error: None,
                })
            }
        }
    });
    let saved: ProviderProxyPolicy = serde_json::from_value(proxy).unwrap();
    for path in ["/api/v1/api-providers/test", MODELS] {
        let mut body = if path == MODELS {
            endpoint.clone()
        } else {
            let mut kept = endpoint.clone();
            kept["apiKey"] = json!({"action":"keep"});
            json!({"templateId":"custom","label":"Example","endpoint":kept})
        };
        body["apiProviderId"] = json!(profile.id);
        body["endpointId"] = json!(profile.endpoints[0].id);
        body["revision"] = json!(profile.revision);
        let refusal = json!({"success":false,"error":"Save the proxy change first or enter a key to test it."});
        assert_eq!(
            post_body(&routes, path, REMOTE, &body).await,
            (StatusCode::OK, refusal.clone())
        );
        body["proxy"] = json!({"mode":"direct"});
        assert_eq!(
            post_body(&routes, path, REMOTE, &body).await,
            (StatusCode::OK, refusal)
        );
        for invalid in [
            Value::Null,
            json!({"mode":"custom","httpsProxy":"http://private@proxy.example"}),
        ] {
            body["proxy"] = invalid;
            let (status, error) = post_body(&routes, path, REMOTE, &body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(error["errorCode"], "VALIDATION_FAILED");
            assert_eq!(error["error"], "Invalid proxy");
            let message = error.to_string();
            for private in ["private", "proxy.example", "saved-key"] {
                assert!(!message.contains(private));
            }
        }
        assert!(captured.borrow().is_empty());
        body["proxy"] = json!({"mode":"custom","httpsProxy":"http://proxy.example/"});
        let success = (StatusCode::OK, json!({"success":true}));
        assert_eq!(post_body(&routes, path, REMOTE, &body).await, success);
        body["proxy"] = json!({"mode":"direct"});
        let mut explicit = body.clone();
        let target = if path == MODELS {
            &mut explicit
        } else {
            &mut explicit["endpoint"]
        };
        target["apiKey"] = if path == MODELS {
            json!("draft-key")
        } else {
            json!({"action":"replace","value":"draft-key"})
        };
        assert_eq!(post_body(&routes, path, REMOTE, &explicit).await, success);
        let mut standalone = explicit.clone();
        standalone["apiProviderId"] = json!("unrelated");
        standalone.as_object_mut().unwrap().remove("endpointId");
        standalone.as_object_mut().unwrap().remove("revision");
        standalone.as_object_mut().unwrap().remove("proxy");
        assert_eq!(post_body(&routes, path, REMOTE, &standalone).await, success);
        let target = if path == MODELS {
            &mut body
        } else {
            &mut body["endpoint"]
        };
        target["modelDiscovery"] = json!("ollama-tags");
        assert_eq!(post_body(&routes, path, REMOTE, &body).await, success);
        assert_eq!(
            captured.take(),
            vec![
                (saved.clone(), format!("saved:{}", profile.revision)),
                (ProviderProxyPolicy::Direct, "draft:draft-key".to_owned()),
                (ProviderProxyPolicy::Inherit, "draft:draft-key".to_owned()),
                (ProviderProxyPolicy::Direct, "none".to_owned()),
            ]
        );
    }
}
