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

fn route(provider: &Rc<Provider>) -> Route {
    let routes = create_prompt_refinement_routes(
        Rc::new(GenerationServices {
            settings: provider.clone(),
            discovery: provider.clone(),
            query: provider.clone(),
        }),
        false,
        ManualClock::new(0),
    )
    .unwrap();
    routes[PATH][&Method::POST].clone()
}

async fn post(route: &Route, body: Vec<u8>) -> (StatusCode, Value) {
    let url = Url::parse(&format!("http://localhost{PATH}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::buffered(body.into(), Default::default()))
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
    (
        response.status(),
        garcon_js::json::from_slice(body).unwrap(),
    )
}

fn draft(value: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"draft": value, "target": "prompt"})).unwrap()
}

#[tokio::test]
async fn keeps_the_endpoint_authenticated_and_returns_the_typed_response() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let route = route(&provider);
            assert!(matches!(&route, Route::Ported { metadata, .. } if !metadata.no_auth));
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
async fn validates_ticket_draft_well_formedness_before_querying_the_model() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let route = route(&provider);
            for target in ["ticket-description", "ticket-comment"] {
                let request = format!(
                    r#"{{"draft":"rough request \ud800","target":"{target}"}}"#
                );
                let (status, body) = post(&route, request.into_bytes()).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!(body["errorCode"], "PROMPT_REFINEMENT_INVALID_REQUEST");
            }
            let oversized = "x".repeat(garcon_contract::tickets::TICKET_LIMITS.body_bytes);
            let request = format!(
                r#"{{"draft":"{oversized}\ud800","target":"ticket-comment"}}"#
            );
            let (status, body) = post(&route, request.into_bytes()).await;
            assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(body["errorCode"], "PROMPT_REFINEMENT_INPUT_TOO_LONG");
            assert_eq!(provider.queries.get(), 0);
            assert_eq!(provider.settings.get(), 0);

            let valid = br#"{"draft":"overwritten \ud800","draft":"rough request \ufffd","target":"ticket-description"}"#;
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
            let (status, body) = post(&route, b"{".to_vec()).await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(body["errorCode"], "RATE_LIMITED");
            assert_eq!(body["retryable"], true);
            assert_eq!(provider.settings.get(), 0);
            assert_eq!(provider.queries.get(), 0);
        })
        .await;
}
