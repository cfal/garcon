use super::*;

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
        entries[0].id = "amp".into();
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
    calls: RefCell<Vec<Call>>,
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
                diff: "+synthetic".into(),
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
        self.calls.borrow_mut().push(Call::Query(json!({
            "agent": options.agent_id, "executor": options.executor_id, "model": options.model,
            "effort": options.thinking_mode, "prompt": prompt,
            "provider": options.api_provider_id, "endpoint": options.model_endpoint_id,
        })));
        Ok("feat: generated".into())
    }
}

async fn post(saved: Value, submitted: Value, unavailable: bool) -> (StatusCode, Value, Vec<Call>) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            settings
                .set_ui_settings(&json!({"commitMessage": saved}).as_object().unwrap().clone())
                .await
                .unwrap();
            let execution = Rc::new(Execution {
                unavailable,
                calls: RefCell::default(),
            });
            let route = commit_route(settings, Rc::new(AvailableModels), execution.clone());
            let mut input =
                json!({"project": PROJECT,"files": ["pkg/sample/a.ts", "pkg/sample/b.ts"]});
            input
                .as_object_mut()
                .unwrap()
                .extend(submitted.as_object().unwrap().clone());
            let response = post_route(&route, COMMIT, input, CancellationToken::new()).await;
            (response.0, response.1, execution.calls.take())
        })
        .await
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
    let (status, body, calls) = post(json!({}), json!({"executorId": REPO,"generationExecutorId": GENERATOR,"agentId":"codex","model":"synthetic"}), false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        query(&calls, REPO, GENERATOR, "codex")["model"],
        "synthetic"
    );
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
