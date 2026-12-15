use std::cell::Cell;

use garcon_cases::javascript_number;
use garcon_contract::{
    agent_execution::AgentEndpointSelection, api_providers::ApiProtocol, chat_modes::ThinkingMode,
    error_codes::ErrorCode,
};
use garcon_execution::{
    runtime_router::{SingleQueryOptions, SingleQueryService},
    types::ExecutionOperationResult,
};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error},
    services::{AgentEndpoints, AgentSingleQuery, AgentSingleQueryRequest},
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use tokio_util::sync::CancellationToken;

use super::*;

struct Query {
    executor: &'static str,
    effects: Rc<RefCell<Vec<Value>>>,
}

#[async_trait(?Send)]
impl AgentSingleQuery for Query {
    async fn run(&self, input: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.effects.borrow_mut().push(json!([
            self.executor,
            input.prompt,
            input.model,
            input.thinking_mode,
            input.timeout_ms,
            input.settings,
            input.endpoint,
        ]));
        Ok("query result".into())
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

struct Executors {
    online: Cell<bool>,
    local: Rc<AgentIntegration>,
    remote: Rc<AgentIntegration>,
}

impl ExecutionIntegrationDirectory for Executors {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        if self.is_ready(&target.executor_id)
            && let Some(integration) = self.known_integration(target)
        {
            return Ok(integration);
        }
        Err(DomainError::new(
            ErrorCode::EXECUTOR_UNAVAILABLE,
            "Executor unavailable",
            503,
            true,
        )
        .into())
    }

    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        if target.agent_id != "test" {
            return None;
        }
        match target.executor_id.as_str() {
            "local" => Some(self.local.clone()),
            REMOTE => Some(self.remote.clone()),
            _ => None,
        }
    }

    fn integrations_for(&self, id: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![self.require_integration(&AgentExecutionTarget {
            executor_id: id.into(),
            agent_id: "test".into(),
        })?])
    }

    fn is_ready(&self, id: &str) -> bool {
        id == "local" || (id == REMOTE && self.online.get())
    }
}

fn query_integration(
    executor: &'static str,
    effects: Rc<RefCell<Vec<Value>>>,
) -> Rc<AgentIntegration> {
    let mut integration = Rc::into_inner(fixture_integration(None, None)).unwrap();
    integration.descriptor.supported_thinking_modes = vec![ThinkingMode::Medium];
    integration.settings = Rc::new(VersionedSettings::new(
        AgentSettingsEnvelope {
            owner_id: "test".into(),
            schema_version: 1,
            values: Opaque::from_value(json!({})),
        },
        Vec::new(),
        None,
    ));
    integration.single_query = Some(Rc::new(Query { executor, effects }));
    Rc::new(integration)
}

#[test]
fn replays_single_queries_on_the_selected_executor() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let endpoints = local.block_on(&runtime, async {
        tokio::fs::write(
            root.path().join("api-provider-assignments.json"),
            r#"{"version":1,"revision":0,"assignments":{}}"#,
        )
        .await
        .unwrap();
        let store = ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
            .await
            .unwrap();
        let assignments = ApiProviderAssignmentStore::open(path).await.unwrap();
        Rc::new(ApiProviderEndpointResolver::new(
            ApiProviderAccess::new(store, assignments, Rc::new(|_| true)),
            Rc::new(|_, _| Ok(Vec::new())),
        ))
    });
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/single-query"),
        |name, args| {
            if name != "singleQueryTrace" {
                return Err(CaseError::unhandled(name));
            }
            let scenario = text(name, args.first())?.expect("query scenario");
            let timeout = javascript_number(name, args.get(1))?;
            let effects = Rc::new(RefCell::new(Vec::new()));
            let query = SingleQueryService {
                directory: Rc::new(AgentDirectory::new(Rc::new(Executors {
                    online: Cell::new(scenario != "offline"),
                    local: query_integration("local", effects.clone()),
                    remote: query_integration(REMOTE, effects.clone()),
                }))),
                endpoints: endpoints.clone(),
            };
            let is_local = scenario == "local";
            let result = local.block_on(
                &runtime,
                query.run(
                    "synthetic query",
                    &SingleQueryOptions {
                        executor_id: (!is_local).then_some(REMOTE),
                        agent_id: "test",
                        model: is_local.then_some("synthetic-model"),
                        thinking_mode: Some(if is_local {
                            ThinkingMode::Medium
                        } else {
                            ThinkingMode::High
                        }),
                        timeout_ms: Some(timeout),
                        api_provider_id: None,
                        model_endpoint_id: None,
                        agent_settings: None,
                        signal: None,
                    },
                ),
            );
            Ok(match result {
                Ok(result) => json!({"result":result, "effects":&*effects.borrow()}),
                Err(error) => {
                    let code = as_domain_error(error.as_ref()).map(|error| error.code.as_str());
                    json!({"error":{"code":code, "message":error.to_string()}, "effects":&*effects.borrow()})
                }
            })
        },
    );
}

#[derive(Default)]
struct CapturedQuery {
    validated: RefCell<Vec<AgentEndpointSelection>>,
    requests: RefCell<Vec<AgentSingleQueryRequest>>,
}

#[async_trait(?Send)]
impl AgentSingleQuery for CapturedQuery {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.requests.borrow_mut().push(request);
        Ok("response".into())
    }

    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

#[async_trait(?Send)]
impl AgentEndpoints for CapturedQuery {
    async fn validate(
        &self,
        selection: AgentEndpointSelection,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert!(options.is_none_or(|options| options.signal.is_none()));
        self.validated.borrow_mut().push(selection);
        Ok(())
    }
}

async fn fixture(
    root: &std::path::Path,
    modes: Vec<ThinkingMode>,
    with_facet: bool,
) -> (SingleQueryService, Rc<CapturedQuery>) {
    tokio::fs::write(
        root.join("api-providers.json"),
        include_bytes!(
            "../../../../garcon-stores/tests/fixtures/api-provider-endpoint-resolver.json"
        ),
    )
    .await
    .unwrap();
    tokio::fs::write(
        root.join("api-provider-assignments.json"),
        r#"{"version":1,"revision":0,"assignments":{"local":["acme"]}}"#,
    )
    .await
    .unwrap();
    let path = root.to_str().unwrap();
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(
            ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
                .await
                .unwrap(),
            ApiProviderAssignmentStore::open(path).await.unwrap(),
            Rc::new(|id| id == "local"),
        ),
        Rc::new(|_, _| Ok(vec![ApiProtocol::OpenAiCompatible])),
    ));
    let captured = Rc::new(CapturedQuery::default());
    let mut local = Rc::into_inner(fixture_integration(None, None)).unwrap();
    local.descriptor.supported_thinking_modes = modes;
    local.settings = Rc::new(VersionedSettings::new(
        settings("test", "default"),
        vec![
            serde_json::from_value(json!({"key":"effort","label":"Effort","type":"string"}))
                .unwrap(),
        ],
        None,
    ));
    local.endpoints = Some(captured.clone());
    local.single_query = with_facet.then(|| captured.clone() as Rc<dyn AgentSingleQuery>);
    let local = Rc::new(local);
    (
        SingleQueryService {
            directory: Rc::new(AgentDirectory::new(Rc::new(Executors {
                online: Cell::new(false),
                local: local.clone(),
                remote: local,
            }))),
            endpoints,
        },
        captured,
    )
}

fn settings(owner: &str, effort: &str) -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: owner.into(),
        schema_version: 1,
        values: json!({"effort":effort}).into(),
    }
}

fn options() -> SingleQueryOptions<'static> {
    SingleQueryOptions {
        agent_id: "test",
        executor_id: None,
        model: Some("model-a"),
        thinking_mode: None,
        timeout_ms: None,
        api_provider_id: None,
        model_endpoint_id: None,
        agent_settings: None,
        signal: None,
    }
}

#[tokio::test]
async fn does_not_convert_an_incomplete_explicit_provider_selection_into_native_execution() {
    let root = tempfile::tempdir().unwrap();
    let (query, captured) = fixture(root.path(), vec![], true).await;
    let error = query
        .run(
            "prompt",
            &SingleQueryOptions {
                api_provider_id: Some("acme"),
                model: None,
                ..options()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "API provider selections require apiProviderId and modelEndpointId."
    );
    assert!(captured.requests.borrow().is_empty());
    assert!(captured.validated.borrow().is_empty());
}

#[tokio::test]
async fn routes_through_the_selected_integration_with_parsed_defaults() {
    let root = tempfile::tempdir().unwrap();
    let (query, captured) = fixture(root.path(), vec![], true).await;
    assert_eq!(query.run("prompt", &options()).await.unwrap(), "response");
    let wrong_owner = settings("other", "high");
    assert!(
        query
            .run(
                "prompt",
                &SingleQueryOptions {
                    agent_settings: Some(&wrong_owner),
                    ..options()
                }
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("Invalid settings for test")
    );
    let requests = captured.requests.borrow();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].prompt, "prompt");
    assert_eq!(requests[0].model, "model-a");
    assert_eq!(requests[0].settings, settings("test", "default"));
    assert!(requests[0].endpoint.is_none());
    assert!(!requests[0].signal.aborted());
}

#[tokio::test]
async fn passes_an_owner_bound_settings_envelope_and_provider_neutral_endpoint_selection() {
    let root = tempfile::tempdir().unwrap();
    let (query, captured) = fixture(root.path(), vec![], true).await;
    let settings = settings("test", "high");
    assert_eq!(
        query
            .run(
                "prompt",
                &SingleQueryOptions {
                    model: Some("acme_openai:acme-code"),
                    api_provider_id: Some("acme"),
                    model_endpoint_id: Some("acme_openai"),
                    agent_settings: Some(&settings),
                    ..options()
                }
            )
            .await
            .unwrap(),
        "response"
    );
    let requests = captured.requests.borrow();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.model, "acme-code");
    assert_eq!(request.settings, settings);
    let validation = captured.validated.borrow();
    assert_eq!(validation.as_slice(), [request.endpoint.clone().unwrap()]);
    assert_eq!(
        json!(validation[0]),
        json!({
            "proxy":{"mode":"inherit"},"apiProviderId": "acme", "endpointId": "acme_openai", "providerLabel": "Acme",
            "protocol": "openai-compatible", "baseUrl": "https://api.acme.test/v1",
            "model": "acme-code", "isLocal": false, "capabilities": {"chatCompletions":true,"responses":true},
            "headers": {"HTTP-Referer":"https://github.com/cfal/garcon","X-OpenRouter-Title":"Garcon"},
            "credential": {"kind":"api-provider-endpoint","apiProviderId":"acme","endpointId":"acme_openai","revision":3}
        })
    );
}

#[tokio::test]
async fn preserves_one_shot_controls_without_passing_filesystem_context() {
    let root = tempfile::tempdir().unwrap();
    let (query, captured) = fixture(root.path(), vec![ThinkingMode::Xhigh], true).await;
    let signal = CancellationToken::new();
    query
        .run(
            "prompt",
            &SingleQueryOptions {
                thinking_mode: Some(ThinkingMode::Xhigh),
                timeout_ms: Some(110_000.0),
                signal: Some(&signal),
                ..options()
            },
        )
        .await
        .unwrap();
    signal.cancel();
    let requests = captured.requests.borrow();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.thinking_mode, ThinkingMode::Xhigh);
    assert_eq!(request.timeout_ms.unwrap().0, 110_000.0);
    assert!(request.signal.aborted());
    let wire = json!(request);
    assert!(wire.get("projectPath").is_none());
    assert!(wire.get("cwd").is_none());
}

#[tokio::test]
async fn normalizes_unsupported_one_shot_thinking_through_the_integration_descriptor() {
    let root = tempfile::tempdir().unwrap();
    let (query, captured) = fixture(root.path(), vec![], true).await;
    query
        .run(
            "prompt",
            &SingleQueryOptions {
                thinking_mode: Some(ThinkingMode::High),
                ..options()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        captured.requests.borrow()[0].thinking_mode,
        ThinkingMode::None
    );
}

#[tokio::test]
async fn rejects_integrations_without_the_optional_one_shot_facet() {
    let root = tempfile::tempdir().unwrap();
    let (query, captured) = fixture(root.path(), vec![], false).await;
    assert_eq!(
        query
            .run("prompt", &options())
            .await
            .unwrap_err()
            .to_string(),
        "Single query unsupported for agent: test"
    );
    assert!(captured.requests.borrow().is_empty());
}
