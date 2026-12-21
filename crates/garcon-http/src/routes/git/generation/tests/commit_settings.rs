use super::*;
use crate::listener::panic_child;
use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::agents::AgentId;
use garcon_contract::api_providers::ApiProtocol;
use garcon_interface::errors::{
    AgentDeliveryOutcome, AgentIntegrationError, executor_disconnect::ExecutorSessionLostError,
};
use garcon_stores::api_providers::{
    endpoint_resolver::{ModelSelectionError, ModelSelectionErrorCode, ModelSelectionInput},
    service::ApiProviderService,
};
use http::{HeaderMap, header::CONTENT_TYPE};

const REPO: &str = "11111111-1111-4111-8111-111111111111";
const GENERATOR: &str = "22222222-2222-4222-8222-222222222222";
const PROJECT: &str = "/executor-only/project";

struct AvailableModels;

#[async_trait::async_trait(?Send)]
impl GenerationDiscoveryAgents for AvailableModels {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        Ok(Default::default())
    }
    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        Ok(Default::default())
    }
    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        let mut entries: Vec<AgentCatalogEntry> = garcon_js::json::from_str(include_str!(
            "../../../../../../garcon-execution/tests/fixtures/generation-discovery-catalog.json"
        ))
        .unwrap();
        entries[0].id = AgentId::new("amp");
        Ok(entries)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Effort(String, String),
    Git(String, CommitMessageContextOptions),
    Query(Value),
}

struct Execution {
    unavailable: bool,
    effort_failure: Option<fn() -> Box<dyn Error>>,
    calls: RefCell<Vec<Call>>,
    endpoint_resolver: Option<ApiProviderEndpointResolver>,
    diff: &'static str,
    reply: RefCell<Option<ExecutionOperationResult<String>>>,
}

#[async_trait::async_trait(?Send)]
impl CommitGeneration for Execution {
    fn supported_effort(
        &self,
        executor: &str,
        agent: &str,
    ) -> ExecutionOperationResult<Vec<ThinkingMode>> {
        self.calls
            .borrow_mut()
            .push(Call::Effort(executor.into(), agent.into()));
        if let Some(failure) = self.effort_failure {
            return Err(failure());
        }
        if self.unavailable {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Executor is unavailable",
                503,
                true,
            )
            .into());
        }
        Ok(if agent == "codex" || agent == "claude" {
            vec![ThinkingMode::None, ThinkingMode::High, ThinkingMode::Max]
        } else {
            vec![ThinkingMode::None]
        })
    }

    async fn collect_context(
        &self,
        executor: &str,
        request: CommitMessageContextOptions,
        signal: &CancellationToken,
    ) -> ExecutionOperationResult<ExecutionGitResult<GitCommitMessageContextResult>> {
        assert!(!signal.is_cancelled());
        self.calls
            .borrow_mut()
            .push(Call::Git(executor.into(), request));
        Ok(ExecutionGitResult {
            result: GitCommitMessageContextResult {
                diff: self.diff.into(),
            },
            scope: GitExecutorScope {
                executor_id: executor.into(),
                instance_id: "fixture".into(),
            },
            diagnostics: None,
            output_truncated: None,
        })
    }

    async fn query(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        assert!(!options.signal.unwrap().is_cancelled());
        let selected = self
            .endpoint_resolver
            .as_ref()
            .map(|resolver| {
                resolver.resolve_selection(ModelSelectionInput {
                    executor_id: options.executor_id,
                    agent_id: Some(options.agent_id),
                    model: options.model.unwrap(),
                    api_provider_id: options.api_provider_id,
                    model_endpoint_id: options.model_endpoint_id,
                })
            })
            .transpose()?;
        self.calls.borrow_mut().push(Call::Query(json!({
            "agent": options.agent_id, "executor": options.executor_id, "model": options.model,
            "effort": options.thinking_mode, "prompt": prompt,
            "provider": options.api_provider_id, "endpoint": options.model_endpoint_id,
            "timeoutMs": options.timeout_ms,
            "protocol": selected.and_then(|endpoint| endpoint.protocol),
        })));
        self.reply.borrow_mut().take().expect("one model query")
    }
}

struct ModelReply {
    diff: &'static str,
    answer: ExecutionOperationResult<String>,
    effort_failure: Option<fn() -> Box<dyn Error>>,
}

impl Default for ModelReply {
    fn default() -> Self {
        Self {
            diff: "+synthetic",
            answer: Ok("feat: generated".into()),
            effort_failure: None,
        }
    }
}

async fn post(saved: Value, submitted: Value, unavailable: bool) -> (StatusCode, Value, Vec<Call>) {
    post_with_reply(saved, submitted, unavailable, None, ModelReply::default()).await
}

async fn post_with_reply(
    saved: Value,
    submitted: Value,
    unavailable: bool,
    protocol: Option<ApiProtocol>,
    reply: ModelReply,
) -> (StatusCode, Value, Vec<Call>) {
    let (status, _, body, calls) =
        post_raw_with_reply(saved, submitted, unavailable, protocol, reply).await;
    (status, garcon_js::json::from_slice(&body).unwrap(), calls)
}

async fn post_raw_with_reply(
    saved: Value,
    mut submitted: Value,
    unavailable: bool,
    protocol: Option<ApiProtocol>,
    reply: ModelReply,
) -> (StatusCode, HeaderMap, Vec<u8>, Vec<Call>) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            settings
                .set_ui_settings(json!({"commitMessage": saved}).as_object().unwrap())
                .await
                .unwrap();
            let mut stores = None;
            let endpoint_resolver = if let Some(protocol) = protocol {
                let path = root.path().to_str().unwrap();
                ApiProviderAssignmentStore::initialize_fresh_workspace(root.path()).await.unwrap();
                let assignments = ApiProviderAssignmentStore::open(path).await.unwrap();
                assignments.bind_executor_retention(Rc::new(|ids, _| {
                    assert_eq!(ids, [LOCAL_EXECUTOR_ID]);
                    Ok(ReferenceLease::new(|| {}))
                })).unwrap();
                let profiles = ApiProviderStore::open(path, Rc::new(SystemClock)).await.unwrap();
                let access = ApiProviderAccess::new(profiles.clone(), assignments.clone(), Rc::new(|id| id == LOCAL_EXECUTOR_ID));
                let provider = ApiProviderService::new(access.clone()).create(json!({
                    "templateId":"custom", "label":"Synthetic provider",
                    "endpoint":{"protocol":protocol,"baseUrl":"https://example.test/api","defaultModel":"synthetic-model","models":[]},
                }), LOCAL_EXECUTOR_ID).await.unwrap();
                submitted["apiProviderId"] = json!(provider.entry.id);
                submitted["modelEndpointId"] = json!(provider.entry.endpoints[0].id);
                submitted["modelProtocol"] = json!(protocol);
                stores = Some((profiles, assignments));
                Some(ApiProviderEndpointResolver::new(access, Rc::new(move |_, _| Ok(vec![protocol]))))
            } else {
                None
            };
            let execution = Rc::new(Execution {
                unavailable,
                effort_failure: reply.effort_failure,
                calls: RefCell::default(),
                endpoint_resolver,
                diff: reply.diff,
                reply: RefCell::new(Some(reply.answer)),
            });
            let route = commit_route(settings, Rc::new(AvailableModels), execution.clone());
            let mut input =
                json!({"project": PROJECT,"files": ["pkg/sample/a.ts", "pkg/sample/b.ts"]});
            input
                .as_object_mut()
                .unwrap()
                .extend(submitted.as_object().unwrap().clone());
            let (status, headers, body) =
                post_raw(&route, COMMIT, input, CancellationToken::new()).await;
            if let Some((profiles, assignments)) = stores {
                profiles.drain().await;
                assignments.drain().await;
            }
            (status, headers, body, execution.calls.take())
        })
        .await
}

async fn forwards_endpoint(agent: &str, protocol: ApiProtocol) {
    let (status, body, calls) = post_with_reply(
        json!({}),
        json!({"agentId":agent,"model":"synthetic-model","customPrompt":""}),
        false,
        Some(protocol),
        ModelReply::default(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let query = query(&calls, "local", "local", agent);
    assert_eq!(query["model"], "synthetic-model");
    assert!(query["provider"].is_string());
    assert!(query["endpoint"].is_string());
    assert_eq!(query["protocol"], json!(protocol));
}

#[tokio::test]
async fn passes_api_provider_endpoint_metadata_through_to_generation() {
    forwards_endpoint("direct-openai-compatible", ApiProtocol::OpenAiCompatible).await;
}

#[tokio::test]
async fn passes_direct_anthropic_endpoint_metadata_through_to_generation() {
    forwards_endpoint(
        "direct-anthropic-compatible",
        ApiProtocol::AnthropicMessages,
    )
    .await;
}

fn query(calls: &[Call], repository: &str, generator: &str, agent: &str) -> Value {
    let [
        Call::Effort(executor, chosen),
        Call::Git(target, git),
        Call::Query(query),
    ] = calls
    else {
        panic!("unexpected effects: {calls:?}");
    };
    assert_eq!(executor, generator);
    assert_eq!(chosen, agent);
    assert_eq!(target, repository);
    assert_eq!(git.project_path, PROJECT);
    assert_eq!(git.files, ["pkg/sample/a.ts", "pkg/sample/b.ts"]);
    assert_eq!(query["executor"], generator);
    assert_eq!(query["agent"], agent);
    query.clone()
}

#[tokio::test]
async fn selects_repository_and_explicit_model_executors_independently() {
    let (status, body, calls) = post(
        json!({"agentId":"claude","model":"saved-model","apiProviderId":"saved-provider",
            "modelEndpointId":"saved-endpoint","customPrompt":"Saved preferences {{diff}}",
            "useCommonDirPrefix":true}),
        json!({"executorId": REPO,"generationExecutorId": GENERATOR,"agentId":"codex","model":"synthetic"}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let query = query(&calls, REPO, GENERATOR, "codex");
    assert_eq!(query["model"], "synthetic");
    assert!(query["provider"].is_null());
    assert!(query["endpoint"].is_null());
    assert_eq!(query["prompt"], "Saved preferences +synthetic");
    assert_eq!(body["directoryPrefix"], "sample");
}

#[tokio::test]
async fn passes_selected_diff_and_model_options_without_a_repository_path() {
    let diff = "diff --git a/pkg/sample/a.ts b/pkg/sample/a.ts\n+alpha\n\
                diff --git a/pkg/sample/b.ts b/pkg/sample/b.ts\n+beta";
    let (status, body, calls) = post_with_reply(
        json!({"agentId":"claude","model":"sonnet"}),
        json!({"executorId": REPO, "thinkingMode":"max"}),
        false,
        None,
        ModelReply {
            diff,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let options = query(&calls, REPO, "local", "claude");
    assert!(options["prompt"].as_str().unwrap().contains(diff));
    assert_eq!(options["effort"], "max");
    assert_eq!(options["timeoutMs"].as_f64(), Some(110_000.0));
}

#[tokio::test]
async fn preserves_commit_generation_status_and_public_codes_in_the_standard_envelope() {
    use AgentIntegrationErrorCode as Code;

    let mut refusals = vec![
        (
            400,
            "commit_message_no_staged_files",
            "No staged changes found for selected files.",
            ModelReply {
                diff: "",
                ..Default::default()
            },
        ),
        (
            502,
            "commit_message_empty_response",
            "Provider returned an empty commit message response.",
            ModelReply {
                answer: Ok("  ".into()),
                ..Default::default()
            },
        ),
        (
            502,
            "commit_message_invalid_response",
            "Provider returned an invalid commit message format.",
            ModelReply {
                answer: Ok("```".into()),
                ..Default::default()
            },
        ),
    ];
    for (error, status, code) in [
        (
            Code::AUTH_REQUIRED,
            401,
            "commit_message_agent_auth_required",
        ),
        (Code::RATE_LIMITED, 429, "commit_message_rate_limited"),
        (
            Code::BINARY_NOT_FOUND,
            503,
            "commit_message_agent_unavailable",
        ),
        (Code::UNAVAILABLE, 503, "commit_message_agent_unavailable"),
        (Code::EXECUTOR_BUSY, 503, "commit_message_agent_unavailable"),
        (Code::TIMEOUT, 504, "commit_message_timeout"),
        (
            Code::INVALID_SETTINGS,
            500,
            "commit_message_generation_failed",
        ),
    ] {
        refusals.push((
            status,
            code,
            "Failed to generate commit message.",
            ModelReply {
                answer: Err(
                    AgentIntegrationError::new(error, "Synthetic failure", false, None).into(),
                ),
                ..Default::default()
            },
        ));
    }

    for (expected, code, message, reply) in refusals {
        let (status, body, calls) = post_with_reply(json!({}), json!({}), false, None, reply).await;
        assert_eq!(status.as_u16(), expected, "{code}: {body}");
        assert_eq!(
            body,
            json!({"success":false,"error":message,"errorCode":code,"retryable":expected >= 500})
        );
        assert_eq!(
            matches!(calls.last(), Some(Call::Query(_))),
            expected != 400
        );
    }
}

#[tokio::test]
async fn reports_an_unavailable_explicit_generation_executor_before_reading_the_repository() {
    let (status, body, calls) = post(
        json!({}),
        json!({"generationExecutorId": GENERATOR,"agentId":"codex","model":"synthetic"}),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["errorCode"], "EXECUTOR_UNAVAILABLE");
    assert_eq!(calls, [Call::Effort(GENERATOR.into(), "codex".into())]);

    let (status, body, calls) = post(
        json!({"agentId":"claude","model":"saved-model"}),
        json!({"executorId": REPO,"generationExecutorId": GENERATOR}),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert!(calls.is_empty());
}

#[tokio::test]
async fn keeps_auto_generation_local_for_a_remote_repository() {
    let (status, body, calls) = post(json!({}), json!({"executorId": REPO}), false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        query(&calls, REPO, "local", "amp")["model"],
        "synthetic-model"
    );
}

#[tokio::test]
async fn normalizes_stale_persisted_commit_message_effort_when_the_request_omits_it() {
    let (status, body, calls) = post(
        json!({"agentId":"amp","thinkingMode":"high","customPrompt":"Summarize {{files}}"}),
        json!({}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let query = query(&calls, "local", "local", "amp");
    assert_eq!(query["model"], "synthetic-model");
    assert_eq!(query["effort"], "none");
    assert_eq!(
        query["prompt"],
        "Summarize - pkg/sample/a.ts\n- pkg/sample/b.ts"
    );
}

#[tokio::test]
async fn passes_the_persisted_directory_prefix_setting() {
    let (status, body, calls) = post(
        json!({"agentId":"claude","model":"sonnet","useCommonDirPrefix":true}),
        json!({}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(query(&calls, "local", "local", "claude")["model"], "sonnet");
    assert_eq!(
        body,
        json!({"message":"sample: feat: generated","directoryPrefix":"sample"})
    );
}

#[tokio::test]
async fn prefers_explicit_request_settings_over_persisted_commit_message_settings() {
    let (status, body, calls) = post(
        json!({"agentId":"amp","model":"smart","customPrompt":"Persisted prompt"}),
        json!({"agentId":"codex","model":"synthetic","customPrompt":""}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let query = query(&calls, "local", "local", "codex");
    assert_eq!(query["model"], "synthetic");
    assert!(
        !query["prompt"]
            .as_str()
            .unwrap()
            .contains("Persisted prompt")
    );
    assert!(query["prompt"].as_str().unwrap().contains("+synthetic"));
}

#[tokio::test]
async fn resets_persisted_effort_when_a_legacy_request_overrides_generation_routing() {
    let (status, body, calls) = post(
        json!({"agentId":"claude","model":"opus","thinkingMode":"high"}),
        json!({"agentId":"codex","model":"synthetic"}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(query(&calls, "local", "local", "codex")["effort"], "none");
}

#[tokio::test]
async fn accepts_an_explicit_canonical_effort_with_a_legacy_routing_override() {
    let (status, body, calls) = post(
        json!({}),
        json!({"agentId":"codex","model":"synthetic","thinkingMode":"max"}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(query(&calls, "local", "local", "codex")["effort"], "max");
}

#[tokio::test]
async fn rejects_an_unsupported_explicit_effort_for_the_selected_agent() {
    let (status, body, calls) = post(
        json!({}),
        json!({"agentId":"amp","model":"synthetic","thinkingMode":"high"}),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert_eq!(calls, [Call::Effort("local".into(), "amp".into())]);
}

const EFFORT_FAILURE: &str = "synthetic effort lookup failure";

fn effort_failure() -> Box<dyn Error> {
    EFFORT_FAILURE.into()
}

fn lost_generation(outcome: AgentDeliveryOutcome) -> ExecutionOperationResult<String> {
    Err(ExecutorSessionLostError::new(outcome, "synthetic session lost during generation").into())
}

struct CommitFailure {
    reply: ModelReply,
    targets: &'static [&'static str],
    status: StatusCode,
    body: &'static str,
}

fn commit_failures() -> Vec<CommitFailure> {
    vec![
        CommitFailure {
            reply: ModelReply {
                diff: "",
                ..Default::default()
            },
            targets: &[GENERATOR, REPO],
            status: StatusCode::BAD_REQUEST,
            body: r#"{"success":false,"error":"No staged changes found for selected files.","errorCode":"commit_message_no_staged_files","retryable":false}"#,
        },
        CommitFailure {
            reply: ModelReply {
                answer: Ok("  ".into()),
                ..Default::default()
            },
            targets: &[GENERATOR, REPO, GENERATOR],
            status: StatusCode::BAD_GATEWAY,
            body: r#"{"success":false,"error":"Provider returned an empty commit message response.","errorCode":"commit_message_empty_response","retryable":true}"#,
        },
        CommitFailure {
            reply: ModelReply {
                answer: lost_generation(AgentDeliveryOutcome::Unknown),
                ..Default::default()
            },
            targets: &[GENERATOR, REPO, GENERATOR],
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: r#"{"success":false,"error":"Failed to generate commit message.","errorCode":"commit_message_generation_failed","retryable":true}"#,
        },
        CommitFailure {
            reply: ModelReply {
                answer: lost_generation(AgentDeliveryOutcome::NotDispatched),
                ..Default::default()
            },
            targets: &[GENERATOR, REPO, GENERATOR],
            status: StatusCode::SERVICE_UNAVAILABLE,
            body: r#"{"success":false,"error":"Failed to generate commit message.","errorCode":"commit_message_agent_unavailable","retryable":true}"#,
        },
        CommitFailure {
            reply: ModelReply {
                effort_failure: Some(effort_failure),
                ..Default::default()
            },
            targets: &[GENERATOR],
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#,
        },
    ]
}

fn targets(calls: &[Call]) -> Vec<&str> {
    calls
        .iter()
        .map(|call| match call {
            Call::Effort(executor, _) | Call::Git(executor, _) => executor.as_str(),
            Call::Query(query) => query["executor"].as_str().unwrap_or_default(),
        })
        .collect()
}

async fn commit_failure_reply(reply: ModelReply) -> (StatusCode, HeaderMap, Vec<u8>, Vec<Call>) {
    post_raw_with_reply(
        json!({}),
        json!({"executorId": REPO, "generationExecutorId": GENERATOR, "agentId": "codex", "model": "synthetic"}),
        false,
        None,
        reply,
    )
    .await
}

#[tokio::test]
async fn commit_failures_keep_their_reply_bytes_status_headers_and_executors() {
    for case in commit_failures() {
        let (status, headers, body, calls) = commit_failure_reply(case.reply).await;
        let body = String::from_utf8(body).unwrap();
        assert_eq!(targets(&calls), case.targets, "{body}");
        assert_eq!(status, case.status, "{body}");
        assert_eq!(headers.len(), 1, "{headers:?}");
        assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
        assert_eq!(body, case.body);
    }
}

#[tokio::test]
async fn a_refused_generation_model_answers_the_selection_reply_instead_of_a_generation_failure() {
    let (status, headers, body, calls) = commit_failure_reply(ModelReply {
        answer: Err(ModelSelectionError::new(
            "Model is not exposed by endpoint synthetic_endpoint: synthetic-model",
            ModelSelectionErrorCode::ModelNotFound,
        )
        .into()),
        ..Default::default()
    })
    .await;
    let body = String::from_utf8(body).unwrap();
    assert_eq!(targets(&calls), [GENERATOR, REPO, GENERATOR], "{body}");
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(headers.len(), 1, "{headers:?}");
    assert_eq!(headers[CONTENT_TYPE], "application/json;charset=utf-8");
    assert_eq!(
        body,
        r#"{"success":false,"error":"Model is not exposed by endpoint synthetic_endpoint: synthetic-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#
    );
}

#[test]
fn commit_failures_report_only_the_unexpected_one() {
    if let Some(stderr) = panic_child::stderr_of(
        "routes::git::generation::tests::commit_settings::commit_failures_report_only_the_unexpected_one",
    ) {
        let expected = format!("[http:error] Unhandled route error: {EFFORT_FAILURE}");
        assert_eq!(stderr.matches(&expected).count(), 1, "{stderr}");
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            for case in commit_failures() {
                commit_failure_reply(case.reply).await;
            }
        });
}
