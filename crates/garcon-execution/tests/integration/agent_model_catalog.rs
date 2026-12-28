use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::{detached_failures::DetachedFailures, log::create_logger};
use garcon_cases::{CaseError, replay, text};
use garcon_contract::{
    agent_integration::{AgentDescriptor, AgentSettingDescriptor, AgentSettingsEnvelope},
    agents::AgentCatalogEntry,
    agents::AgentModelOption,
    api_providers::ApiProviderCatalogEntry,
    error_codes::ErrorCode,
    model_catalog::ModelCatalogResponse,
};
use garcon_execution::{
    catalog_service::{
        AgentCatalogService, AgentModelQuery, CatalogCapabilities, CatalogDirectory,
        CatalogEndpointResolver, CatalogIntegration, CatalogQuerySignal, ModelImageSupport,
    },
    model_catalog_cache::{
        ModelCatalog, ModelCatalogResponseCache, ModelCatalogSnapshot, create_catalog_etag,
    },
    types::ExecutionOperationResult,
};
use garcon_interface::{
    diagnostics::error_metadata,
    domain_error::{DomainError, as_domain_error},
    errors::executor_disconnect::ExecutorSessionLostError,
};
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    model_discovery_error::ModelDiscoveryUnavailableError,
    services::{
        AgentCatalog, AgentCatalogRequest, AgentCatalogSnapshot, AgentGenerationModel,
        AgentSettings, RequireNativeDiscovery,
    },
};
use garcon_js::{Number, clock::ManualClock, json::Opaque};
use garcon_test_doubles::{LogLevel, RecordingLogger};
use indexmap::IndexMap;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

fn typed<T: DeserializeOwned>(input: &Value) -> T {
    garcon_js::json::from_str(&garcon_js::json::stringify(input)).unwrap()
}

fn wire(value: &impl Serialize) -> Value {
    garcon_js::json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

fn model(value: &str) -> Value {
    json!({"value":value,"label":value})
}

fn settings() -> Value {
    json!([{"key":"effort","label":"Effort","labelKey":"thinking","type":"enum",
        "options":[{"value":"high","label":"High","labelKey":"enabled",
            "description":"Uses extended thinking for every response.","descriptionKey":"thinkingEnabled"}]}])
}

fn catalog_agent(id: &str, models: Vec<Value>, values: Value) -> Value {
    json!({
        "id":id, "label":"Sample Agent", "kind":"agent", "executionPolicy":"conversation", "selectionLabel":"Model",
        "inputFormatByModel":{}, "supportsCompact":false, "supportsFork":true, "supportsForkAtMessage":true,
        "supportsForkWhileRunning":true, "supportsUpdateProjectPath":true, "supportsSteering":true, "supportsSingleQuery":true,
        "supportsImages":true, "fileAttachmentMimeTypes":[], "acceptsApiProviderEndpoints":true,
        "supportedProtocols":["openai-compatible"], "authLoginSupported":true,
        "supportedPermissionModes":["default","manualBypass"], "supportedThinkingModes":["none","ultra"],
        "settings":settings(), "defaultSettings":{"ownerId":id,"schemaVersion":2,"values":values},
        "requiresStrictModelDiscovery":true, "generation":{"priority":10,"model":"sample-model"},
        "defaultModel":"sample-model", "models":models
    })
}

fn etag_trace(mode: &str) -> String {
    let mut models: Vec<_> = ["z", "Z", "ä", "Å", "12", "2"]
        .into_iter()
        .map(model)
        .collect();
    if mode == "reverse" {
        models.reverse();
    }
    let values = garcon_js::json::from_str(r#"{"10":"ten","2":"two","big":9007199254740992,"number":1.0,"exp":1e21,"__proto__":{"ignored":true},"constructor":3,"\ud83d\udcc1":"astral","\ufffd":"replacement"}"#).unwrap();
    let mut agents = vec![
        catalog_agent("z", models.clone(), values),
        catalog_agent("á", models.clone(), json!({"effort":"high"})),
    ];
    let endpoint = |id: &str| {
        json!({
            "id":id,"protocol":"openai-compatible","baseUrl":"https://example.invalid/v1","defaultModel":"x",
            "models":models,"supportsImages":false,"hasApiKey":false
        })
    };
    let mut endpoints = vec![endpoint("Z"), endpoint("á")];
    if mode == "reverse" {
        endpoints.reverse();
    }
    let provider = |id: &str| json!({"id":id,"revision":1,"label":id,"createdAt":"x","updatedAt":"x","endpoints":endpoints});
    let mut providers = vec![provider("P"), provider("p")];
    if mode == "reverse" {
        agents.reverse();
        providers.reverse();
    }
    let body: ModelCatalogResponse =
        typed(&json!({"catalog":{"agents":agents,"apiProviders":providers}}));
    create_catalog_etag(&body).unwrap()
}

type PendingCatalog = oneshot::Receiver<ExecutionOperationResult<Vec<AgentCatalogEntry>>>;

struct CachePorts {
    pending: RefCell<Option<PendingCatalog>>,
    fail_first: bool,
    next: Cell<usize>,
    calls: RefCell<Vec<Value>>,
}

fn agent(id: &str) -> AgentCatalogEntry {
    typed(&catalog_agent(
        id,
        vec![model("sample-model")],
        json!({"effort":"high"}),
    ))
}

#[async_trait(?Send)]
impl ModelCatalog for CachePorts {
    async fn get_agent_catalog_entries(
        &self,
        executor: &str,
        _: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        self.calls.borrow_mut().push(json!(["agents", executor]));
        let next = self.next.get() + 1;
        self.next.set(next);
        let pending = self.pending.borrow_mut().take();
        if let Some(pending) = pending {
            return pending.await?;
        }
        if next == 1 && self.fail_first {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Executor unavailable",
                503,
                true,
            )
            .into());
        }
        Ok(vec![agent(&format!("agent-{next}"))])
    }
    fn get_catalog(
        &self,
        executor: &str,
    ) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        self.calls.borrow_mut().push(json!(["providers", executor]));
        Ok(Vec::new())
    }
}

fn inspect(snapshot: &ModelCatalogSnapshot) -> Value {
    json!([snapshot.body.catalog.agents[0].id, snapshot.created_at])
}

async fn cache_trace(mode: &str) -> Value {
    let (resolve, pending) = oneshot::channel();
    let ports = Rc::new(CachePorts {
        pending: RefCell::new(
            matches!(mode, "stale-failure" | "stale-success" | "coalesced").then_some(pending),
        ),
        fail_first: mode == "failure",
        next: Cell::new(0),
        calls: RefCell::default(),
    });
    let clock = Rc::new(ManualClock::new(2_000));
    let cache = Rc::new(ModelCatalogResponseCache::new(
        clock.clone(),
        Rc::new(DetachedFailures::new(Rc::new(create_logger("test")))),
    ));
    let read = |instance| cache.get_snapshot(ports.clone(), Some(REMOTE), instance);
    let mut values = Vec::new();
    match mode {
        "stale-failure" | "stale-success" | "coalesced" => {
            let mut stale = Box::pin(read(Some("first")));
            assert!(futures::poll!(stale.as_mut()).is_pending());
            let mut concurrent = (mode == "coalesced").then(|| Box::pin(read(Some("first"))));
            if let Some(concurrent) = &mut concurrent {
                assert!(futures::poll!(concurrent.as_mut()).is_pending());
            }
            cache.clear(Some(REMOTE));
            let replacement = read(Some("first")).await.unwrap();
            values.push(inspect(&replacement));
            if mode == "stale-failure" {
                resolve
                    .send(Err(std::io::Error::other("Old executor unavailable").into()))
                    .unwrap();
                values.push(json!(stale.await.unwrap_err().to_string()));
            } else {
                resolve.send(Ok(vec![agent("agent-1")])).unwrap();
                let first = stale.await.unwrap();
                values.push(inspect(&first));
                values.push(if let Some(concurrent) = concurrent {
                    json!(Rc::ptr_eq(&first, &concurrent.await.unwrap()))
                } else {
                    Value::Null
                });
            }
            values.push(json!(Rc::ptr_eq(
                &replacement,
                &read(Some("first")).await.unwrap()
            )));
        }
        "failure" => {
            let error = read(None).await.unwrap_err();
            values.push(json!(error_metadata(error.as_error()).code));
            values.push(inspect(&read(None).await.unwrap()));
        }
        "ttl" | "instance" => {
            let first = read(Some("first")).await.unwrap();
            values.push(inspect(&first));
            clock.advance(59_999);
            values.push(json!(Rc::ptr_eq(
                &first,
                &read(Some("first")).await.unwrap()
            )));
            let replacement = if mode == "instance" {
                read(Some("second")).await.unwrap()
            } else {
                clock.advance(1);
                let stale = read(Some("first")).await.unwrap();
                assert!(Rc::ptr_eq(&first, &stale));
                tokio::task::yield_now().await;
                read(Some("first")).await.unwrap()
            };
            values.push(inspect(&replacement));
        }
        _ => panic!("undeliverable cache scenario {mode}"),
    }
    json!({"values":values,"calls":&*ports.calls.borrow()})
}

struct Integration {
    mode: String,
    descriptor: AgentDescriptor,
    settings: Vec<AgentSettingDescriptor>,
    signal: CancellationToken,
    clock: Option<Rc<ManualClock>>,
    release: RefCell<Option<oneshot::Receiver<()>>>,
    calls: Cell<usize>,
    effects: RefCell<Vec<Value>>,
}

#[async_trait(?Send)]
impl AgentCatalog for Integration {
    async fn snapshot(
        &self,
        request: AgentCatalogRequest,
    ) -> ExecutionOperationResult<AgentCatalogSnapshot> {
        let attempt = self.calls.get() + 1;
        self.calls.set(attempt);
        self.effects.borrow_mut().push(json!([
            "snapshot",
            request.strict,
            request.require_native_discovery,
            request.timeout_ms,
            request.dispatch_deadline
        ]));
        match self.mode.as_str() {
            "strict-missing" => {
                return Err(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::BINARY_NOT_FOUND,
                    "Unavailable binary",
                    false,
                    None,
                )
                .into());
            }
            "session-loss" => {
                return Err(ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    "Call was not sent",
                )
                .into());
            }
            "rejected" => {
                return Err(AgentCallError::new(
                    AgentDeliveryOutcome::Rejected,
                    "Provider rejected",
                )
                .into());
            }
            "discovery-aborted" => {
                return Err(ModelDiscoveryUnavailableError::new(
                    "Synthetic discovery cancelled",
                    vec![],
                )
                .with_diagnostic("AbortError", "DISCOVERY_CANCELLED")
                .into());
            }
            "cancelled" | "strict-error" | "relaxed-error" => {
                if self.mode == "cancelled" {
                    self.signal.cancel();
                }
                return Err(std::io::Error::other("provider failure").into());
            }
            "held" => {
                request.signal.cancelled().await;
                self.effects.borrow_mut().push(json!("sibling-cancelled"));
                return Err(garcon_base::errors::abort_error());
            }
            "slow" => {
                self.clock.as_ref().unwrap().advance(1_000);
            }
            "gated" if attempt > 1 => {
                let release = self.release.borrow_mut().take().unwrap();
                release.await.unwrap();
            }
            _ => {}
        }
        let discovered_model = if attempt > 1 {
            "fresh-after-idle"
        } else {
            "sample-model"
        };
        Ok(AgentCatalogSnapshot {
            models: vec![typed(
                &json!({"value":discovered_model,"label":"Sample Model","supportsImages":true}),
            )],
            default_model: discovered_model.into(),
            requires_strict_model_discovery: true,
            generation: Some(AgentGenerationModel {
                priority: Number(10.0),
                model: discovered_model.into(),
            }),
        })
    }
}

#[async_trait(?Send)]
impl AgentSettings for Integration {
    fn describe(&self) -> &[AgentSettingDescriptor] {
        &self.settings
    }
    fn defaults(&self) -> ExecutionOperationResult<AgentSettingsEnvelope> {
        Ok(typed(
            &json!({"ownerId":"sample-agent","schemaVersion":2,"values":{"effort":"high"}}),
        ))
    }
    fn parse(
        &self,
        input: AgentSettingsEnvelope,
    ) -> ExecutionOperationResult<AgentSettingsEnvelope> {
        Ok(input)
    }
    async fn migrate(
        &self,
        input: AgentSettingsEnvelope,
    ) -> ExecutionOperationResult<AgentSettingsEnvelope> {
        Ok(input)
    }
    fn apply_patch(
        &self,
        _: AgentSettingsEnvelope,
        _: IndexMap<String, Opaque>,
    ) -> ExecutionOperationResult<AgentSettingsEnvelope> {
        unreachable!("catalog reads do not update agent settings")
    }
}

impl CatalogIntegration for Integration {
    fn descriptor(&self) -> &AgentDescriptor {
        &self.descriptor
    }
    fn catalog(&self) -> &dyn AgentCatalog {
        self
    }
    fn settings(&self) -> &dyn AgentSettings {
        self
    }
    fn capabilities(&self) -> CatalogCapabilities<'_> {
        CatalogCapabilities {
            literal_execution: None,
            supports_compact: false,
            supports_steering: true,
            supports_single_query: true,
            file_attachment_mime_types: None,
            accepts_api_provider_endpoints: true,
            auth_login_supported: true,
        }
    }
}

struct Directory(Rc<Integration>);

impl CatalogDirectory for Directory {
    fn get(&self, agent: &str, _: Option<&str>) -> Option<Rc<dyn CatalogIntegration>> {
        (agent == self.0.descriptor.id).then(|| self.0.clone() as Rc<dyn CatalogIntegration>)
    }
    fn require(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> ExecutionOperationResult<Rc<dyn CatalogIntegration>> {
        Ok(self.0.clone())
    }
    fn list(&self, _: Option<&str>) -> ExecutionOperationResult<Vec<Rc<dyn CatalogIntegration>>> {
        Ok(vec![self.0.clone()])
    }
}

struct ServicePorts(Rc<AgentCatalogService>);

#[async_trait(?Send)]
impl ModelCatalog for ServicePorts {
    async fn get_agent_catalog_entries(
        &self,
        executor: &str,
        confirming: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        self.0
            .get_agent_catalog_entries(Some(executor), confirming.unwrap_or(&[]))
            .await
    }

    fn get_catalog(&self, _: &str) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        Ok(Vec::new())
    }
}

struct FanoutDirectory(Vec<Rc<Integration>>);

impl CatalogDirectory for FanoutDirectory {
    fn get(&self, agent: &str, _: Option<&str>) -> Option<Rc<dyn CatalogIntegration>> {
        self.0
            .iter()
            .find(|integration| integration.descriptor.id == agent)
            .map(|integration| integration.clone() as Rc<dyn CatalogIntegration>)
    }

    fn require(
        &self,
        agent: &str,
        _: Option<&str>,
    ) -> ExecutionOperationResult<Rc<dyn CatalogIntegration>> {
        self.get(agent, None)
            .ok_or_else(|| "missing fixture agent".into())
    }

    fn list(&self, _: Option<&str>) -> ExecutionOperationResult<Vec<Rc<dyn CatalogIntegration>>> {
        Ok(self
            .0
            .iter()
            .map(|integration| integration.clone() as Rc<dyn CatalogIntegration>)
            .collect())
    }
}

impl CatalogEndpointResolver for Integration {
    fn model_supports_images(&self, _: ModelImageSupport<'_>) -> ExecutionOperationResult<bool> {
        if self.mode == "provider-storage-unavailable" {
            return Err(providers_unavailable());
        }
        Ok(false)
    }
    fn get_model_options(
        &self,
        agent: &str,
        executor: &str,
    ) -> ExecutionOperationResult<Vec<AgentModelOption>> {
        self.effects
            .borrow_mut()
            .push(json!(["models", agent, executor]));
        match self.mode.as_str() {
            "merge" => Ok(["sample-model", "", "endpoint-model"]
                .into_iter()
                .map(|value| typed(&model(value)))
                .collect()),
            "provider-storage-unavailable" => Err(providers_unavailable()),
            "missing-executor" => Err(DomainError::new(
                ErrorCode::EXECUTOR_NOT_FOUND,
                "Missing executor",
                404,
                false,
            )
            .into()),
            "unexpected-provider-error" => Err(std::io::Error::other("Unexpected failure").into()),
            _ => Ok(Vec::new()),
        }
    }
}

fn providers_unavailable() -> Box<dyn std::error::Error> {
    DomainError::new(
        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE,
        "Provider storage unavailable",
        503,
        true,
    )
    .into()
}

fn test_integration(mode: &str, signal: CancellationToken) -> Rc<Integration> {
    Rc::new(Integration {
        mode: mode.into(),
        signal,
        clock: None,
        release: RefCell::default(),
        calls: Cell::new(0),
        effects: RefCell::default(),
        settings: typed(&settings()),
        descriptor: typed(&json!({
            "id":"sample-agent","label":"Sample Agent","icon":null,"supportedPermissionModes":["default","manualBypass"],
            "supportedThinkingModes":["none","ultra"],"supportsImages":true,"supportsProjectPathUpdate":true,
            "requiresNativePathForProjectPathUpdate":false,"supportedEndpointProtocols":["openai-compatible"],"configuration":[]
        })),
    })
}

fn identified_integration(mode: &str, id: &str) -> Rc<Integration> {
    let mut integration = test_integration(mode, CancellationToken::new());
    Rc::get_mut(&mut integration).unwrap().descriptor.id = id.into();
    integration
}

async fn service_trace(mode: &str) -> Value {
    let signal = CancellationToken::new();
    let integration = test_integration(mode, signal.clone());
    let catalog =
        AgentCatalogService::new(Rc::new(Directory(integration.clone())), integration.clone());
    let id = if mode == "missing" {
        "missing"
    } else {
        "sample-agent"
    };
    let result = catalog
        .get_agent_catalog_entry(
            id,
            AgentModelQuery {
                executor_id: Some(REMOTE),
                strict: mode == "strict-error",
                require_native_discovery: matches!(mode, "strict-missing" | "session-loss")
                    .then_some(RequireNativeDiscovery),
                signal: Some(CatalogQuerySignal {
                    token: &signal,
                    reason: &|| std::io::Error::other("Stopped").into(),
                }),
                timeout_ms: Some(500.0),
                dispatch_deadline: Some(2500.0),
            },
        )
        .await;
    let entry = match result {
        Ok(entry) => wire(&entry),
        Err(error) => json!({"error":error.to_string(),"code":error_metadata(error.as_ref()).code}),
    };
    json!({
        "entry":entry, "strict":catalog.requires_strict_model_discovery(id, Some(REMOTE)),
        "localStrict":catalog.requires_strict_model_discovery(id,None), "effects":&*integration.effects.borrow(),
    })
}

fn endpoint_catalog(mode: &str) -> AgentCatalogService {
    let integration = test_integration(mode, CancellationToken::new());
    AgentCatalogService::new(Rc::new(Directory(integration.clone())), integration)
}

#[tokio::test]
async fn provider_storage_unavailability_omits_only_endpoint_options() {
    let catalog = endpoint_catalog("provider-storage-unavailable");
    assert!(
        !catalog
            .has_endpoint_models("sample-agent", Some("remote"))
            .unwrap()
    );
    let entry = catalog
        .get_agent_catalog_entry(
            "sample-agent",
            AgentModelQuery {
                executor_id: Some("remote"),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        entry
            .models
            .iter()
            .map(|model| model.value.as_str())
            .collect::<Vec<_>>(),
        ["sample-model"]
    );
}

#[tokio::test(start_paused = true)]
async fn an_early_fanout_failure_cancels_sibling_discovery() {
    LocalSet::new()
        .run_until(async {
            let failing = identified_integration("session-loss", "a-failing");
            let held = identified_integration("held", "b-held");
            let service = Rc::new(AgentCatalogService::new(
                Rc::new(FanoutDirectory(vec![failing.clone(), held.clone()])),
                failing,
            ));
            let error = service
                .get_agent_catalog_entries(Some(REMOTE), &[])
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Call was not sent");
            tokio::task::yield_now().await;
            assert!(held.effects.borrow().contains(&json!("sibling-cancelled")));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn dropping_aggregate_discovery_cancels_every_sibling() {
    LocalSet::new()
        .run_until(async {
            let first = identified_integration("held", "a-held");
            let second = identified_integration("held", "b-held");
            let service = Rc::new(AgentCatalogService::new(
                Rc::new(FanoutDirectory(vec![first.clone(), second.clone()])),
                first.clone(),
            ));
            let mut reading = Box::pin(service.get_agent_catalog_entries(Some(REMOTE), &[]));
            assert!(futures::poll!(reading.as_mut()).is_pending());
            drop(reading);
            tokio::task::yield_now().await;
            for integration in [first, second] {
                assert!(
                    integration
                        .effects
                        .borrow()
                        .contains(&json!("sibling-cancelled"))
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn slow_provider_and_aggregate_discovery_emit_structured_timing_logs() {
    LocalSet::new()
        .run_until(async {
            let clock = Rc::new(ManualClock::new(0));
            let logger = Rc::new(RecordingLogger::default());
            let integration = {
                let mut integration = test_integration("slow", CancellationToken::new());
                Rc::get_mut(&mut integration).unwrap().clock = Some(clock.clone());
                integration
            };
            let service = Rc::new(AgentCatalogService::with_observability(
                Rc::new(Directory(integration.clone())),
                integration,
                clock,
                logger.clone(),
            ));
            service
                .get_agent_catalog_entries(Some(REMOTE), &[])
                .await
                .unwrap();
            let warnings = logger.messages(LogLevel::Warn);
            assert!(warnings.iter().any(|message| message.contains(
                "CATALOG_DISCOVERY_SLOW, agentId=sample-agent, executorId=22222222-2222-4222-8222-222222222222, durationMs=1000, outcome=success"
            )));
            assert!(warnings.iter().any(|message| message.contains(
                "CATALOG_BUILD_SLOW, executorId=22222222-2222-4222-8222-222222222222, durationMs=1000, outcome=success"
            )));
        })
        .await;
}

#[tokio::test]
async fn catalog_listing_does_not_suppress_executor_or_unexpected_provider_errors() {
    for (scenario, message, code) in [
        (
            "missing-executor",
            "Missing executor",
            Some(ErrorCode::EXECUTOR_NOT_FOUND),
        ),
        ("unexpected-provider-error", "Unexpected failure", None),
    ] {
        let catalog = endpoint_catalog(scenario);
        let lookup = catalog
            .has_endpoint_models("sample-agent", Some("remote"))
            .unwrap_err();
        let entry = catalog
            .get_agent_catalog_entry(
                "sample-agent",
                AgentModelQuery {
                    executor_id: Some("remote"),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        for error in [lookup, entry] {
            assert_eq!(error.to_string(), message);
            assert_eq!(
                as_domain_error(error.as_ref()).map(|domain| domain.code),
                code
            );
        }
    }
}

#[test]
fn image_checks_propagate_provider_storage_unavailability() {
    let catalog = endpoint_catalog("provider-storage-unavailable");
    let error = catalog
        .model_supports_images(ModelImageSupport {
            executor_id: Some("remote"),
            agent_id: "sample-agent",
            model: "endpoint-model",
            api_provider_id: Some("provider"),
            model_endpoint_id: Some("endpoint"),
        })
        .unwrap_err();
    assert_eq!(
        as_domain_error(error.as_ref()).unwrap().code,
        ErrorCode::API_PROVIDER_STORAGE_UNAVAILABLE
    );
}

#[test]
fn agent_model_catalog_recordings() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/agent-model-catalog");
    replay(dir, |name, args| {
        let mode = text(name, args.first())?
            .ok_or_else(|| CaseError::undeliverable("expected catalog scenario"))?;
        Ok(match name {
            "catalogEtagTrace" => json!(etag_trace(mode)),
            "catalogCacheTrace" => local.block_on(&runtime, async {
                tokio::time::timeout(std::time::Duration::from_secs(2), cache_trace(mode))
                    .await
                    .map_err(|_| CaseError::undeliverable("catalog cache trace did not finish"))
            })?,
            "catalogServiceTrace" => local.block_on(&runtime, service_trace(mode)),
            _ => return Err(CaseError::unhandled(name)),
        })
    });
}

#[tokio::test]
async fn an_old_catalog_failure_cannot_evict_a_replacement() {
    let trace = LocalSet::new()
        .run_until(cache_trace("stale-failure"))
        .await;
    assert_eq!(
        trace["values"],
        json!([["agent-2", 2000], "Old executor unavailable", true])
    );
}

#[derive(Default)]
struct PanickingCatalog {
    calls: Cell<usize>,
    release: RefCell<Option<oneshot::Receiver<()>>>,
}

impl PanickingCatalog {
    fn held() -> (Rc<Self>, oneshot::Sender<()>) {
        let (release, held) = oneshot::channel();
        (
            Rc::new(Self {
                calls: Cell::new(0),
                release: RefCell::new(Some(held)),
            }),
            release,
        )
    }
}

#[async_trait(?Send)]
impl ModelCatalog for PanickingCatalog {
    async fn get_agent_catalog_entries(
        &self,
        _: &str,
        _: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        let calls = self.calls.get() + 1;
        self.calls.set(calls);
        if calls == 1 {
            let release = self.release.take();
            if let Some(held) = release {
                held.await.unwrap();
            }
            panic!("synthetic catalog unwind");
        }
        Ok(vec![agent(&format!("agent-{calls}"))])
    }

    fn get_catalog(&self, _: &str) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        Ok(Vec::new())
    }
}

const CATALOG_PANIC: &str = "model_catalog.load panicked: synthetic catalog unwind";

fn panic_cache(logger: Rc<RecordingLogger>) -> Rc<ModelCatalogResponseCache> {
    Rc::new(ModelCatalogResponseCache::new(
        Rc::new(ManualClock::new(2_000)),
        Rc::new(DetachedFailures::new(logger)),
    ))
}

#[tokio::test]
async fn a_panic_in_the_inline_catalog_poll_reports_and_allows_retry() {
    LocalSet::new()
        .run_until(async {
            let log = Rc::new(RecordingLogger::default());
            let cache = panic_cache(log.clone());
            let ports = Rc::new(PanickingCatalog::default());
            let read = || cache.get_snapshot(ports.clone(), Some(REMOTE), Some("worker"));
            let mut first = Box::pin(read());
            assert!(futures::poll!(first.as_mut()).is_pending());
            assert_eq!(ports.calls.get(), 1, "the first provider poll is eager");
            assert_eq!(first.await.unwrap_err().to_string(), CATALOG_PANIC);
            let retried = read()
                .await
                .expect("the inline panic must not poison the retry");
            assert_eq!(retried.body.catalog.agents[0].id.as_str(), "agent-2");
            assert!(log.messages(LogLevel::Error).is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_panic_in_the_delayed_catalog_poll_settles_active_waiters_and_allows_retry() {
    LocalSet::new()
        .run_until(async {
            let log = Rc::new(RecordingLogger::default());
            let cache = panic_cache(log.clone());
            let (ports, release) = PanickingCatalog::held();
            let read = || cache.get_snapshot(ports.clone(), Some(REMOTE), Some("worker"));
            let mut first = Box::pin(read());
            let mut second = Box::pin(read());
            let mut abandoned = Box::pin(read());
            for waiter in [&mut first, &mut second, &mut abandoned] {
                assert!(futures::poll!(waiter.as_mut()).is_pending());
            }
            assert_eq!(ports.calls.get(), 1);
            drop(abandoned);
            release.send(()).unwrap();
            let first = first.await.unwrap_err();
            let second = second.await.unwrap_err();
            assert_eq!(first.to_string(), CATALOG_PANIC);
            assert!(std::ptr::eq(first.as_error(), second.as_error()));
            let retried = read()
                .await
                .expect("the resumed panic must not poison the retry");
            assert_eq!(retried.body.catalog.agents[0].id.as_str(), "agent-2");
            assert!(log.messages(LogLevel::Error).is_empty());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_catalog_panic_after_every_waiter_drops_reports_one_unhandled_rejection() {
    LocalSet::new()
        .run_until(async {
            let log = Rc::new(RecordingLogger::default());
            let cache = panic_cache(log.clone());
            let (ports, release) = PanickingCatalog::held();
            let read = || cache.get_snapshot(ports.clone(), Some(REMOTE), Some("worker"));
            let mut waiter = Box::pin(read());
            assert!(futures::poll!(waiter.as_mut()).is_pending());
            drop(waiter);
            release.send(()).unwrap();
            let expected = format!("unhandled rejection (non-fatal): {CATALOG_PANIC}");
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                log.wait_for(|message, _| message == expected),
            )
            .await
            .unwrap();
            assert_eq!(log.messages(LogLevel::Error), [expected]);
            assert_eq!(
                read().await.unwrap().body.catalog.agents[0].id.as_str(),
                "agent-2"
            );
        })
        .await;
}

#[tokio::test]
async fn a_stale_catalog_panic_cannot_evict_a_replacement_entry() {
    LocalSet::new()
        .run_until(async {
            for cleared in [true, false] {
                let cache = panic_cache(Rc::new(RecordingLogger::default()));
                let (ports, release) = PanickingCatalog::held();
                let read =
                    |instance| cache.get_snapshot(ports.clone(), Some(REMOTE), Some(instance));
                let mut old = Box::pin(read("initial"));
                assert!(futures::poll!(old.as_mut()).is_pending());
                let instance = if cleared {
                    cache.clear(Some(REMOTE));
                    "initial"
                } else {
                    "replacement"
                };
                let replacement = read(instance).await.unwrap();
                release.send(()).unwrap();
                assert_eq!(old.await.unwrap_err().to_string(), CATALOG_PANIC);
                let current = read(instance).await.unwrap();
                assert!(
                    Rc::ptr_eq(&current, &replacement),
                    "stale settlement evicted the replacement (cleared={cleared})"
                );
                assert_eq!(ports.calls.get(), 2);
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn warm_stale_reads_share_a_refresh_and_clear_blocks_for_a_replacement() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(CachePorts {
                pending: RefCell::default(),
                fail_first: false,
                next: Cell::new(0),
                calls: RefCell::default(),
            });
            let clock = Rc::new(ManualClock::new(2_000));
            let cache = Rc::new(ModelCatalogResponseCache::new(
                clock.clone(),
                Rc::new(DetachedFailures::new(Rc::new(create_logger("test")))),
            ));
            let read = || cache.get_snapshot(ports.clone(), Some(REMOTE), Some("worker"));
            let first = read().await.unwrap();
            let (old_resolve, old_pending) = oneshot::channel();
            ports.pending.replace(Some(old_pending));
            clock.advance(60_000);
            let stale = read().await.unwrap();
            assert!(Rc::ptr_eq(&first, &stale));
            let concurrent = read().await.unwrap();
            assert!(Rc::ptr_eq(&first, &concurrent));
            assert_eq!(ports.next.get(), 2);

            cache.clear(Some(REMOTE));
            let (new_resolve, new_pending) = oneshot::channel();
            ports.pending.replace(Some(new_pending));
            let mut replacement = Box::pin(read());
            assert!(futures::poll!(replacement.as_mut()).is_pending());
            assert_eq!(ports.next.get(), 3);
            old_resolve.send(Ok(vec![agent("old-stale")])).unwrap();
            tokio::task::yield_now().await;
            assert!(futures::poll!(replacement.as_mut()).is_pending());
            new_resolve.send(Ok(vec![agent("replacement")])).unwrap();
            let replacement = replacement.await.unwrap();
            assert_eq!(
                replacement.body.catalog.agents[0].id.as_str(),
                "replacement"
            );
            assert!(Rc::ptr_eq(&replacement, &read().await.unwrap()));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_long_idle_read_awaits_fresh_models_instead_of_reswarming_the_stale_snapshot() {
    LocalSet::new()
        .run_until(async {
            let integration = test_integration("gated", CancellationToken::new());
            let clock = Rc::new(ManualClock::new(2_000));
            let service = Rc::new(AgentCatalogService::with_observability(
                Rc::new(Directory(integration.clone())),
                integration.clone(),
                clock.clone(),
                Rc::new(RecordingLogger::default()),
            ));
            let ports = Rc::new(ServicePorts(service));
            let cache = Rc::new(ModelCatalogResponseCache::new(
                clock.clone(),
                Rc::new(DetachedFailures::new(Rc::new(create_logger("test")))),
            ));
            let read = || cache.get_snapshot(ports.clone(), Some(REMOTE), Some("worker"));
            let first = read().await.unwrap();
            assert_eq!(first.body.catalog.agents[0].default_model, "sample-model");
            let (resolve, pending) = oneshot::channel();
            integration.release.replace(Some(pending));
            clock.advance(900_000);
            let mut refreshing = Box::pin(read());
            tokio::task::yield_now().await;
            assert!(futures::poll!(refreshing.as_mut()).is_pending());
            resolve.send(()).unwrap();
            let refreshed = refreshing.await.unwrap();
            assert_eq!(
                refreshed.body.catalog.agents[0].default_model,
                "fresh-after-idle"
            );
            assert_eq!(refreshed.created_at, 902_000);
            assert!(!Rc::ptr_eq(&first, &refreshed));
            assert_eq!(integration.calls.get(), 2);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_detached_stale_refresh_failure_is_reported_and_does_not_become_empty_success() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(CachePorts {
                pending: RefCell::default(),
                fail_first: false,
                next: Cell::new(0),
                calls: RefCell::default(),
            });
            let clock = Rc::new(ManualClock::new(2_000));
            let logger = Rc::new(RecordingLogger::default());
            let cache = Rc::new(ModelCatalogResponseCache::new(
                clock.clone(),
                Rc::new(DetachedFailures::new(logger.clone())),
            ));
            let read = || cache.get_snapshot(ports.clone(), Some(REMOTE), Some("worker"));
            let first = read().await.unwrap();
            let (resolve, pending) = oneshot::channel();
            ports.pending.replace(Some(pending));
            clock.advance(60_000);
            assert!(Rc::ptr_eq(&first, &read().await.unwrap()));
            resolve
                .send(Err(std::io::Error::other("stale refresh failed").into()))
                .unwrap();
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                logger.wait_for(|message, _| message.contains("stale refresh failed")),
            )
            .await
            .unwrap();
            let rebuilt = read().await.unwrap();
            assert_eq!(rebuilt.body.catalog.agents[0].id.as_str(), "agent-3");
            assert_eq!(ports.next.get(), 3);
        })
        .await;
}

#[tokio::test]
async fn rebuilds_after_clear_is_called() {
    LocalSet::new()
        .run_until(async {
            let ports = Rc::new(CachePorts {
                pending: RefCell::default(),
                fail_first: false,
                next: Cell::new(0),
                calls: RefCell::default(),
            });
            let cache = Rc::new(ModelCatalogResponseCache::new(
                Rc::new(ManualClock::new(2_000)),
                Rc::new(DetachedFailures::new(Rc::new(create_logger("test")))),
            ));
            let first = cache.get_snapshot(ports.clone(), None, None).await.unwrap();
            assert_eq!(first.body.catalog.agents[0].id.as_str(), "agent-1");
            cache.clear(None);
            let second = cache.get_snapshot(ports.clone(), None, None).await.unwrap();
            assert_eq!(second.body.catalog.agents[0].id.as_str(), "agent-2");
            assert_eq!(ports.next.get(), 2);
        })
        .await;
}

#[tokio::test]
async fn does_not_commit_a_stale_snapshot_when_clear_runs_during_an_in_flight_fetch() {
    LocalSet::new()
        .run_until(async {
            let (resolve, pending) = oneshot::channel();
            let ports = Rc::new(CachePorts {
                pending: RefCell::new(Some(pending)),
                fail_first: false,
                next: Cell::new(0),
                calls: RefCell::default(),
            });
            let cache = Rc::new(ModelCatalogResponseCache::new(
                Rc::new(ManualClock::new(2_000)),
                Rc::new(DetachedFailures::new(Rc::new(create_logger("test")))),
            ));
            let mut stale = Box::pin(cache.get_snapshot(ports.clone(), None, None));
            assert!(futures::poll!(stale.as_mut()).is_pending());
            cache.clear(None);
            resolve.send(Ok(vec![agent("agent-1")])).unwrap();
            assert_eq!(
                stale.await.unwrap().body.catalog.agents[0].id.as_str(),
                "agent-1"
            );
            let fresh = cache.get_snapshot(ports.clone(), None, None).await.unwrap();
            assert_eq!(fresh.body.catalog.agents[0].id.as_str(), "agent-2");
            assert_eq!(ports.next.get(), 2);
        })
        .await;
}

#[test]
fn reordering_nested_models_and_providers_does_not_change_the_etag() {
    assert_eq!(etag_trace("normal"), etag_trace("reverse"));
}

#[tokio::test]
async fn catalog_distinguishes_a_missing_binary_from_a_lost_executor_session() {
    let missing = service_trace("strict-missing").await;
    assert_eq!(missing["entry"]["models"], json!([]));
    assert_eq!(missing["strict"], false);
    let lost = service_trace("session-loss").await;
    assert_eq!(
        lost["entry"],
        json!({"error":"Call was not sent","code":"UNAVAILABLE"})
    );
}

#[tokio::test]
async fn a_relaxed_catalog_read_propagates_an_erased_discovery_abort() {
    let trace = service_trace("discovery-aborted").await;
    assert_eq!(
        trace["entry"],
        json!({"error":"Synthetic discovery cancelled","code":"DISCOVERY_CANCELLED"})
    );
}
