use std::cell::Cell;

use garcon_contract::git_name::GIT_NAME_DESCRIPTION_LIMIT;
use garcon_interface::errors::{
    AgentDeliveryOutcome, executor_disconnect::ExecutorSessionLostError,
};
use garcon_stores::api_providers::endpoint_resolver::{
    ModelSelectionError, ModelSelectionErrorCode,
};
use http::{HeaderMap, header::CONTENT_TYPE};

use super::*;

const EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";

#[derive(Default)]
struct NoModels {
    auth_reads: Cell<usize>,
}

#[async_trait::async_trait(?Send)]
impl GenerationDiscoveryAgents for NoModels {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        self.auth_reads.set(self.auth_reads.get() + 1);
        Ok(Default::default())
    }
    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        Ok(Default::default())
    }
    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        Ok(vec![])
    }
}

async fn saved_title_settings(root: &tempfile::TempDir, executor: &str) -> Rc<SettingsStore> {
    let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
        .await
        .unwrap();
    settings
        .set_ui_settings(
            json!({"chatTitle": {
                "executorId": executor, "agentId": "codex", "model": "test-model",
                "apiProviderId": "test-provider", "modelEndpointId": "test-endpoint",
                "modelProtocol": "openai-compatible", "thinkingMode": "high", "enabled": false,
            }})
            .as_object()
            .unwrap(),
        )
        .await
        .unwrap();
    settings
}

async fn suggest(saved: bool, answer: &'static str, previous: &str) -> (StatusCode, Value, usize) {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default()).await.unwrap();
        if saved {
            settings.set_ui_settings(json!({"chatTitle": {
                "executorId":EXECUTOR, "agentId":"codex", "model":"synthetic-model", "enabled":false,
            }}).as_object().unwrap()).await.unwrap();
        }
        let calls = Rc::new(Cell::new(0));
        let invoked = calls.clone();
        let route = name_route(settings, Rc::new(NoModels::default()), |agent, executor| {
            assert_eq!((agent, executor), ("codex", EXECUTOR));
            false
        }, async move |_, options| {
            assert_eq!(options.agent_id, "codex");
            assert_eq!(options.executor_id, Some(EXECUTOR));
            assert_eq!(options.model, Some("synthetic-model"));
            invoked.set(invoked.get() + 1);
            Ok(answer.to_owned())
        });
        let (status, body) = post_route(&route, NAME, json!({"description":"", "previousName": previous}), CancellationToken::new()).await;
        (status, body, calls.get())
    }).await
}

#[tokio::test]
async fn uses_the_saved_title_target_even_when_automatic_titles_are_disabled() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let discovery = Rc::new(NoModels::default());
            let queries = Rc::new(Cell::new(0));
            let invoked = queries.clone();
            let route = name_route(
                saved_title_settings(&root, EXECUTOR).await,
                discovery.clone(),
                |_, _| false,
                async move |prompt, options| {
                    invoked.set(invoked.get() + 1);
                    assert!(prompt.contains("Improve the picker"));
                    assert_eq!(options.executor_id, Some(EXECUTOR));
                    assert_eq!(options.agent_id, "codex");
                    assert_eq!(options.model, Some("test-model"));
                    assert_eq!(options.api_provider_id, Some("test-provider"));
                    assert_eq!(options.model_endpoint_id, Some("test-endpoint"));
                    assert_eq!(options.thinking_mode, Some(ThinkingMode::High));
                    assert!(!options.signal.unwrap().is_cancelled());
                    Ok("worktree-picker".into())
                },
            );
            assert_eq!(
                post_route(
                    &route,
                    NAME,
                    json!({"description": "Improve the picker", "previousName": ""}),
                    CancellationToken::new(),
                )
                .await,
                (StatusCode::OK, json!({"name": "worktree-picker"})),
            );
            assert_eq!(queries.get(), 1);
            assert_eq!(discovery.auth_reads.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_inputs_and_routing_overrides_before_spending_tokens() {
    LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let discovery = Rc::new(NoModels::default());
        let route = name_route(
            saved_title_settings(&root, EXECUTOR).await,
            discovery.clone(),
            |_, _| panic!("invalid input resolved a target"),
            async |_, _| panic!("invalid input reached the model"),
        );
        for invalid in [
            Value::Null, json!({}),
            json!({"description": "x".repeat(GIT_NAME_DESCRIPTION_LIMIT + 1), "previousName": ""}),
            json!({"description": "", "previousName": "", "executorId": "local"}),
        ] {
            let (status, body) = post_route(&route, NAME, invalid, CancellationToken::new()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["error"], "Invalid Git name suggestion request.");
        }
        assert_eq!(discovery.auth_reads.get(), 0);
    }).await;
}

#[tokio::test]
async fn refuses_unrestricted_tools_on_the_generation_executor_s() {
    LocalSet::new()
        .run_until(async {
            for executor in [LOCAL_EXECUTOR_ID, EXECUTOR] {
                let root = tempfile::tempdir().unwrap();
                let checks = Rc::new(Cell::new(0));
                let invoked = checks.clone();
                let route = name_route(
                    saved_title_settings(&root, executor).await,
                    Rc::new(NoModels::default()),
                    move |agent, selected| {
                        assert_eq!((agent, selected), ("codex", executor));
                        invoked.set(invoked.get() + 1);
                        true
                    },
                    async |_, _| panic!("unrestricted model received a query"),
                );
                let (status, body) = post_route(
                    &route,
                    NAME,
                    json!({"description": "Routine UI task", "previousName": ""}),
                    CancellationToken::new(),
                )
                .await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
                assert_eq!(body["errorCode"], "UNSUPPORTED_AGENT");
                assert_eq!(body["retryable"], false);
                assert_eq!(checks.get(), 1);
            }
        })
        .await;
}

#[tokio::test]
async fn accepts_a_single_clearly_formatted_suggestion_without_an_extra_model_request() {
    for answer in [
        "Picker-Review",
        "\"Picker-Review\".",
        "`picker-review`",
        "picker-review.",
    ] {
        assert_eq!(
            suggest(true, answer, "").await,
            (StatusCode::OK, json!({"name":"picker-review"}), 1)
        );
    }
}

#[tokio::test]
async fn fails_explicitly_for_unavailable_models_invalid_output_or_a_repeated_suggestion() {
    let (status, body, calls) = suggest(false, "", "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"],
        "No title generation model is configured or ready."
    );
    assert_eq!(calls, 0);
    for answer in [
        "",
        "../unsafe",
        "my-name\nother-name",
        "Name: picker-review",
        "\"Previous-Name\".",
        "\u{212a}ey-review",
    ] {
        let (status, body, calls) = suggest(true, answer, "previous-name").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}: {body}");
        assert_eq!(body["error"], "The model did not return a usable new name.");
        assert_eq!(calls, 1);
    }
}

struct NameRefusal {
    payload: Value,
    saved: bool,
    unrestricted: bool,
    answer: fn() -> ExecutionOperationResult<String>,
    targets: &'static [&'static str],
    status: StatusCode,
    body: &'static str,
}

fn unusable_name() -> ExecutionOperationResult<String> {
    Ok(String::new())
}

fn lost_name_query() -> ExecutionOperationResult<String> {
    Err(ExecutorSessionLostError::new(
        AgentDeliveryOutcome::Unknown,
        "synthetic session lost during the name query",
    )
    .into())
}

async fn name_refusal_reply(case: &NameRefusal) -> (StatusCode, HeaderMap, String, Vec<String>) {
    let root = tempfile::tempdir().unwrap();
    let settings = if case.saved {
        saved_title_settings(&root, EXECUTOR).await
    } else {
        SettingsStore::open(root.path().to_str().unwrap(), Default::default())
            .await
            .unwrap()
    };
    let targets = Rc::new(RefCell::new(Vec::new()));
    let (unrestricted, answer) = (case.unrestricted, case.answer);
    let (checked, queried) = (targets.clone(), targets.clone());
    let route = name_route(
        settings,
        Rc::new(NoModels::default()),
        move |_: &str, executor: &str| {
            checked.borrow_mut().push(executor.to_owned());
            unrestricted
        },
        async move |_, options| {
            queried
                .borrow_mut()
                .push(options.executor_id.unwrap_or_default().to_owned());
            answer()
        },
    );
    let (status, headers, body) =
        post_raw(&route, NAME, case.payload.clone(), CancellationToken::new()).await;
    (
        status,
        headers,
        String::from_utf8(body).unwrap(),
        targets.take(),
    )
}

#[tokio::test]
async fn name_refusals_keep_their_reply_bytes_status_headers_and_executor() {
    LocalSet::new()
        .run_until(async {
            let request = json!({"description": "Routine UI task", "previousName": ""});
            let cases = [
                NameRefusal {
                    payload: json!({}),
                    saved: true,
                    unrestricted: false,
                    answer: unusable_name,
                    targets: &[],
                    status: StatusCode::BAD_REQUEST,
                    body: r#"{"success":false,"error":"Invalid Git name suggestion request.","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
                NameRefusal {
                    payload: request.clone(),
                    saved: false,
                    unrestricted: false,
                    answer: unusable_name,
                    targets: &[],
                    status: StatusCode::CONFLICT,
                    body: r#"{"success":false,"error":"No title generation model is configured or ready.","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
                NameRefusal {
                    payload: request.clone(),
                    saved: true,
                    unrestricted: true,
                    answer: unusable_name,
                    targets: &[EXECUTOR],
                    status: StatusCode::UNPROCESSABLE_ENTITY,
                    body: r#"{"success":false,"error":"This agent can run tools without permission and cannot suggest Git names.","errorCode":"UNSUPPORTED_AGENT","retryable":false}"#,
                },
                NameRefusal {
                    payload: request.clone(),
                    saved: true,
                    unrestricted: false,
                    answer: unusable_name,
                    targets: &[EXECUTOR, EXECUTOR],
                    status: StatusCode::UNPROCESSABLE_ENTITY,
                    body: r#"{"success":false,"error":"The model did not return a usable new name.","errorCode":"VALIDATION_FAILED","retryable":false}"#,
                },
                NameRefusal {
                    payload: request,
                    saved: true,
                    unrestricted: false,
                    answer: lost_name_query,
                    targets: &[EXECUTOR, EXECUTOR],
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    body: r#"{"success":false,"error":"synthetic session lost during the name query","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
                },
            ];
            for case in &cases {
                let (status, headers, body, targets) = name_refusal_reply(case).await;
                assert_eq!(targets, case.targets, "{body}");
                assert_eq!(status, case.status, "{body}");
                assert_eq!(headers.len(), 1, "{headers:?}");
                assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
                assert_eq!(body, case.body);
            }
        })
        .await;
}

fn refused_name_model() -> ExecutionOperationResult<String> {
    Err(ModelSelectionError::new(
        "Model is not exposed by endpoint synthetic_endpoint: synthetic-model",
        ModelSelectionErrorCode::ModelNotFound,
    )
    .into())
}

#[tokio::test]
async fn a_refused_title_model_answers_the_selection_reply() {
    LocalSet::new()
        .run_until(async {
            let case = NameRefusal {
                payload: json!({"description": "Routine UI task", "previousName": ""}),
                saved: true,
                unrestricted: false,
                answer: refused_name_model,
                targets: &[EXECUTOR, EXECUTOR],
                status: StatusCode::UNPROCESSABLE_ENTITY,
                body: r#"{"success":false,"error":"Model is not exposed by endpoint synthetic_endpoint: synthetic-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#,
            };
            let (status, headers, body, targets) = name_refusal_reply(&case).await;
            assert_eq!(targets, case.targets, "{body}");
            assert_eq!(status, case.status, "{body}");
            assert_eq!(headers.len(), 1, "{headers:?}");
            assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
            assert_eq!(body, case.body);
        })
        .await;
}
