use garcon_contract::{
    agents::AgentCatalogEntry, chat_modes::ThinkingMode, executors::LOCAL_EXECUTOR_ID,
    generation_test_contracts::generation_model_test_configuration_key,
};
use garcon_execution::{
    generation_config_source::{
        AgentAuthMap, AgentReadinessMap, GenerationContext, GenerationDiscoveryAgents,
    },
    generation_effective::resolve_generation_ui_snapshot,
    generation_services::{GenerationQuery, GenerationServices},
    runtime_router::SingleQueryOptions,
    types::ExecutionOperationResult,
};
use tokio::task::LocalSet;

use super::*;
use crate::routes::generation_model_test::create_generation_model_test_routes;

struct Query {
    agent: &'static str,
    model: &'static str,
    provider: Option<&'static str>,
    endpoint: Option<&'static str>,
    thinking: ThinkingMode,
    calls: Cell<usize>,
}

#[async_trait(?Send)]
impl GenerationQuery for Query {
    async fn run(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        assert_eq!(prompt, "Reply with exactly OK. Do not use tools.");
        assert_eq!(options.executor_id, Some(LOCAL_EXECUTOR_ID));
        assert_eq!(options.agent_id, self.agent);
        assert_eq!(options.model, Some(self.model));
        assert_eq!(options.api_provider_id, self.provider);
        assert_eq!(options.model_endpoint_id, self.endpoint);
        assert_eq!(options.thinking_mode, Some(self.thinking));
        self.calls.set(self.calls.get() + 1);
        Ok("OK".into())
    }

    fn runs_tools_without_permission(&self, _: &str, _: &str) -> bool {
        panic!("chat-title tests must not perform the prompt-refinement tool check")
    }
}

struct NoDiscovery;

#[async_trait(?Send)]
impl GenerationDiscoveryAgents for NoDiscovery {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        panic!("a complete saved selection does not need authentication discovery")
    }

    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        panic!("a complete saved selection does not need readiness discovery")
    }

    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        panic!("a complete saved selection does not need the model catalog")
    }
}

async fn run_generation_test(selection: Value, query: Query, overrides: bool) {
    let f = Fixture::new().await;
    f.store
        .set_ui_settings(json!({"chatTitle":selection}).as_object().unwrap())
        .await
        .unwrap();
    let saved = f.store.ui_settings();
    let displayed =
        resolve_generation_ui_snapshot(&saved["chatTitle"], &GenerationContext::default())
            .unwrap()
            .unwrap();
    assert_eq!(displayed["modelProtocol"], selection["modelProtocol"]);
    let query = Rc::new(query);
    let routes = create_generation_model_test_routes(Rc::new(GenerationServices {
        settings: f.store.clone(),
        discovery: Rc::new(NoDiscovery),
        query: query.clone(),
    }));
    let key = generation_model_test_configuration_key(displayed.as_object().unwrap());
    let mut request = json!({"target":"chatTitle", "configurationKey":key});
    if overrides {
        request["prompt"] = json!("must not reach the provider");
        request["model"] = json!("must not override the saved model");
    }
    let (status, body) = call(
        &routes,
        Method::POST,
        "/api/v1/app/generation/test",
        request.to_string().into(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["success"], true);
    assert_eq!(body["target"], "chatTitle");
    assert_eq!(query.calls.get(), 1);
}

#[tokio::test]
async fn tests_the_exact_complete_selection_displayed_by_the_settings_snapshot() {
    LocalSet::new().run_until(run_generation_test(
        json!({"enabled":true,"agentId":"direct-openai-compatible","model":"removed-from-catalog",
            "apiProviderId":"custom-provider","modelEndpointId":"custom-endpoint",
            "modelProtocol":"openai-compatible","thinkingMode":"max"}),
        Query { agent: "direct-openai-compatible", model: "removed-from-catalog", provider: Some("custom-provider"),
            endpoint: Some("custom-endpoint"), thinking: ThinkingMode::Max, calls: Cell::new(0) },
        false,
    )).await;
}

#[tokio::test]
async fn tests_a_saved_generation_target_without_accepting_configuration_overrides() {
    LocalSet::new()
        .run_until(run_generation_test(
            json!({"enabled":true,"agentId":"claude","model":"haiku","thinkingMode":"high"}),
            Query {
                agent: "claude",
                model: "haiku",
                provider: None,
                endpoint: None,
                thinking: ThinkingMode::High,
                calls: Cell::new(0),
            },
            true,
        ))
        .await;
}

struct UnsafeQuery;

#[async_trait(?Send)]
impl GenerationQuery for UnsafeQuery {
    async fn run(&self, _: &str, _: &SingleQueryOptions<'_>) -> ExecutionOperationResult<String> {
        panic!("an invalid or unsafe model test must not run a query")
    }

    fn runs_tools_without_permission(&self, agent: &str, executor: &str) -> bool {
        assert_eq!(agent, "amp");
        assert_eq!(executor, LOCAL_EXECUTOR_ID);
        true
    }
}

async fn rejected_test(input: Value, expected: StatusCode, code: &str) -> Value {
    let f = Fixture::new().await;
    let routes = create_generation_model_test_routes(Rc::new(GenerationServices {
        settings: f.store,
        discovery: Rc::new(NoDiscovery),
        query: Rc::new(UnsafeQuery),
    }));
    let (status, body) = call(
        &routes,
        Method::POST,
        "/api/v1/app/generation/test",
        input.to_string().into(),
    )
    .await;
    assert_eq!(status, expected, "{body}");
    assert_eq!(body["errorCode"], code);
    body
}

#[tokio::test]
async fn rejects_invalid_targets_with_a_typed_contract_error() {
    let body = rejected_test(
        json!({"target":"chat"}),
        StatusCode::BAD_REQUEST,
        "GENERATION_TEST_INVALID_TARGET",
    )
    .await;
    assert_eq!(
        body,
        json!({"success":false,"error":"Invalid generation test target.",
        "errorCode":"GENERATION_TEST_INVALID_TARGET","retryable":false})
    );
}

#[tokio::test]
async fn rejects_a_missing_displayed_configuration_key() {
    rejected_test(
        json!({"target":"chatTitle"}),
        StatusCode::BAD_REQUEST,
        "GENERATION_TEST_INVALID_CONFIGURATION",
    )
    .await;
}

#[tokio::test]
async fn rejects_an_unsafe_saved_prompt_refinement_target_before_invoking_it() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let saved = json!({"agentId":"amp","model":"smart","thinkingMode":"none"});
            f.store
                .set_ui_settings(json!({"promptRefinement":saved}).as_object().unwrap())
                .await
                .unwrap();
            let key = generation_model_test_configuration_key(saved.as_object().unwrap());
            let routes = create_generation_model_test_routes(Rc::new(GenerationServices {
                settings: f.store,
                discovery: Rc::new(NoDiscovery),
                query: Rc::new(UnsafeQuery),
            }));
            let (status, body) = call(
                &routes,
                Method::POST,
                "/api/v1/app/generation/test",
                json!({"target":"promptRefinement","configurationKey":key})
                    .to_string()
                    .into(),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(body["errorCode"], "GENERATION_TEST_UNSAFE_AGENT");
        })
        .await;
}
