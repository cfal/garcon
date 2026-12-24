use std::{cell::RefCell, collections::VecDeque};

use garcon_contract::agent_integration::AgentDescriptor;
use garcon_execution::catalog_service::{
    AgentCatalogService, CatalogCapabilities, CatalogDirectory, CatalogEndpointResolver,
    CatalogIntegration, ModelImageSupport,
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationError},
    services::{AgentCatalog, AgentCatalogRequest, AgentCatalogSnapshot, AgentSettings},
    versioned_settings::VersionedSettings,
};
use http::{HeaderMap, Request, header::IF_NONE_MATCH};
use tokio::{sync::Notify, time::timeout};
use url::Url;

use super::*;
use crate::{
    http_route::{invoke_raw_route, invoke_shared_route},
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
    route_request::ForwardedCall,
};

const WORKER: &str = "22222222-2222-4222-8222-222222222222";
const PATH: &str = "/api/v1/models";

#[derive(Clone, Copy, Default)]
enum Read {
    #[default]
    Ordinary,
    Empty,
    SignedIn,
    Replace,
    Offline,
    Fail(AgentIntegrationErrorCode, bool),
    Delivery(AgentDeliveryOutcome, AgentIntegrationErrorCode),
    DomainOffline,
    BlockLogin(bool),
    Stale,
}

struct Agent {
    descriptor: AgentDescriptor,
    settings: VersionedSettings,
    reads: RefCell<VecDeque<Read>>,
    calls: RefCell<Vec<(bool, bool)>>,
    worker: Rc<Worker>,
    login_started: Notify,
    release_login: Notify,
}

#[derive(Default)]
struct Worker {
    replaced: Cell<bool>,
    offline: Cell<bool>,
}

impl Worker {
    fn instance(&self) -> Result<String, DomainError> {
        if self.offline.get() {
            return Err(DomainError::new(
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Synthetic executor offline",
                503,
                false,
            ));
        }
        Ok(if self.replaced.get() {
            "second"
        } else {
            "first"
        }
        .into())
    }
}

impl Agent {
    fn new(id: &str, worker: Rc<Worker>) -> Self {
        let descriptor = garcon_js::json::from_str(
            &json!({
                "id": id, "label": id, "supportedPermissionModes": ["default"],
                "supportedThinkingModes": ["none"], "supportsImages": false,
                "supportsProjectPathUpdate": false, "requiresNativePathForProjectPathUpdate": false,
                "supportedEndpointProtocols": [], "configuration": [],
            })
            .to_string(),
        )
        .unwrap();
        let settings = VersionedSettings::new(
            garcon_js::json::from_str(
                &json!({
                    "ownerId": id, "schemaVersion": 1, "values": {},
                })
                .to_string(),
            )
            .unwrap(),
            vec![],
            None,
        );
        Self {
            descriptor,
            settings,
            worker,
            reads: RefCell::default(),
            calls: RefCell::default(),
            login_started: Notify::new(),
            release_login: Notify::new(),
        }
    }

    fn queue(&self, reads: impl IntoIterator<Item = Read>) {
        self.reads.borrow_mut().extend(reads);
    }
}

fn snapshot(model: &str) -> AgentCatalogSnapshot {
    let mut models = entry().models;
    models[0].value = model.into();
    models[0].label = model.into();
    if model.is_empty() {
        models.clear();
    }
    AgentCatalogSnapshot {
        default_model: model.into(),
        models,
        requires_strict_model_discovery: true,
        generation: None,
    }
}

#[async_trait(?Send)]
impl AgentCatalog for Agent {
    async fn snapshot(
        &self,
        request: AgentCatalogRequest,
    ) -> ExecutionOperationResult<AgentCatalogSnapshot> {
        self.calls
            .borrow_mut()
            .push((request.strict, request.require_native_discovery.is_some()));
        let read = self.reads.borrow_mut().pop_front().unwrap_or_default();
        match read {
            Read::Ordinary => Ok(snapshot("ordinary")),
            Read::Empty => Ok(snapshot("")),
            Read::SignedIn => Ok(snapshot("signed-in")),
            Read::Replace => {
                self.worker.replaced.set(true);
                Ok(snapshot("retired"))
            }
            Read::Offline => {
                self.worker.offline.set(true);
                Err("Synthetic link loss".into())
            }
            Read::Fail(code, retryable) => Err(AgentIntegrationError::new(
                code,
                "Synthetic discovery failure",
                retryable,
                None,
            )
            .into()),
            Read::Delivery(outcome, code) => {
                Err(AgentCallError::with_code(outcome, "Synthetic delivery failure", code).into())
            }
            Read::DomainOffline => Err(DomainError::new(
                ErrorCode::EXECUTOR_UNAVAILABLE,
                "Synthetic executor offline",
                503,
                false,
            )
            .into()),
            Read::BlockLogin(success) => {
                assert!(request.strict && request.require_native_discovery.is_some());
                self.login_started.notify_one();
                self.release_login.notified().await;
                if success {
                    Ok(snapshot("login-only"))
                } else {
                    Err(AgentIntegrationError::new(
                        AgentIntegrationErrorCode::UNAVAILABLE,
                        "Synthetic login failure",
                        true,
                        None,
                    )
                    .into())
                }
            }
            Read::Stale => Err(ModelDiscoveryUnavailableError::new(
                "Synthetic strict failure",
                snapshot("ordinary").models,
            )
            .into()),
        }
    }
}

impl CatalogIntegration for Agent {
    fn descriptor(&self) -> &AgentDescriptor {
        &self.descriptor
    }
    fn catalog(&self) -> &dyn AgentCatalog {
        self
    }
    fn settings(&self) -> &dyn AgentSettings {
        &self.settings
    }
    fn capabilities(&self) -> CatalogCapabilities<'_> {
        CatalogCapabilities {
            literal_execution: None,
            supports_compact: false,
            supports_steering: false,
            supports_single_query: false,
            file_attachment_mime_types: None,
            accepts_api_provider_endpoints: false,
            auth_login_supported: false,
        }
    }
}

struct Directory([Rc<Agent>; 2]);

impl CatalogDirectory for Directory {
    fn get(&self, id: &str, _: Option<&str>) -> Option<Rc<dyn CatalogIntegration>> {
        self.0
            .iter()
            .find(|agent| agent.descriptor.id == id)
            .map(|agent| agent.clone() as Rc<dyn CatalogIntegration>)
    }
    fn require(
        &self,
        id: &str,
        executor: Option<&str>,
    ) -> ExecutionOperationResult<Rc<dyn CatalogIntegration>> {
        self.0[0].worker.instance()?;
        self.get(id, executor)
            .ok_or_else(|| "Unknown synthetic agent".into())
    }
    fn list(
        &self,
        executor: Option<&str>,
    ) -> ExecutionOperationResult<Vec<Rc<dyn CatalogIntegration>>> {
        assert_eq!(executor, Some(WORKER));
        self.0[0].worker.instance()?;
        Ok(self
            .0
            .iter()
            .map(|agent| agent.clone() as Rc<dyn CatalogIntegration>)
            .collect())
    }
}

struct NoEndpoints;

impl CatalogEndpointResolver for NoEndpoints {
    fn model_supports_images(&self, _: ModelImageSupport<'_>) -> ExecutionOperationResult<bool> {
        panic!("catalog read must not select a model")
    }
    fn get_model_options(
        &self,
        _: &str,
        _: &str,
    ) -> ExecutionOperationResult<Vec<garcon_contract::agents::AgentModelOption>> {
        Ok(vec![])
    }
}

struct Catalog {
    service: Rc<AgentCatalogService>,
    directory: Rc<Directory>,
}

#[async_trait(?Send)]
impl ModelCatalog for Catalog {
    async fn get_agent_catalog_entries(
        &self,
        executor: &str,
        confirming: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        self.service
            .get_agent_catalog_entries(Some(executor), confirming.unwrap_or_default())
            .await
    }
    fn get_catalog(&self, _: &str) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
        Ok(vec![])
    }
}

#[async_trait(?Send)]
impl SelectedAgentModels for Catalog {
    async fn get_entry(
        &self,
        agent: &str,
        executor: &str,
        strict: bool,
    ) -> ExecutionOperationResult<Option<AgentCatalogEntry>> {
        self.service
            .get_agent_catalog_entry(
                agent,
                AgentModelQuery {
                    executor_id: Some(executor),
                    strict,
                    ..Default::default()
                },
            )
            .await
    }
    fn assert_available(&self, agent: &str, executor: &str) -> ExecutionOperationResult<()> {
        self.directory.require(agent, Some(executor)).map(|_| ())
    }
    fn requires_strict(&self, agent: &str, executor: &str) -> bool {
        self.service
            .requires_strict_model_discovery(agent, Some(executor))
    }
}

struct Fixture {
    worker: Rc<Worker>,
    selected: Rc<Agent>,
    healthy: Rc<Agent>,
    routes: RouteMap<Route>,
}

impl Fixture {
    fn new() -> Self {
        let worker = Rc::new(Worker::default());
        let selected = Rc::new(Agent::new("selected", worker.clone()));
        let healthy = Rc::new(Agent::new("healthy", worker.clone()));
        let directory = Rc::new(Directory([selected.clone(), healthy.clone()]));
        let catalog = Rc::new(Catalog {
            service: Rc::new(AgentCatalogService::new(
                directory.clone(),
                Rc::new(NoEndpoints),
            )),
            directory,
        });
        let routes = model_routes(catalog, cache(), Rc::new(ManualClock::new(0)), {
            let worker = worker.clone();
            move |executor| {
                assert_eq!(executor, WORKER);
                worker.instance()
            }
        });
        Self {
            worker,
            selected,
            healthy,
            routes,
        }
    }

    async fn exchange(&self, query: &str) -> Response<RouteBody> {
        self.exchange_with(query, None).await
    }

    async fn exchange_with(&self, query: &str, if_none_match: Option<&str>) -> Response<RouteBody> {
        let url = Url::parse(&format!(
            "http://localhost{PATH}?executorId={WORKER}{query}"
        ))
        .unwrap();
        let mut request = Request::get(url.as_str());
        if let Some(tag) = if_none_match {
            request = request.header(IF_NONE_MATCH, tag);
        }
        let request = request
            .body(RequestBody::new(
                http_body_util::Full::new(Default::default()),
                Default::default(),
            ))
            .unwrap();
        invoke_raw_route(
            &self.routes[PATH][&Method::GET],
            request,
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap()
    }

    async fn forwarded(&self, query: &str) -> RouteResponse {
        let url = Url::parse(&format!(
            "http://localhost{PATH}?executorId={WORKER}{query}"
        ))
        .unwrap();
        let call = ForwardedCall {
            path: PATH.into(),
            query: url
                .query_pairs()
                .map(|(name, value)| [name.into_owned(), value.into_owned()])
                .collect(),
            body: garcon_js::json::Opaque::from_value(Value::Null),
            signal: Default::default(),
        };
        let Some(reply) = self.routes[PATH][&Method::GET].handle_forwarded(
            call,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        ) else {
            panic!("the models route must be a shared route");
        };
        invoke_shared_route(reply).await.unwrap()
    }

    async fn get(&self, query: &str) -> Reply {
        let response = self.exchange(query).await;
        let RouteBody::Buffered(Some(body)) = response.body() else {
            panic!("expected JSON");
        };
        Reply {
            status: response.status(),
            instance: response
                .headers()
                .get(CATALOG_INSTANCE_HEADER)
                .map(|header| header.to_str().unwrap().to_owned()),
            body: garcon_js::json::from_slice(body).unwrap(),
        }
    }
}

struct Reply {
    status: StatusCode,
    instance: Option<String>,
    body: Value,
}

impl Reply {
    fn model(&self, index: usize, agent: &str, model: &str) {
        assert_eq!(self.status, StatusCode::OK, "{}", self.body);
        let entry = &self.body["catalog"]["agents"][index];
        assert_eq!(entry["id"], agent);
        assert_eq!(entry["defaultModel"], model);
        assert_eq!(
            entry["models"],
            serde_json::to_value(snapshot(model).models).unwrap()
        );
    }

    fn failure(&self, status: StatusCode, code: &str) {
        assert_eq!(self.status, status, "{}", self.body);
        assert_eq!(self.body["errorCode"], code);
        assert!(self.body.get("catalog").is_none());
    }
}

#[tokio::test]
async fn never_publishes_ordinary_discovery_from_a_replaced_worker() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.selected.queue([Read::Replace]);
            fixture
                .get("")
                .await
                .failure(StatusCode::SERVICE_UNAVAILABLE, "EXECUTOR_UNAVAILABLE");
            let reply = fixture.get("").await;
            reply.model(0, "selected", "ordinary");
            assert_eq!(reply.instance.as_deref(), Some("second"));
            assert_eq!(fixture.selected.calls.borrow().len(), 2);
        })
        .await;
}

#[tokio::test]
async fn bypasses_a_pre_confirmation_cache_entry_only_for_the_worker_that_completed_login() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture
                .selected
                .queue([Read::Empty, Read::Ordinary, Read::Replace]);
            fixture.get("").await.model(0, "selected", "");
            fixture
                .get("&loginInstance=first")
                .await
                .model(0, "selected", "ordinary");
            for _ in 0..2 {
                fixture
                    .get("&loginInstance=first")
                    .await
                    .failure(StatusCode::CONFLICT, "LOGIN_INSTANCE_CHANGED");
            }
            assert_eq!(fixture.selected.calls.borrow().len(), 3);
        })
        .await;
}

#[tokio::test]
async fn isolates_ordinary_discovery_from_an_overlapping_login_s() {
    LocalSet::new()
        .run_until(async {
            for succeeds in [true, false] {
                let fixture = Fixture::new();
                fixture.selected.queue([Read::BlockLogin(succeeds)]);
                let login = fixture.get("&loginInstance=first&loginAgent=selected");
                let ordinary = async {
                    fixture.selected.login_started.notified().await;
                    let reply = fixture.get("").await;
                    fixture.selected.release_login.notify_one();
                    reply
                };
                let (login, ordinary) = timeout(std::time::Duration::from_secs(5), async {
                    tokio::join!(login, ordinary)
                })
                .await
                .unwrap();
                if succeeds {
                    login.model(0, "selected", "login-only");
                } else {
                    login.failure(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "MODEL_DISCOVERY_UNAVAILABLE",
                    );
                }
                ordinary.model(0, "selected", "ordinary");
                fixture.get("").await.model(0, "selected", "ordinary");
                assert_eq!(
                    *fixture.selected.calls.borrow(),
                    [(true, true), (false, false)]
                );
            }
        })
        .await;
}

#[tokio::test]
async fn requires_successful_native_discovery_for_the_confirmed_login_even_with_a_usable_fallback()
{
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.selected.queue([
                Read::Ordinary,
                Read::Fail(AgentIntegrationErrorCode::UNAVAILABLE, true),
                Read::Empty,
            ]);
            let ordinary = fixture.get("").await;
            ordinary.model(0, "selected", "ordinary");
            assert_eq!(ordinary.instance.as_deref(), Some("first"));
            let query = "&loginInstance=first&loginAgent=selected";
            let reply = fixture.get(query).await;
            reply.failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "MODEL_DISCOVERY_UNAVAILABLE",
            );
            assert_eq!(reply.body["retryable"], true);
            fixture.get(query).await.model(0, "selected", "");
            assert_eq!(
                *fixture.selected.calls.borrow(),
                [(false, false), (true, true), (true, true)]
            );
        })
        .await;
}

#[tokio::test]
async fn reports_temporary_rpc_admission_pressure_separately_from_executor_loss() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.selected.queue([Read::Delivery(
                AgentDeliveryOutcome::NotDispatched,
                AgentIntegrationErrorCode::EXECUTOR_BUSY,
            )]);
            let reply = fixture.get("&loginInstance=first").await;
            reply.failure(StatusCode::TOO_MANY_REQUESTS, "EXECUTOR_BUSY");
            assert_eq!(reply.body["retryable"], true);
        })
        .await;
}

#[tokio::test]
async fn does_not_validate_or_cache_a_partial_catalog_after_code() {
    use AgentIntegrationErrorCode as Code;
    LocalSet::new()
        .run_until(async {
            for (rejected, code) in [
                (
                    Read::Delivery(AgentDeliveryOutcome::NotDispatched, Code::UNAVAILABLE),
                    "UNAVAILABLE",
                ),
                (
                    Read::Delivery(AgentDeliveryOutcome::Unknown, Code::OUTCOME_UNKNOWN),
                    "OUTCOME_UNKNOWN",
                ),
                (Read::DomainOffline, "EXECUTOR_UNAVAILABLE"),
            ] {
                let fixture = Fixture::new();
                fixture.selected.queue([rejected]);
                fixture
                    .get("")
                    .await
                    .failure(StatusCode::SERVICE_UNAVAILABLE, code);
                let reply = fixture.get("").await;
                reply.model(0, "selected", "ordinary");
                reply.model(1, "healthy", "ordinary");
                assert_eq!(fixture.selected.calls.borrow().len(), 2);
            }
        })
        .await;
}

struct CatalogFailure {
    read: Read,
    status: StatusCode,
    reply: &'static str,
}

fn catalog_failures() -> [CatalogFailure; 4] {
    use AgentIntegrationErrorCode as Code;
    [
        CatalogFailure {
            read: Read::Delivery(AgentDeliveryOutcome::NotDispatched, Code::UNAVAILABLE),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"Synthetic delivery failure","errorCode":"UNAVAILABLE","retryable":false}"#,
        },
        CatalogFailure {
            read: Read::Delivery(AgentDeliveryOutcome::Unknown, Code::OUTCOME_UNKNOWN),
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"Synthetic delivery failure","errorCode":"OUTCOME_UNKNOWN","retryable":false}"#,
        },
        CatalogFailure {
            read: Read::Delivery(AgentDeliveryOutcome::NotDispatched, Code::EXECUTOR_BUSY),
            status: StatusCode::TOO_MANY_REQUESTS,
            reply: r#"{"success":false,"error":"Synthetic delivery failure","errorCode":"EXECUTOR_BUSY","retryable":true}"#,
        },
        CatalogFailure {
            read: Read::DomainOffline,
            status: StatusCode::SERVICE_UNAVAILABLE,
            reply: r#"{"success":false,"error":"Synthetic executor offline","errorCode":"EXECUTOR_UNAVAILABLE","retryable":false}"#,
        },
    ]
}

async fn catalog_failure(read: Read) -> Response<RouteBody> {
    let fixture = Fixture::new();
    fixture.selected.queue([read]);
    fixture.exchange("").await
}

#[tokio::test]
async fn catalog_failures_keep_their_reply_bytes_status_and_headers() {
    LocalSet::new()
        .run_until(async {
            for failure in catalog_failures() {
                let response = catalog_failure(failure.read).await;
                let RouteBody::Buffered(Some(body)) = response.body() else {
                    panic!("expected JSON");
                };
                let body = std::str::from_utf8(body).unwrap();
                assert_eq!(response.status(), failure.status, "{body}");
                assert_eq!(response.headers().len(), 1, "{:?}", response.headers());
                assert_eq!(
                    response.headers()[http::header::CONTENT_TYPE],
                    "application/json;charset=utf-8"
                );
                assert_eq!(body, failure.reply);
            }
        })
        .await;
}

#[test]
fn catalog_failures_are_never_reported_as_unhandled() {
    if let Some(stderr) = crate::listener::panic_child::stderr_of(
        "routes::models::tests::aggregate::catalog_failures_are_never_reported_as_unhandled",
    ) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            0,
            "{stderr}"
        );
        return;
    }
    crate::listener::panic_child::run_local(async {
        for failure in catalog_failures() {
            catalog_failure(failure.read).await;
        }
    });
}

#[tokio::test]
async fn isolates_provider_discovery_failures_from_healthy_agents() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            fixture.selected.queue([Read::Fail(
                AgentIntegrationErrorCode::PROVIDER_FAILURE,
                false,
            )]);
            let reply = fixture.get("").await;
            reply.model(0, "selected", "");
            reply.model(1, "healthy", "ordinary");
        })
        .await;
}

#[tokio::test]
async fn removes_only_the_unavailable_native_models_after_login_discovery_reports_s() {
    use AgentIntegrationErrorCode as Code;
    LocalSet::new()
        .run_until(async {
            for code in [
                Code::BINARY_NOT_FOUND,
                Code::INVALID_SETTINGS,
                Code::INVALID_ENDPOINT,
            ] {
                let fixture = Fixture::new();
                fixture
                    .selected
                    .queue([Read::Ordinary, Read::Fail(code, false)]);
                fixture.healthy.queue([Read::Ordinary, Read::SignedIn]);
                fixture.get("").await.model(0, "selected", "ordinary");
                let reply = fixture
                    .get("&loginInstance=first&loginAgent=selected&loginAgent=healthy")
                    .await;
                assert_eq!(reply.instance.as_deref(), Some("first"));
                reply.model(0, "selected", "");
                reply.model(1, "healthy", "signed-in");
                assert_eq!(
                    *fixture.healthy.calls.borrow(),
                    [(false, false), (true, true)]
                );
            }
        })
        .await;
}

#[tokio::test]
async fn reports_a_missing_binary_during_direct_strict_selection_instead_of_validating_an_empty_entry()
 {
    LocalSet::new().run_until(async {
        let fixture = Fixture::new();
        let query = "&agent=selected";
        fixture.get(query).await.model(0, "selected", "ordinary");
        fixture.selected.queue([Read::Fail(AgentIntegrationErrorCode::BINARY_NOT_FOUND, false); 2]);
        let reply = fixture.get(query).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reply.body, json!({"error": "Model discovery unavailable", "reason": "Synthetic discovery failure"}));
        assert_eq!(*fixture.selected.calls.borrow(), [(false, false), (true, false), (false, false), (true, false)]);
    }).await;
}

#[tokio::test]
async fn retains_learned_strict_discovery_and_stale_models_after_a_non_strict_rpc_failure() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let query = "&agent=selected";
            fixture.get(query).await.model(0, "selected", "ordinary");
            fixture.selected.queue([
                Read::Fail(AgentIntegrationErrorCode::PROVIDER_FAILURE, false),
                Read::Stale,
            ]);
            fixture.selected.calls.borrow_mut().clear();
            let reply = fixture.get(query).await;
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(reply.body["error"], "Model discovery unavailable");
            assert_eq!(
                reply.body["catalog"]["agents"][0]["models"],
                serde_json::to_value(snapshot("ordinary").models).unwrap()
            );
            assert_eq!(
                *fixture.selected.calls.borrow(),
                [(false, false), (true, false)]
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_retained_integration_that_goes_offline_s_discovery() {
    LocalSet::new()
        .run_until(async {
            let query = "&agent=selected";
            for before in [true, false] {
                let fixture = Fixture::new();
                fixture.get(query).await.model(0, "selected", "ordinary");
                fixture.selected.calls.borrow_mut().clear();
                if before {
                    fixture.worker.offline.set(true);
                } else {
                    fixture.selected.queue([Read::Offline]);
                }
                fixture
                    .get(query)
                    .await
                    .failure(StatusCode::SERVICE_UNAVAILABLE, "EXECUTOR_UNAVAILABLE");
                assert_eq!(fixture.selected.calls.borrow().len(), usize::from(!before));
            }
        })
        .await;
}

fn header_lines(headers: &HeaderMap) -> Vec<String> {
    let mut lines: Vec<String> = headers
        .iter()
        .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap()))
        .collect();
    lines.sort();
    lines
}

#[tokio::test]
async fn forwarded_model_reads_answer_like_http_reads_without_the_not_modified_hint() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new();
            let duplicate = format!("&executorId={WORKER}");
            for query in [
                "",
                "&agent=",
                "&agent=selected",
                "&agent=missing",
                duplicate.as_str(),
            ] {
                let http = fixture.exchange(query).await;
                let RouteBody::Buffered(Some(body)) = http.body() else {
                    panic!("expected JSON");
                };
                let forwarded = fixture.forwarded(query).await;
                assert_eq!(
                    (
                        forwarded.status(),
                        header_lines(forwarded.headers()),
                        forwarded.body().as_deref().unwrap(),
                    ),
                    (http.status(), header_lines(http.headers()), &body[..]),
                    "{query}"
                );
            }
            let full = fixture.exchange("").await;
            let etag = full.headers()[ETAG].to_str().unwrap().to_owned();
            let revalidated = fixture.exchange_with("", Some(&etag)).await;
            assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);
            let forwarded = fixture.forwarded("").await;
            assert_eq!(forwarded.status(), StatusCode::OK);
            assert_eq!(forwarded.headers()[ETAG], etag.as_str());
            assert!(forwarded.body().is_some());
        })
        .await;
}
