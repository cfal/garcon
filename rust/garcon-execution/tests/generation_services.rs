use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    agents::AgentCatalogEntry,
    error_codes::ErrorCode,
    generation_test_contracts::{
        GenerationModelTestRequest, GenerationTestTarget, generation_model_test_configuration_key,
    },
};
use garcon_execution::{
    generation_config_source::{AgentAuthMap, AgentReadinessMap, GenerationDiscoveryAgents},
    generation_limits::GENERATION_PROVIDER_TIMEOUT_MS,
    generation_model_test::test_generation_model,
    generation_services::{GenerationQuery, GenerationServices, GenerationUiSettings},
    refine_prompt::{PromptRefinementError, refine_prompt},
    runtime_router::SingleQueryOptions,
    title_generator::{RecentTitleIconSource, TitleGenerationSettings, TitleGenerator},
    types::ExecutionOperationResult,
};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_js::json::Opaque;
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};

const REMOTE: &str = "123e4567-e89b-42d3-a456-426614174000";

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
    error: RefCell<Option<AgentIntegrationError>>,
    unsafe_agent: Cell<bool>,
    discovery_gate: RefCell<Option<Gate>>,
    query_gate: RefCell<Option<Gate>>,
    target: RefCell<Option<QueryTarget>>,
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
}

impl GenerationUiSettings for Fixture {
    fn ui_settings(&self) -> Opaque {
        self.ui.borrow().clone()
    }
}

#[async_trait(?Send)]
impl GenerationDiscoveryAgents for Fixture {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        let gate = self.discovery_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.block().await;
        }
        Ok(AgentAuthMap::default())
    }

    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        Ok(AgentReadinessMap::default())
    }

    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        Ok(Vec::new())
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
        self.target.replace(Some(QueryTarget {
            executor: options.executor_id.map(str::to_owned),
            agent: options.agent_id.into(),
            model: options.model.map(str::to_owned),
            provider: options.api_provider_id.map(str::to_owned),
            endpoint: options.model_endpoint_id.map(str::to_owned),
            timeout_ms: options.timeout_ms,
        }));
        assert!(options.signal.is_some_and(|signal| !signal.is_cancelled()));
        let gate = self.query_gate.borrow_mut().take();
        if let Some(gate) = gate {
            gate.block().await;
        }
        if let Some(error) = self.error.borrow_mut().take() {
            return Err(error.into());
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
        let value = refine_prompt(&request, &services, None).await.unwrap();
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
            code(refine_prompt(&request, &services, None).await.unwrap_err().as_ref()),
            ErrorCode::PROMPT_REFINEMENT_TOKEN_SIGNATURE_CHANGED,
        );
        fixture.prompt.take();
        fixture.unsafe_agent.set(true);
        assert_eq!(
            code(refine_prompt(&request, &services, None).await.unwrap_err().as_ref()),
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
            fixture.error.replace(Some(AgentIntegrationError::new(
                AgentIntegrationErrorCode::AUTH_REQUIRED,
                "synthetic failure",
                false,
                None,
            )));
            let services = fixture.services();
            let input = json!({"draft":"draft","target":"prompt"});
            let error = refine_prompt(&input, &services, None).await.unwrap_err();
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
            let error = refine_prompt(&input, &services, None).await.unwrap_err();
            assert_eq!(
                code(error.as_ref()),
                ErrorCode::PROMPT_REFINEMENT_TEMPLATE_INVALID
            );
            assert!(fixture.prompt.borrow().is_none());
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
            fixture.ui.replace(
                json!({"chatTitle":{"enabled":true,"agentId":"synthetic","model":"m"}}).into(),
            );
            fixture
                .response
                .replace("\"A\u{feff}generated\n name\"".into());
            let generator = TitleGenerator {
                discovery: fixture.clone(),
                query: fixture.clone(),
                settings: fixture.clone(),
                recent_icons: fixture.clone(),
            };
            let (gate, observed, resume) = Gate::new();
            fixture.query_gate.replace(Some(gate));
            let generation =
                generator.maybe_generate_chat_title("synthetic-chat", "Draft $& text", None);
            tokio::pin!(generation);
            assert!(futures::poll!(generation.as_mut()).is_pending());
            observed.await.unwrap();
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
                .block_on(&runtime, refine_prompt(&input["request"], &services, None))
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
