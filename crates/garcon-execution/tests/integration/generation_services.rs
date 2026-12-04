use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::{
    errors::{NamedError, SharedDiagnosticError, error_metadata},
    keyed_lock::LockAborted,
    log::{LogLevel, LogMethod, ScopedLogger, Sink},
};
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    agent_execution::{AgentAuthSource, AgentAuthStatus},
    agents::AgentCatalogEntry,
    chat_modes::ThinkingMode,
    error_codes::ErrorCode,
    generation_prompts::{
        GENERATION_PROMPT_TEMPLATE_MAX_LENGTH, PROMPT_REFINEMENT_USER_PROMPT_TOKEN,
    },
    generation_test_contracts::{
        GenerationModelTestRequest, GenerationTestTarget, generation_model_test_configuration_key,
    },
    prompt_refinement::{PROMPT_REFINEMENT_DRAFT_MAX_LENGTH, PROMPT_REFINEMENT_OUTPUT_MAX_LENGTH},
    snippets::SNIPPET_TEMPLATE_MAX_LENGTH,
};
use garcon_execution::{
    generation_config_source::{
        AgentAuthMap, AgentReadinessMap, GenerationDiscoveryAgents, GenerationInventory,
        SettingsGenerationDiscovery,
    },
    generation_limits::GENERATION_PROVIDER_TIMEOUT_MS,
    generation_model_test::test_generation_model,
    generation_services::{GenerationQuery, GenerationServices, GenerationUiSettings},
    refine_prompt::{PromptRefinementError, refine_prompt, refine_prompt_with_logger},
    runtime_router::SingleQueryOptions,
    title_generator::{RecentTitleIconSource, TitleGenerationSettings, TitleGenerator},
    types::ExecutionOperationResult,
};
use garcon_interface::{
    abort_signal::AbortSignal,
    diagnostics::abort_error_with_message,
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
        agent_unsupported_single_query_thinking_mode,
    },
};
use garcon_js::json::Opaque;
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};

const REMOTE: &str = "123e4567-e89b-42d3-a456-426614174000";

#[path = "../support/generation_model_tests.rs"]
mod generation_model_tests;

struct Gate {
    started: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

impl Gate {
    fn new() -> (Self, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (started, observed) = oneshot::channel();
        let (resume, release) = oneshot::channel();
        (Self { started, release }, observed, resume)
    }

    async fn block(self) {
        self.started.send(()).unwrap();
        self.release.await.unwrap();
    }
}

#[derive(Default)]
struct Fixture {
    ui: RefCell<Opaque>,
    title: RefCell<Option<String>>,
    prompt: RefCell<Option<String>>,
    response: RefCell<String>,
    error: RefCell<Option<Box<dyn std::error::Error>>>,
    unsafe_agent: Cell<bool>,
    settings_reads: Cell<usize>,
    holds_until_cancelled: Cell<bool>,
    discovery_gate: RefCell<Option<Gate>>,
    discovery_ready: Cell<bool>,
    discovery_calls: Cell<[usize; 3]>,
    query_gate: RefCell<Option<Gate>>,
    target: RefCell<Option<QueryTarget>>,
    query_calls: RefCell<Vec<Option<String>>>,
    query_effort: Cell<Option<ThinkingMode>>,
}

#[derive(Debug, PartialEq)]
struct QueryTarget {
    executor: Option<String>,
    agent: String,
    model: Option<String>,
    provider: Option<String>,
    endpoint: Option<String>,
    timeout_ms: Option<f64>,
}

impl Fixture {
    fn services(self: &Rc<Self>) -> GenerationServices {
        GenerationServices {
            settings: self.clone(),
            query: self.clone(),
            discovery: self.clone(),
        }
    }

    fn discovered(&self, index: usize) {
        let mut calls = self.discovery_calls.get();
        calls[index] += 1;
        self.discovery_calls.set(calls);
    }
}

impl GenerationUiSettings for Fixture {
    fn ui_settings(&self) -> Opaque {
        self.settings_reads.set(self.settings_reads.get() + 1);
        self.ui.borrow().clone()
    }
}

#[async_trait(?Send)]
impl GenerationDiscoveryAgents for Fixture {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        self.discovered(0);
        let gate = self.discovery_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.block().await;
        }
        if self.discovery_ready.get() {
            Ok([(
                "synthetic".into(),
                AgentAuthStatus {
                    authenticated: true,
                    can_reauth: false,
                    label: "Synthetic".into(),
                    source: AgentAuthSource::Environment,
                    detail: None,
                },
            )]
            .into())
        } else {
            Ok(AgentAuthMap::default())
        }
    }

    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        self.discovered(1);
        Ok(AgentReadinessMap::default())
    }

    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        self.discovered(2);
        if self.discovery_ready.get() {
            Ok(garcon_js::json::from_str(include_str!(
                "../fixtures/generation-discovery-catalog.json"
            ))?)
        } else {
            Ok(Vec::new())
        }
    }
}

#[async_trait(?Send)]
impl SettingsGenerationDiscovery for Fixture {
    fn local_generation_inventory(&self) -> ExecutionOperationResult<GenerationInventory> {
        if !self.discovery_ready.get() {
            return Ok(GenerationInventory::new());
        }
        let entries: Vec<AgentCatalogEntry> = garcon_js::json::from_str(include_str!(
            "../fixtures/generation-discovery-catalog.json"
        ))?;
        Ok(entries
            .into_iter()
            .map(|entry| (entry.id, entry.generation))
            .collect())
    }

    async fn auth_for(&self, ids: &HashSet<String>) -> ExecutionOperationResult<AgentAuthMap> {
        assert_eq!(ids, &HashSet::from(["synthetic".to_owned()]));
        self.get_agent_auth_status_map().await
    }

    async fn readiness_for(
        &self,
        auth: &AgentAuthMap,
        ids: &HashSet<String>,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        assert_eq!(ids, &HashSet::from(["synthetic".to_owned()]));
        self.get_agent_readiness_map(auth).await
    }

    async fn catalog_for(&self, id: &str) -> ExecutionOperationResult<Option<AgentCatalogEntry>> {
        Ok(self
            .get_agent_catalog_entries()
            .await?
            .into_iter()
            .find(|entry| entry.id == id))
    }
}

#[async_trait(?Send)]
impl GenerationQuery for Fixture {
    async fn run(
        &self,
        prompt: &str,
        options: &SingleQueryOptions<'_>,
    ) -> ExecutionOperationResult<String> {
        self.prompt.replace(Some(prompt.into()));
        self.query_calls
            .borrow_mut()
            .push(options.executor_id.map(str::to_owned));
        self.query_effort.set(options.thinking_mode);
        self.target.replace(Some(QueryTarget {
            executor: options.executor_id.map(str::to_owned),
            agent: options.agent_id.into(),
            model: options.model.map(str::to_owned),
            provider: options.api_provider_id.map(str::to_owned),
            endpoint: options.model_endpoint_id.map(str::to_owned),
            timeout_ms: options.timeout_ms,
        }));
        assert!(options.signal.is_some_and(|signal| !signal.is_cancelled()));
        if self.holds_until_cancelled.get()
            && let Some(signal) = options.signal
        {
            signal.cancelled().await;
            return Err(LockAborted.into());
        }
        let gate = self.query_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.block().await;
        }
        if let Some(error) = self.error.borrow_mut().take() {
            return Err(error);
        }
        Ok(self.response.borrow().clone())
    }

    fn runs_tools_without_permission(&self, _: &str, _: &str) -> bool {
        self.unsafe_agent.get()
    }
}

#[async_trait(?Send)]
impl TitleGenerationSettings for Fixture {
    fn chat_name(&self, _: &str) -> Option<String> {
        self.title.borrow().clone()
    }

    async fn set_title(&self, _: &str, title: &str) -> ExecutionOperationResult<()> {
        self.title.replace(Some(title.into()));
        Ok(())
    }

    async fn set_title_if_absent(&self, _: &str, title: &str) -> ExecutionOperationResult<bool> {
        let mut current = self.title.borrow_mut();
        if current.is_some() {
            return Ok(false);
        }
        *current = Some(title.into());
        Ok(true)
    }
}

impl RecentTitleIconSource for Fixture {
    fn recent_icons(&self) -> Vec<String> {
        vec!["\u{1f9ea}".into()]
    }
}

fn code(error: &(dyn std::error::Error + 'static)) -> ErrorCode {
    error
        .downcast_ref::<PromptRefinementError>()
        .unwrap()
        .0
        .code
}

#[tokio::test]
async fn refinement_passes_the_explicit_remote_selection_and_keeps_snippet_tokens() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::default());
        fixture.ui.replace(json!({"promptRefinement":{
            "executorId":REMOTE,"agentId":"synthetic","model":"selected",
            "apiProviderId":"profile","modelEndpointId":"endpoint","modelProtocol":"anthropic-messages",
            "customPrompt":"Edit: {{USER_PROMPT}}"
        }}).into());
        let services = fixture.services();
        let draft = "abc $& {{arguments}}";
        let request = json!({"draft":draft,"target":"snippet-template"});
        fixture.response.replace("  improved {{arguments}}  ".into());
        let value = refine_prompt(&request, false, &services, None).await.unwrap();
        assert_eq!(value.refined_prompt, "improved {{arguments}}");
        let prompt = fixture.prompt.borrow_mut().take().unwrap();
        assert!(prompt.starts_with(&format!("Edit: {draft}\n\n")));
        assert!(prompt.contains("Preserve every supported template token verbatim"));
        assert_eq!(*fixture.target.borrow(), Some(QueryTarget {
            executor: Some(REMOTE.into()), agent: "synthetic".into(), model: Some("selected".into()),
            provider: Some("profile".into()), endpoint: Some("endpoint".into()),
            timeout_ms: Some(GENERATION_PROVIDER_TIMEOUT_MS as f64),
        }));

        fixture.response.replace("improved \\{{arguments}}".into());
        assert_eq!(
            code(refine_prompt(&request, false, &services, None).await.unwrap_err().as_ref()),
            ErrorCode::PROMPT_REFINEMENT_TOKEN_SIGNATURE_CHANGED,
        );
        fixture.prompt.take();
        fixture.unsafe_agent.set(true);
        assert_eq!(
            code(refine_prompt(&request, false, &services, None).await.unwrap_err().as_ref()),
            ErrorCode::PROMPT_REFINEMENT_UNSAFE_AGENT,
        );
        assert!(fixture.prompt.borrow().is_none());
    }).await;
}

#[tokio::test]
async fn refinement_maps_auth_failure_and_refuses_an_expanding_template() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            fixture
                .ui
                .replace(json!({"promptRefinement":{"agentId":"synthetic","model":"m"}}).into());
            fixture.error.replace(Some(
                AgentIntegrationError::new(
                    AgentIntegrationErrorCode::AUTH_REQUIRED,
                    "synthetic failure",
                    false,
                    None,
                )
                .into(),
            ));
            let services = fixture.services();
            let input = json!({"draft":"draft","target":"prompt"});
            let error = refine_prompt(&input, false, &services, None)
                .await
                .unwrap_err();
            let error = error.downcast_ref::<PromptRefinementError>().unwrap();
            assert_eq!(error.0.code, ErrorCode::PROMPT_REFINEMENT_AUTH_REQUIRED);
            assert_eq!(error.0.status, 401);
            assert!(!error.0.retryable);

            fixture.prompt.take();
            fixture.ui.replace(
                json!({"promptRefinement":{
                    "agentId":"synthetic","model":"m","customPrompt":"{{USER_PROMPT}}".repeat(12)
                }})
                .into(),
            );
            let input = json!({"draft":"x".repeat(50_000),"target":"prompt"});
            let error = refine_prompt(&input, false, &services, None)
                .await
                .unwrap_err();
            assert_eq!(
                code(error.as_ref()),
                ErrorCode::PROMPT_REFINEMENT_TEMPLATE_INVALID
            );
            assert!(fixture.prompt.borrow().is_none());
        })
        .await;
}

/// The original refinement harness: a saved selection, with the given fields replaced.
fn refinement(config: Value) -> Rc<Fixture> {
    let fixture = Rc::new(Fixture::default());
    let mut saved = json!({"agentId":"synthetic","model":"m"});
    for (key, value) in config.as_object().into_iter().flatten() {
        saved[key] = value.clone();
    }
    fixture
        .ui
        .replace(json!({"promptRefinement": saved}).into());
    fixture
}

async fn refinement_failure(
    fixture: &Rc<Fixture>,
    draft: &str,
    target: &str,
) -> Box<PromptRefinementError> {
    let services = fixture.services();
    let request = json!({"draft": draft, "target": target});
    let error = refine_prompt(&request, false, &services, None)
        .await
        .unwrap_err();
    error.downcast::<PromptRefinementError>().unwrap()
}

#[tokio::test]
async fn rejects_snippet_outputs_that_alter_token_identity_order_count_or_escaping() {
    LocalSet::new()
        .run_until(async {
            let draft = "{{arguments}} \\{{project_path}} {{chat_id}} {{arguments}}";
            for output in [
                "{{arguments}} \\{{project_path}} {{chat_id}}",
                "{{chat_id}} \\{{project_path}} {{arguments}} {{arguments}}",
                "{{arguments}} {{project_path}} {{chat_id}} {{arguments}}",
                "{{arguments}} \\{{project_path}} {{chat_id}} {{arguments}} {{chat_id}}",
            ] {
                let fixture = refinement(json!({}));
                fixture.response.replace(output.into());
                let error = refinement_failure(&fixture, draft, "snippet-template").await;
                assert_eq!(
                    (error.0.code, error.0.status, error.0.retryable),
                    (
                        ErrorCode::PROMPT_REFINEMENT_TOKEN_SIGNATURE_CHANGED,
                        502,
                        true
                    ),
                    "{output}"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_input_before_settings_or_model_discovery() {
    LocalSet::new()
        .run_until(async {
            for (draft, target, expected) in [
                (
                    "   ".to_owned(),
                    "prompt",
                    ErrorCode::PROMPT_REFINEMENT_INVALID_REQUEST,
                ),
                (
                    "x".repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH + 1),
                    "prompt",
                    ErrorCode::PROMPT_REFINEMENT_INPUT_TOO_LONG,
                ),
                (
                    "x".repeat(SNIPPET_TEMPLATE_MAX_LENGTH + 1),
                    "snippet-template",
                    ErrorCode::PROMPT_REFINEMENT_INPUT_TOO_LONG,
                ),
            ] {
                let fixture = refinement(json!({}));
                let error = refinement_failure(&fixture, &draft, target).await;
                assert_eq!(error.0.code, expected);
                assert_eq!(fixture.settings_reads.get(), 0);
                assert!(fixture.prompt.borrow().is_none());
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_corrupt_and_over_expanded_saved_templates_before_provider_invocation() {
    LocalSet::new()
        .run_until(async {
            let token = PROMPT_REFINEMENT_USER_PROMPT_TOKEN;
            for (custom, draft) in [
                (json!(42), "draft".to_owned()),
                (json!("No user prompt token"), "draft".to_owned()),
                (
                    json!(token.repeat(9)),
                    "x".repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH),
                ),
                (
                    json!(token.repeat(GENERATION_PROMPT_TEMPLATE_MAX_LENGTH / token.len())),
                    "x".repeat(1_024),
                ),
            ] {
                let fixture = refinement(json!({"customPrompt": custom}));
                let error = refinement_failure(&fixture, &draft, "prompt").await;
                assert_eq!(
                    (error.0.code, error.0.status, error.0.retryable),
                    (ErrorCode::PROMPT_REFINEMENT_TEMPLATE_INVALID, 409, false),
                    "{custom}"
                );
                assert!(fixture.prompt.borrow().is_none());
            }
        })
        .await;
}

enum Reply {
    Text(String),
    Failure(Box<dyn std::error::Error>),
}

#[tokio::test]
async fn classifies_empty_oversized_unsupported_effort_timeout_and_provider_failures() {
    use AgentIntegrationErrorCode as Code;

    LocalSet::new()
        .run_until(async {
            let cases: Vec<(Reply, ErrorCode, u16, bool)> = vec![
                (
                    Reply::Text(String::new()),
                    ErrorCode::PROMPT_REFINEMENT_EMPTY_RESPONSE,
                    502,
                    true,
                ),
                (
                    Reply::Text("x".repeat(PROMPT_REFINEMENT_OUTPUT_MAX_LENGTH + 1)),
                    ErrorCode::PROMPT_REFINEMENT_OUTPUT_TOO_LONG,
                    502,
                    true,
                ),
                (
                    Reply::Failure(
                        AgentIntegrationError::new(
                            Code::OPERATION_UNSUPPORTED,
                            "secret effort detail",
                            false,
                            Some(agent_unsupported_single_query_thinking_mode()),
                        )
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_UNSUPPORTED_EFFORT,
                    422,
                    false,
                ),
                (
                    Reply::Failure(
                        AgentIntegrationError::new(
                            Code::AUTH_REQUIRED,
                            "secret auth detail",
                            false,
                            None,
                        )
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_AUTH_REQUIRED,
                    401,
                    false,
                ),
                (
                    Reply::Failure(
                        AgentIntegrationError::new(
                            Code::RATE_LIMITED,
                            "secret rate detail",
                            true,
                            None,
                        )
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_RATE_LIMITED,
                    429,
                    true,
                ),
                (
                    Reply::Failure(
                        AgentIntegrationError::new(
                            Code::BINARY_NOT_FOUND,
                            "secret binary detail",
                            false,
                            None,
                        )
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_AGENT_UNAVAILABLE,
                    503,
                    false,
                ),
                (
                    Reply::Failure(
                        AgentIntegrationError::new(
                            Code::UNAVAILABLE,
                            "secret unavailable detail",
                            true,
                            None,
                        )
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_AGENT_UNAVAILABLE,
                    503,
                    true,
                ),
                (
                    Reply::Failure(
                        AgentCallError::with_code(
                            AgentDeliveryOutcome::NotDispatched,
                            "Executor busy",
                            Code::EXECUTOR_BUSY,
                        )
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_AGENT_UNAVAILABLE,
                    503,
                    false,
                ),
                (
                    Reply::Failure(
                        AgentIntegrationError::new(
                            Code::TIMEOUT,
                            "secret provider timeout detail",
                            true,
                            None,
                        )
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_TIMEOUT,
                    504,
                    true,
                ),
                (
                    Reply::Failure(
                        NamedError {
                            name: "TimeoutError".into(),
                            message: "secret timeout detail".into(),
                            code: None,
                        }
                        .into(),
                    ),
                    ErrorCode::PROMPT_REFINEMENT_TIMEOUT,
                    504,
                    true,
                ),
                (
                    Reply::Failure("secret provider detail".into()),
                    ErrorCode::PROMPT_REFINEMENT_FAILED,
                    502,
                    true,
                ),
            ];
            for (failure, code, status, retryable) in cases {
                let fixture = refinement(json!({}));
                match failure {
                    Reply::Text(text) => {
                        fixture.response.replace(text);
                    }
                    Reply::Failure(error) => {
                        fixture.error.replace(Some(error));
                    }
                }
                let error = refinement_failure(&fixture, "private sentinel", "prompt").await;
                assert_eq!(
                    (error.0.code, error.0.status, error.0.retryable),
                    (code, status, retryable)
                );
                assert!(!error.0.message.contains("secret"), "{}", error.0.message);
            }
        })
        .await;
}

#[derive(Default)]
struct RefinementLogs(RefCell<Vec<(LogMethod, String)>>);

impl Sink for RefinementLogs {
    fn write(&self, method: LogMethod, line: &str) {
        self.0.borrow_mut().push((method, line.to_owned()));
    }
}

#[tokio::test]
async fn propagates_caller_cancellation_and_logs_metadata_only() {
    LocalSet::new()
        .run_until(async {
            let fixture = refinement(json!({"customPrompt": "private template {{USER_PROMPT}}"}));
            fixture.holds_until_cancelled.set(true);
            let services = fixture.services();
            let caller = AbortSignal::new();
            let reason = SharedDiagnosticError::from_diagnostic(abort_error_with_message(
                "private cancellation detail",
            ));
            let request = json!({"draft":"private draft sentinel","target":"prompt"});
            let logs = RefinementLogs::default();
            let logger = ScopedLogger::with_sink("prompt-refinement", LogLevel::Debug, &logs);
            let running =
                refine_prompt_with_logger(&request, false, &services, Some(&caller), &logger);
            tokio::pin!(running);
            assert!(futures::poll!(running.as_mut()).is_pending());
            assert!(fixture.prompt.borrow().is_some());

            caller.abort(reason.clone());

            let error = running.await.unwrap_err();
            assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
            assert_eq!(error.to_string(), "private cancellation detail");
            assert!(std::ptr::eq(
                error.source().unwrap(),
                std::error::Error::source(&reason).unwrap()
            ));
            assert!(logs.0.borrow().is_empty(), "{:?}", logs.0.borrow());
            fixture.holds_until_cancelled.set(false);
            fixture.error.replace(Some(Box::new(std::io::Error::other(
                "private provider detail",
            ))));
            let error = refine_prompt_with_logger(&request, false, &services, None, &logger)
                .await
                .unwrap_err();
            assert_eq!(code(error.as_ref()), ErrorCode::PROMPT_REFINEMENT_FAILED);

            let recorded = logs.0.borrow();
            let [(LogMethod::Warn, line)] = recorded.as_slice() else {
                panic!("expected one refinement warning, got {recorded:?}");
            };
            let duration = line
                .strip_prefix("[prompt-refinement] prompt refinement did not complete agentId=synthetic model=m thinkingMode=none target=prompt durationMs=")
                .and_then(|rest| rest.strip_suffix(" outcome=failed"))
                .expect("warning contains only refinement metadata");
            assert!(duration.parse::<u64>().is_ok(), "{line}");
        })
        .await;
}

#[tokio::test]
async fn model_test_refuses_a_saved_target_changed_during_discovery() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let (gate, observed, resume) = Gate::new();
            fixture.discovery_gate.replace(Some(gate));
            let services = fixture.services();
            let request = GenerationModelTestRequest {
                target: GenerationTestTarget::CommitMessage,
                configuration_key: "not used".into(),
            };
            let checking = test_generation_model(&request, &services, None);
            tokio::pin!(checking);
            assert!(futures::poll!(checking.as_mut()).is_pending());
            observed.await.unwrap();
            fixture
                .ui
                .replace(json!({"commitMessage":{"agentId":"synthetic","model":"new"}}).into());
            resume.send(()).unwrap();
            let error = checking.await.unwrap_err();
            assert_eq!(
                error.0.code,
                ErrorCode::GENERATION_TEST_CONFIGURATION_CHANGED
            );
            assert!(fixture.prompt.borrow().is_none());
        })
        .await;
}

#[tokio::test]
async fn model_test_uses_the_captured_configuration_key_and_rejects_empty_output() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let config = json!({"agentId":"synthetic","model":"selected"});
            fixture.ui.replace(json!({"commitMessage":config}).into());
            let services = fixture.services();
            let request = GenerationModelTestRequest {
                target: GenerationTestTarget::CommitMessage,
                configuration_key: generation_model_test_configuration_key(
                    config.as_object().unwrap(),
                ),
            };
            let error = test_generation_model(&request, &services, None)
                .await
                .unwrap_err();
            assert_eq!(error.0.code, ErrorCode::GENERATION_TEST_EMPTY_RESPONSE);
            assert_eq!(
                fixture.prompt.borrow().as_deref(),
                Some("Reply with exactly OK. Do not use tools.")
            );
            fixture.response.replace("OK".into());
            assert!(
                test_generation_model(&request, &services, None)
                    .await
                    .unwrap()
                    .success
            );
        })
        .await;
}

#[tokio::test]
async fn titles_keep_a_late_manual_name_and_replace_it_on_demand() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let generator = TitleGenerator {
                discovery: fixture.clone(),
                query: fixture.clone(),
                settings: fixture.clone(),
                recent_icons: fixture.clone(),
            };
            fixture
                .ui
                .replace(json!({"chatTitle":{"enabled":false}}).into());
            generator
                .maybe_generate_chat_title("synthetic-chat", "Untitled direct start", None)
                .await;
            assert_eq!(fixture.discovery_calls.get(), [0, 0, 0]);
            assert!(fixture.prompt.borrow().is_none());

            fixture.ui.replace(
                json!({"chatTitle":{"enabled":true,"agentId":"synthetic","model":"m"}}).into(),
            );
            fixture
                .response
                .replace("\"A\u{feff}generated\n name\"".into());
            let (gate, observed, resume) = Gate::new();
            fixture.query_gate.replace(Some(gate));
            let generation =
                generator.maybe_generate_chat_title("synthetic-chat", "Draft $& text", None);
            tokio::pin!(generation, observed);
            // The original awaits its settings read and model resolution before the query starts.
            assert!(futures::poll!(generation.as_mut()).is_pending());
            assert!(futures::poll!(observed.as_mut()).is_pending());
            tokio::select! {
                result = &mut observed => { result.unwrap(); }
                () = &mut generation => panic!("the title generation finished before its query"),
            }
            fixture.title.replace(Some("Manual name".into()));
            resume.send(()).unwrap();
            generation.await;
            assert_eq!(fixture.title.borrow().as_deref(), Some("Manual name"));
            let prompt = fixture.prompt.borrow_mut().take().unwrap();
            assert!(prompt.contains("Available:\n\u{1f9ea}\n"));
            assert!(prompt.ends_with("<chat_history>\nDraft $& text\n</chat_history>"));

            let result = generator
                .generate_chat_title_from_message("synthetic-chat", "Draft", None)
                .await
                .unwrap();
            assert_eq!(result.title, "A generated name");
            assert_eq!(fixture.title.borrow().as_deref(), Some("A generated name"));
        })
        .await;
}

#[test]
fn refinement_requests_and_results_match_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let tasks = LocalSet::new();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/refine-prompt"),
        |function, args| {
            if function != "refinePromptTrace" {
                return Err(CaseError::unhandled(function));
            }
            let input = unknown(function, args.first())?;
            let fixture = Rc::new(Fixture {
                ui: RefCell::new(json!({"promptRefinement":input["persisted"]}).into()),
                response: RefCell::new(input["reply"].as_str().unwrap().into()),
                unsafe_agent: Cell::new(input["unsafe"] == Value::Bool(true)),
                ..Fixture::default()
            });
            let services = fixture.services();
            let result = tasks
                .block_on(
                    &runtime,
                    refine_prompt(&input["request"], false, &services, None),
                )
                .map_err(|error| match error.downcast::<PromptRefinementError>() {
                    Ok(error) => CaseError::new("PromptRefinementError", error.0.message)
                        .with_property("code", error.0.code.as_str())
                        .with_property("status", error.0.status)
                        .with_property("retryable", error.0.retryable),
                    Err(error) => CaseError::undeliverable(error.to_string()),
                })?;
            let target = fixture.target.borrow();
            let query = target.as_ref().map(|target| {
                json!({
                    "prompt": fixture.prompt.borrow().as_deref(),
                    "executorId": target.executor,
                    "agentId": target.agent,
                    "model": target.model,
                    "timeoutMs": target.timeout_ms,
                })
            });
            Ok(json!({"result":result,"query":query}))
        },
    );
}

#[test]
fn title_requests_and_persistence_match_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let tasks = LocalSet::new();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/title-generator"),
        |function, args| {
            if function != "titleGeneratorTrace" {
                return Err(CaseError::unhandled(function));
            }
            let input = unknown(function, args.first())?;
            let fixture = Rc::new(Fixture {
                ui: RefCell::new(json!({"chatTitle":input["persisted"]}).into()),
                title: RefCell::new(input["savedTitle"].as_str().map(str::to_owned)),
                response: RefCell::new(input["reply"].as_str().unwrap().into()),
                ..Fixture::default()
            });
            let generator = TitleGenerator {
                discovery: fixture.clone(),
                query: fixture.clone(),
                settings: fixture.clone(),
                recent_icons: fixture.clone(),
            };
            let source = input["source"].as_str().unwrap();
            let result = tasks
                .block_on(&runtime, async {
                    if input["automatic"] == Value::Bool(true) {
                        generator
                            .maybe_generate_chat_title("synthetic-chat", source, None)
                            .await;
                        Ok(None)
                    } else {
                        generator
                            .generate_chat_title_from_message("synthetic-chat", source, None)
                            .await
                            .map(Some)
                    }
                })
                .map_err(|error| {
                    CaseError::new("TitleGenerationError", error.0.message)
                        .with_property("code", error.0.code.as_str())
                        .with_property("status", error.0.status)
                        .with_property("retryable", error.0.retryable)
                })?;
            Ok(
                json!({"result":result,"stored":fixture.title.borrow().as_deref(),"prompt":fixture.prompt.borrow().as_deref()}),
            )
        },
    );
}
