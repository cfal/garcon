use std::cell::Cell;

use garcon_contract::{
    agents::AgentCatalogEntry, prompt_refinement::PROMPT_REFINEMENT_DRAFT_MAX_LENGTH,
};
use garcon_execution::{
    generation_config_source::{AgentAuthMap, AgentReadinessMap, GenerationDiscoveryAgents},
    generation_services::{GenerationQuery, GenerationUiSettings},
    runtime_router::SingleQueryOptions,
    types::ExecutionOperationResult,
};
use garcon_js::{ManualClock, json::Opaque};
use http::Request;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
};

use super::*;

const PATH: &str = "/api/v1/prompts/refine";

#[derive(Default)]
struct Provider {
    settings: Cell<u32>,
    queries: Cell<u32>,
    fail: bool,
}

impl GenerationUiSettings for Provider {
    fn ui_settings(&self) -> Opaque {
        self.settings.set(self.settings.get() + 1);
        json!({"promptRefinement": {"agentId": "claude", "model": "opus", "thinkingMode": "none"}})
            .into()
    }
}

#[async_trait::async_trait(?Send)]
impl GenerationDiscoveryAgents for Provider {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        panic!("explicit model selection does not require discovery");
    }

    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        panic!("explicit model selection does not require readiness");
    }

    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        panic!("explicit model selection does not require a catalog");
    }
}

#[async_trait::async_trait(?Send)]
impl GenerationQuery for Provider {
    async fn run(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        self.queries.set(self.queries.get() + 1);
        assert!(prompt.contains("rough request"));
        assert_eq!(options.agent_id, "claude");
        assert_eq!(options.model, Some("opus"));
        if self.fail {
            return Err("private provider detail".into());
        }
        Ok("Refined request".into())
    }

    fn runs_tools_without_permission(&self, _: &str, _: &str) -> bool {
        false
    }
}

fn services(provider: &Rc<Provider>) -> GenerationServices {
    GenerationServices {
        settings: provider.clone(),
        discovery: provider.clone(),
        query: provider.clone(),
    }
}

fn route(provider: &Rc<Provider>) -> Route {
    let routes = create_prompt_refinement_routes(
        Rc::new(services(provider)),
        false,
        Rc::new(ManualClock::new(0)),
    )
    .unwrap();
    routes[PATH][&Method::POST].clone()
}

async fn post(route: &Route, body: Vec<u8>) -> (StatusCode, Value) {
    post_with_cancellation(route, body, CancellationToken::new()).await
}

async fn exchange(
    route: &Route,
    body: Vec<u8>,
    cancellation: CancellationToken,
) -> (StatusCode, http::HeaderMap, bytes::Bytes) {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(body.into()),
            cancellation,
        ))
        .unwrap();
    let response = invoke_raw_route(
        route,
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected a JSON response");
    };
    (response.status(), response.headers().clone(), body.clone())
}

async fn post_with_cancellation(
    route: &Route,
    body: Vec<u8>,
    cancellation: CancellationToken,
) -> (StatusCode, Value) {
    let (status, _, body) = exchange(route, body, cancellation).await;
    (status, garcon_js::json::from_slice(&body).unwrap())
}

fn draft(value: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"draft": value, "target": "prompt"})).unwrap()
}

#[tokio::test]
async fn route_failure_reports_the_domain_error_without_its_cause() {
    LocalSet::new()
        .run_until(async {
            let services = services(&Rc::new(Provider { fail: true, ..Default::default() }));
            for (request, status, expected) in [
                (
                    json!({ "draft": " ", "target": "prompt" }),
                    StatusCode::BAD_REQUEST,
                    r#"{"success":false,"error":"A non-empty draft within the supported size limit is required.","errorCode":"PROMPT_REFINEMENT_INVALID_REQUEST","retryable":false}"#,
                ),
                (
                    json!({
                        "draft": "x".repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH + 1),
                        "target": "prompt",
                    }),
                    StatusCode::PAYLOAD_TOO_LARGE,
                    r#"{"success":false,"error":"The prompt draft exceeds the supported size limit.","errorCode":"PROMPT_REFINEMENT_INPUT_TOO_LONG","retryable":false}"#,
                ),
                (
                    json!({ "draft": "rough request", "target": "prompt" }),
                    StatusCode::BAD_GATEWAY,
                    r#"{"success":false,"error":"Prompt refinement failed. Check the configured provider and model.","errorCode":"PROMPT_REFINEMENT_FAILED","retryable":true}"#,
                ),
            ] {
                let error = match decode_refinement_request(&request) {
                    Ok(input) => refine_prompt(&input, &services, None).await.unwrap_err(),
                    Err(error) => error,
                };
                let reply = route_failure(error).into_response().unwrap();
                assert_eq!(reply.status(), status);
                assert_eq!(reply.headers().len(), 1);
                assert_eq!(
                    reply.headers()[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(reply.body().as_deref(), Some(expected.as_bytes()));
            }
        })
        .await;
}

#[test]
fn route_failure_reports_an_unexpected_error() {
    let root = tempfile::tempdir().unwrap();
    let error = std::fs::read(root.path().join("missing-prompt-file")).unwrap_err();
    let reply = route_failure(error.into()).into_response().unwrap();
    assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        reply.body().as_deref(),
        Some(br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#.as_slice())
    );
}

#[test]
fn reports_a_cancelled_refinement_once_without_querying_the_model() {
    use crate::listener::panic_child;

    if let Some(stderr) = panic_child::stderr_of(
        "routes::prompt_refinement::tests::reports_a_cancelled_refinement_once_without_querying_the_model",
    ) {
        assert_eq!(
            stderr.trim(),
            "[http:error] Unhandled route error: The operation was aborted."
        );
        return;
    }
    panic_child::run_local(async {
        let provider = Rc::new(Provider::default());
        let route = route(&provider);
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let (status, body) =
            post_with_cancellation(&route, draft("rough request"), cancellation).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body,
            json!({
                "success": false, "error": "Internal server error",
                "errorCode": "INTERNAL_ERROR", "retryable": true,
            })
        );
        assert_eq!(provider.queries.get(), 0);
    });
}

#[tokio::test]
async fn keeps_the_endpoint_authenticated_and_returns_the_typed_response() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let route = route(&provider);
            assert!(!route.metadata.no_auth);
            let (status, body) = post(&route, draft("rough request")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                body,
                json!({"success": true, "refinedPrompt": "Refined request"})
            );
            assert_eq!(provider.queries.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn returns_structured_validation_and_provider_errors_without_raw_details() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider {
                fail: true,
                ..Default::default()
            });
            let route = route(&provider);
            for (payload, expected_status, code, retryable) in [
                (
                    draft(" "),
                    StatusCode::BAD_REQUEST,
                    "PROMPT_REFINEMENT_INVALID_REQUEST",
                    false,
                ),
                (
                    draft(&"x".repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH + 1)),
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "PROMPT_REFINEMENT_INPUT_TOO_LONG",
                    false,
                ),
                (
                    draft("rough request"),
                    StatusCode::BAD_GATEWAY,
                    "PROMPT_REFINEMENT_FAILED",
                    true,
                ),
            ] {
                let (status, body) = post(&route, payload).await;
                assert_eq!(status, expected_status);
                assert_eq!(body["success"], false);
                assert_eq!(body["errorCode"], code);
                assert_eq!(body["retryable"], retryable);
                assert!(!body.to_string().contains("private provider detail"));
            }
            assert_eq!(provider.settings.get(), 1);
            assert_eq!(provider.queries.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn refuses_a_lone_surrogate_in_any_draft_before_querying_the_model() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let route = route(&provider);
            let oversized = "x".repeat(garcon_contract::tickets::TICKET_LIMITS.body_bytes);
            for request in [
                r#"{"draft":"rough request \ud800","target":"prompt"}"#.to_owned(),
                r#"{"draft":"rough request \ud800","target":"ticket-description"}"#.to_owned(),
                r#"{"draft":"rough request \udc00","target":"ticket-comment"}"#.to_owned(),
                format!(r#"{{"draft":"{oversized}\ud800","target":"ticket-comment"}}"#),
                r#"{"draft":"overwritten \ud800","draft":"rough request \ufffd","target":"ticket-description"}"#.to_owned(),
            ] {
                let (status, body) = post(&route, request.into_bytes()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(body["errorCode"], "VALIDATION_FAILED");
                assert_eq!(body["error"], "Request body is not well-formed Unicode.");
            }
            assert_eq!(provider.queries.get(), 0);
            assert_eq!(provider.settings.get(), 0);

            let valid = br#"{"draft":"rough request \ufffd","target":"ticket-description"}"#;
            let (status, body) = post(&route, valid.to_vec()).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["refinedPrompt"], "Refined request");
            assert_eq!(provider.queries.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn applies_its_request_limiter_before_parsing_or_invoking_the_model() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let route = route(&provider);
            for _ in 0..20 {
                assert_eq!(post(&route, b"{".to_vec()).await.0, StatusCode::BAD_REQUEST);
            }
            let (status, headers, body) =
                exchange(&route, b"{".to_vec(), CancellationToken::new()).await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(headers.len(), 1, "{headers:?}");
            assert_eq!(
                headers[http::header::CONTENT_TYPE],
                "application/json;charset=utf-8"
            );
            assert_eq!(
                String::from_utf8(body.to_vec()).unwrap(),
                r#"{"success":false,"error":"Too many requests. Please try again later.","errorCode":"RATE_LIMITED","retryable":true}"#
            );
            assert_eq!(provider.settings.get(), 0);
            assert_eq!(provider.queries.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn invalid_refinement_shapes_never_reach_generation() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let route = route(&provider);
            let oversized = "x".repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH + 1);
            let input = json!({"draft": oversized, "target": "prompt", "extra": true});
            let (status, body) = post(&route, serde_json::to_vec(&input).unwrap()).await;
            assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(body["errorCode"], "PROMPT_REFINEMENT_INPUT_TOO_LONG");

            let ticket_bytes = garcon_contract::tickets::TICKET_LIMITS.body_bytes;
            for input in [
                json!({"draft": oversized, "target": "other"}),
                json!({"draft": "é".repeat(ticket_bytes / 2 + 1), "target": "ticket-comment"}),
                json!(["rough request", "prompt"]),
            ] {
                let (status, body) = post(&route, serde_json::to_vec(&input).unwrap()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(body["errorCode"], "PROMPT_REFINEMENT_INVALID_REQUEST");
            }
            assert_eq!(provider.settings.get(), 0);
            assert_eq!(provider.queries.get(), 0);
        })
        .await;
}
