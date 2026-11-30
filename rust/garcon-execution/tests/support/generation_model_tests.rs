use std::time::Duration;

use garcon_contract::generation_test_contracts::GenerationModelTestResponse;
use garcon_execution::generation_model_test::GenerationModelTestError;
use tokio_util::sync::CancellationToken;

use super::*;

const PROMPT: &str = "Reply with exactly OK. Do not use tools.";

fn fixture() -> Rc<Fixture> {
    let fixture = Rc::new(Fixture::default());
    fixture.response.replace("OK".into());
    fixture.ui.replace(json!({
        "chatTitle": {
            "agentId":"direct-openai-compatible", "model":"synthetic-title",
            "apiProviderId":"profile", "modelEndpointId":"endpoint", "modelProtocol":"openai-compatible",
            "thinkingMode":"max",
        },
        "commitMessage": {"agentId":"codex", "model":"synthetic-commit", "thinkingMode":"low"},
        "promptRefinement": {"agentId":"amp", "model":"synthetic-refinement", "thinkingMode":"none"},
    }).into());
    fixture
}

fn request(target: GenerationTestTarget, config: &Value) -> GenerationModelTestRequest {
    GenerationModelTestRequest {
        target,
        configuration_key: generation_model_test_configuration_key(config.as_object().unwrap()),
    }
}

fn assert_error(error: GenerationModelTestError, code: ErrorCode, status: u16, retryable: bool) {
    assert_eq!(error.0.code, code);
    assert_eq!(error.0.status, status);
    assert_eq!(error.0.retryable, retryable);
    assert!(!error.to_string().contains("secret"), "{error}");
}

fn assert_never_queried(fixture: &Fixture) {
    assert!(fixture.prompt.borrow().is_none());
    assert!(fixture.query_calls.borrow().is_empty());
}

async fn run(
    input: &GenerationModelTestRequest,
    services: &GenerationServices,
) -> Result<GenerationModelTestResponse, GenerationModelTestError> {
    LocalSet::new()
        .run_until(test_generation_model(input, services, None))
        .await
}

#[tokio::test]
async fn tests_title_settings_with_exact_routing_effort_prompt_and_timeout() {
    let f = fixture();
    let input = request(GenerationTestTarget::ChatTitle, &f.ui.borrow()["chatTitle"]);
    let result = run(&input, &f.services()).await.unwrap();
    assert!(result.success);
    assert_eq!(result.target, GenerationTestTarget::ChatTitle);
    assert!(result.duration_ms.0 >= 0.0);
    assert_eq!(f.prompt.borrow().as_deref(), Some(PROMPT));
    assert_eq!(
        *f.target.borrow(),
        Some(QueryTarget {
            executor: Some("local".into()),
            agent: "direct-openai-compatible".into(),
            model: Some("synthetic-title".into()),
            provider: Some("profile".into()),
            endpoint: Some("endpoint".into()),
            timeout_ms: Some(110_000.0),
        })
    );
    assert_eq!(f.query_effort.get(), Some(ThinkingMode::Max));
    assert_eq!(f.query_calls.borrow().as_slice(), [Some("local".into())]);
    assert_eq!(f.discovery_calls.get(), [0, 0, 0]);
}

#[tokio::test]
async fn resolves_commit_settings_independently() {
    let f = fixture();
    let input = request(
        GenerationTestTarget::CommitMessage,
        &f.ui.borrow()["commitMessage"],
    );
    assert!(run(&input, &f.services()).await.unwrap().success);
    let selection = f.target.borrow();
    let actual = selection.as_ref().unwrap();
    assert_eq!(actual.agent, "codex");
    assert_eq!(actual.model.as_deref(), Some("synthetic-commit"));
    assert_eq!(f.query_effort.get(), Some(ThinkingMode::Low));
    assert_eq!(f.prompt.borrow().as_deref(), Some(PROMPT));
}

#[tokio::test]
async fn tests_every_target_on_the_explicit_executor_without_discovery_or_fallback() {
    for (target, key) in [
        (GenerationTestTarget::ChatTitle, "chatTitle"),
        (
            GenerationTestTarget::AgentSwitchCompaction,
            "agentSwitchCompaction",
        ),
        (GenerationTestTarget::CommitMessage, "commitMessage"),
        (GenerationTestTarget::PromptRefinement, "promptRefinement"),
    ] {
        let f = fixture();
        let config = json!({"executorId":REMOTE,"agentId":"codex","model":"synthetic-model","thinkingMode":"none"});
        f.ui.replace(json!({(key):config}).into());
        let input = request(target, &config);
        let services = f.services();
        assert!(run(&input, &services).await.unwrap().success);
        {
            let query = f.target.borrow();
            let query = query.as_ref().unwrap();
            assert_eq!(query.agent, "codex");
            assert_eq!(query.model.as_deref(), Some("synthetic-model"));
        }
        f.error.replace(Some("Executor offline".into()));
        let error = run(&input, &services).await.unwrap_err();
        assert_error(error, ErrorCode::GENERATION_TEST_FAILED, 502, true);
        assert_eq!(
            f.query_calls.borrow().as_slice(),
            [Some(REMOTE.into()), Some(REMOTE.into())]
        );
        assert_eq!(f.discovery_calls.get(), [0, 0, 0]);
    }
}

#[tokio::test]
async fn auto_discovers_and_invokes_only_local() {
    let f = fixture();
    f.ui.replace(json!({}).into());
    f.discovery_ready.set(true);
    let input = request(
        GenerationTestTarget::ChatTitle,
        &json!({"agentId":"synthetic","model":"synthetic-model"}),
    );
    assert!(run(&input, &f.services()).await.unwrap().success);
    assert_eq!(f.discovery_calls.get(), [1, 1, 1]);
    assert_eq!(f.query_calls.borrow().as_slice(), [Some("local".into())]);
}

#[tokio::test]
async fn tests_a_safe_prompt_refinement_target_independently() {
    let f = fixture();
    let input = request(
        GenerationTestTarget::PromptRefinement,
        &f.ui.borrow()["promptRefinement"],
    );
    assert!(run(&input, &f.services()).await.unwrap().success);
    let selection = f.target.borrow();
    let actual = selection.as_ref().unwrap();
    assert_eq!(actual.agent, "amp");
    assert_eq!(actual.model.as_deref(), Some("synthetic-refinement"));
    assert_eq!(f.prompt.borrow().as_deref(), Some(PROMPT));
}

#[tokio::test]
async fn rejects_an_unsafe_prompt_refinement_target_before_provider_invocation() {
    let f = fixture();
    f.unsafe_agent.set(true);
    let input = request(
        GenerationTestTarget::PromptRefinement,
        &f.ui.borrow()["promptRefinement"],
    );
    let error = run(&input, &f.services()).await.unwrap_err();
    assert_error(error, ErrorCode::GENERATION_TEST_UNSAFE_AGENT, 422, false);
    assert_never_queried(&f);
}

#[tokio::test]
async fn reports_unavailable_when_automatic_resolution_finds_no_ready_agent() {
    let f = fixture();
    f.ui.replace(json!({}).into());
    let input = GenerationModelTestRequest {
        target: GenerationTestTarget::ChatTitle,
        configuration_key: String::new(),
    };
    let error = run(&input, &f.services()).await.unwrap_err();
    assert_error(error, ErrorCode::GENERATION_TEST_UNAVAILABLE, 409, false);
    assert_never_queried(&f);
}

#[tokio::test]
async fn classifies_request_cancellation_during_automatic_discovery_as_a_timeout() {
    LocalSet::new()
        .run_until(async {
            let f = fixture();
            f.ui.replace(json!({}).into());
            let (gate, started, resume) = Gate::new();
            f.discovery_gate.replace(Some(gate));
            let input = GenerationModelTestRequest {
                target: GenerationTestTarget::ChatTitle,
                configuration_key: String::new(),
            };
            let external = CancellationToken::new();
            let services = f.services();
            let checking = test_generation_model(&input, &services, Some(&external));
            tokio::pin!(checking);
            assert!(futures::poll!(checking.as_mut()).is_pending());
            tokio::time::timeout(Duration::from_secs(3), started)
                .await
                .unwrap()
                .unwrap();
            external.cancel();
            let error = tokio::time::timeout(Duration::from_secs(3), checking)
                .await
                .unwrap()
                .unwrap_err();
            assert_error(error, ErrorCode::GENERATION_TEST_TIMEOUT, 504, true);
            assert_never_queried(&f);
            resume.send(()).unwrap();
        })
        .await;
}

#[tokio::test]
async fn maps_empty_unsupported_effort_timeout_and_provider_failures_safely() {
    use AgentIntegrationErrorCode as Code;

    let f = fixture();
    let services = f.services();
    let input = request(GenerationTestTarget::ChatTitle, &f.ui.borrow()["chatTitle"]);
    f.response.replace(String::new());
    let empty = run(&input, &services).await.unwrap_err();
    assert_error(empty, ErrorCode::GENERATION_TEST_EMPTY_RESPONSE, 502, true);

    let cases: [(Box<dyn std::error::Error>, ErrorCode, u16, bool); 5] = [
        (
            AgentIntegrationError::new(
                Code::OPERATION_UNSUPPORTED,
                "secret effort detail",
                false,
                Some(agent_unsupported_single_query_thinking_mode()),
            )
            .into(),
            ErrorCode::GENERATION_TEST_UNSUPPORTED_EFFORT,
            422,
            false,
        ),
        (
            NamedError {
                name: "AbortError".into(),
                message: "secret provider details".into(),
                code: None,
            }
            .into(),
            ErrorCode::GENERATION_TEST_TIMEOUT,
            504,
            true,
        ),
        (
            "secret provider response".into(),
            ErrorCode::GENERATION_TEST_FAILED,
            502,
            true,
        ),
        (
            AgentCallError::new(
                AgentDeliveryOutcome::NotDispatched,
                "The executor did not reconnect in time.",
            )
            .into(),
            ErrorCode::GENERATION_TEST_UNAVAILABLE,
            503,
            true,
        ),
        (
            AgentCallError::with_code(
                AgentDeliveryOutcome::NotDispatched,
                "Executor busy",
                Code::EXECUTOR_BUSY,
            )
            .into(),
            ErrorCode::GENERATION_TEST_UNAVAILABLE,
            503,
            true,
        ),
    ];
    for (failure, code, status, retryable) in cases {
        f.error.replace(Some(failure));
        let error = run(&input, &services).await.unwrap_err();
        assert_error(error, code, status, retryable);
    }
    assert_eq!(f.query_calls.borrow().len(), 6);
}

#[tokio::test]
async fn does_not_classify_provider_messages_containing_timeout_as_transport_timeouts() {
    let f = fixture();
    f.error
        .replace(Some("Provider rejected the timeout option".into()));
    let input = request(GenerationTestTarget::ChatTitle, &f.ui.borrow()["chatTitle"]);
    let error = run(&input, &f.services()).await.unwrap_err();
    assert_error(error, ErrorCode::GENERATION_TEST_FAILED, 502, true);
}

#[tokio::test]
async fn classifies_a_direct_anthropic_effort_rejection_as_a_provider_failure() {
    let f = fixture();
    let config = json!({
        "agentId":"direct-anthropic-compatible", "model":"synthetic-reasoning", "apiProviderId":"profile",
        "modelEndpointId":"endpoint", "modelProtocol":"anthropic-messages", "thinkingMode":"max",
    });
    f.ui.replace(json!({"chatTitle":config}).into());
    f.error
        .replace(Some("provider rejected output_config.effort".into()));
    let input = request(GenerationTestTarget::ChatTitle, &config);
    let error = run(&input, &f.services()).await.unwrap_err();
    assert_error(error, ErrorCode::GENERATION_TEST_FAILED, 502, true);
}

#[tokio::test]
async fn rejects_a_stale_displayed_configuration_before_sending_a_provider_request() {
    let f = fixture();
    let input = GenerationModelTestRequest {
        target: GenerationTestTarget::ChatTitle,
        configuration_key: "stale".into(),
    };
    let error = run(&input, &f.services()).await.unwrap_err();
    assert_error(
        error,
        ErrorCode::GENERATION_TEST_CONFIGURATION_CHANGED,
        409,
        false,
    );
    assert_never_queried(&f);
}
