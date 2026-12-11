use crate::{
    http_request::request_url, http_route::invoke_raw_route, http_route_types::RouteBody,
    listener::RequestBody,
};
use garcon_base::{executor_connection_url::executor_connection_url, log::create_logger};
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse,
    executors::{LOCAL_EXECUTOR_ID, parse_executor_connection},
};
use garcon_interface::{
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
    terminals::ExecutionTerminalService,
};
use garcon_remote_client::{
    executor_manager::ExecutorManagerOptions, remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::public_url::executor_public_url;
use http::{Request, header};
use serde_json::json;
use tokio::task::LocalSet;

use super::*;

const ORIGIN: &str = "11111111-1111-4111-8111-111111111111";
const CONTROLLER: &str = "https://controller.invalid";
const ROUTE: &str = "/api/v1/executors";

fn context(forwarded: bool) -> HttpRouteContext {
    HttpRouteContext::new(
        forwarded.then(|| ServerPrincipal::Executor {
            key: "synthetic-origin".into(),
            executor_id: ORIGIN.into(),
        }),
        ([127, 0, 0, 1], 0).into(),
    )
}

struct OfflineLocal;

#[async_trait::async_trait(?Send)]
impl ExecutionRuntimeApi for OfflineLocal {
    fn id(&self) -> &str {
        LOCAL_EXECUTOR_ID
    }

    fn availability(&self) -> ExecutorAvailability {
        ExecutorAvailability::Offline
    }

    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        Err("Local executor is offline".into())
    }

    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        panic!("executor management does not resolve agents")
    }

    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        panic!("executor management does not resolve projects")
    }

    async fn discover_api_provider_models(
        &self,
        _: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        panic!("executor management does not discover models")
    }

    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        panic!("executor management does not use Files")
    }

    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        panic!("executor management does not use Git")
    }

    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        panic!("executor management does not use GitHub")
    }

    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        panic!("executor management does not use terminals")
    }
    async fn get_browser_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::browser::ExecutionBrowserService>> {
        Err("unexpected browser service request".into())
    }

    fn on_availability_changed(&self, _: Rc<dyn Fn(ExecutorAvailability)>) -> Box<dyn Fn()> {
        Box::new(|| {})
    }

    async fn dispose(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

struct Fixture {
    root: tempfile::TempDir,
    manager: Rc<ExecutorManager>,
}

impl Fixture {
    async fn open() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let manager = ExecutorManager::start_with_test_local(
            ExecutorManagerOptions {
                config,
                remote_factory: Rc::new(RemoteExecutorClientFactory),
                resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
                logger: Rc::new(create_logger("executor-public-url-test")),
            },
            Rc::new(OfflineLocal),
        )
        .await
        .unwrap();
        Self { root, manager }
    }

    async fn create(
        &self,
        public: Option<&str>,
        origin: &str,
        ctx: HttpRouteContext,
        body: Value,
    ) -> (StatusCode, Value) {
        let routes = ExecutorManagementRoutes::new(
            self.manager.clone(),
            public.map(str::to_owned),
            String::new(),
        );
        let url = Url::parse(&format!("{origin}{ROUTE}")).unwrap();
        let reply = routes
            .handle(ExecutorManagementOperation::Create, body, &url, None, ctx)
            .await
            .unwrap();
        assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
        (
            reply.status(),
            garcon_js::json::from_slice(reply.body().as_deref().unwrap()).unwrap(),
        )
    }

    async fn reveal(
        &self,
        id: &str,
        public: Option<&str>,
        origin: &str,
        ctx: HttpRouteContext,
    ) -> (StatusCode, Value) {
        let routes = create_executor_connection_routes(
            &self.manager.config,
            public.map(str::to_owned),
            String::new(),
        );
        let url = Url::parse(&format!("{origin}{ROUTE}/{id}/connection")).unwrap();
        let request = Request::builder()
            .uri(url.as_str())
            .body(RequestBody::buffered(
                Default::default(),
                Default::default(),
            ))
            .unwrap();
        let reply = invoke_raw_route(
            &routes["/api/v1/executors/:executorId/connection"][&Method::GET],
            request,
            url,
            ctx,
        )
        .await
        .unwrap();
        assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
        let RouteBody::Buffered(Some(bytes)) = reply.body() else {
            panic!("expected JSON");
        };
        (reply.status(), garcon_js::json::from_slice(bytes).unwrap())
    }

    async fn persisted(&self, id: &str) -> RemoteExecutorConnection {
        ExecutorConfigStore::open(self.root.path().to_str().unwrap())
            .await
            .unwrap()
            .require(id)
            .unwrap()
            .connection
    }

    async fn dispose(self) {
        self.manager.dispose().await.unwrap();
    }
}

fn input(label: &str) -> Value {
    json!({"label":label,"direction":"executor-connects"})
}

fn connection(body: &Value) -> &str {
    body["connectionUrl"].as_str().unwrap()
}

#[tokio::test]
async fn direct_onboarding_suggests_the_request_host_without_saving_it() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(
                    None,
                    "https://browser.test",
                    context(false),
                    input("Inherited"),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap();
            assert!(
                connection(&created)
                    .starts_with(&format!("wss://browser.test/executor/{id}#secret="))
            );
            let (status, reveal) = f
                .reveal(id, None, "https://another-browser.test", context(false))
                .await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                connection(&reveal)
                    .starts_with(&format!("wss://another-browser.test/executor/{id}#secret="))
            );
            assert!(matches!(
                f.persisted(id).await,
                RemoteExecutorConnection::ExecutorConnects {
                    advertised_url: None
                }
            ));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn executor_onboarding_and_connection_export_use_one_request_origin() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let manage = create_executor_management_routes(&f.manager, None, String::new());
            let reveal = create_executor_connection_routes(&f.manager.config, None, String::new());
            for (target, advertised) in [
                ("", "ws://header.local:8081"),
                ("https://target.local:8443", "wss://target.local:8443"),
            ] {
                let send = async |route: &Route, method: Method, path: String, body: String| {
                    let request = Request::builder()
                        .method(method)
                        .uri(format!("{target}{path}"))
                        .header(HOST, "header.local:8081")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(RequestBody::buffered(body.into(), Default::default()))
                        .unwrap();
                    let url = request_url(&request).unwrap();
                    let response = invoke_raw_route(route, request, url, context(false))
                        .await
                        .unwrap();
                    assert_eq!(response.status(), StatusCode::OK);
                    let RouteBody::Buffered(Some(body)) = response.body() else {
                        panic!("expected JSON");
                    };
                    garcon_js::json::from_slice::<Value>(body).unwrap()
                };
                let created = send(
                    &manage[ROUTE][&Method::POST],
                    Method::POST,
                    ROUTE.into(),
                    input(advertised).to_string(),
                )
                .await;
                let id = created["id"].as_str().unwrap();
                assert!(
                    connection(&created)
                        .starts_with(&format!("{advertised}/executor/{id}#secret="))
                );
                let exported = send(
                    &reveal["/api/v1/executors/:executorId/connection"][&Method::GET],
                    Method::GET,
                    format!("{ROUTE}/{id}/connection"),
                    String::new(),
                )
                .await;
                assert_eq!(connection(&exported), connection(&created));
            }
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn inherited_connection_urls_enforce_the_complete_url_limit_before_saving_and_on_reveal() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let base = "https://controller.test/";
            let example = executor_connection_url(
                executor_public_url(base, ORIGIN).unwrap().as_str(),
                &"A".repeat(43),
            )
            .unwrap();
            let maximum = format!("{base}{}/", "a".repeat(4096 - example.len() - 1));
            let oversized = format!("{}a/", maximum.trim_end_matches('/'));
            for forwarded in [false, true] {
                let (status, body) = f
                    .create(
                        Some(&oversized),
                        CONTROLLER,
                        context(forwarded),
                        input("Too long"),
                    )
                    .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(body["errorCode"], "VALIDATION_FAILED");
                assert!(body["error"].as_str().unwrap().contains("4096"));
                let disk = ExecutorConfigStore::open(f.root.path().to_str().unwrap())
                    .await
                    .unwrap();
                assert!(disk.list().is_empty());
            }
            let (status, made) = f
                .create(Some(&maximum), CONTROLLER, context(true), input("At limit"))
                .await;
            assert_eq!(status, StatusCode::OK, "{made}");
            let id = made["id"].as_str().unwrap();
            assert_eq!(connection(&made).len(), 4096);
            assert!(parse_executor_connection(&made).is_some());
            assert!(matches!(
                f.persisted(id).await,
                RemoteExecutorConnection::ExecutorConnects {
                    advertised_url: None
                }
            ));
            let (status, refusal) = f
                .reveal(id, Some(&oversized), CONTROLLER, context(true))
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
            assert_eq!(refusal["errorCode"], "VALIDATION_FAILED");
            assert!(refusal["error"].as_str().unwrap().contains("4096"));
            let (status, restored) = f
                .reveal(id, Some(&maximum), CONTROLLER, context(true))
                .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(connection(&restored), connection(&made));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_onboarding_rejects_missing_public_configuration_before_saving() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, refusal) = f
                .create(
                    None,
                    "https://forged-host.test",
                    context(true),
                    input("Missing address"),
                )
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(refusal["errorCode"], "VALIDATION_FAILED");
            assert!(
                refusal["error"]
                    .as_str()
                    .unwrap()
                    .contains("GARCON_PUBLIC_URL")
            );
            assert!(f.manager.config.list().is_empty());
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_reveal_rejects_inherited_addresses_rather_than_returning_a_synthetic_host() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let created = f
                .manager
                .create(input("Inherited"), None, None)
                .await
                .unwrap();
            let (status, refusal) = f.reveal(&created.id, None, CONTROLLER, context(true)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let text = refusal.to_string();
            assert!(text.contains("GARCON_PUBLIC_URL"));
            assert!(!text.contains("controller.invalid"));
            assert!(!text.contains(&created.secret));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_creation_and_reveal_inherit_public_configuration_without_persisting_a_copy() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let (status, created) = f
                .create(
                    Some("https://public.test/garcon"),
                    CONTROLLER,
                    context(true),
                    input("Inherited"),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap();
            assert!(
                connection(&created)
                    .starts_with(&format!("wss://public.test/garcon/executor/{id}#secret="))
            );
            let (status, reveal) = f
                .reveal(
                    id,
                    Some("https://replacement.test/path"),
                    CONTROLLER,
                    context(true),
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let secret = f.manager.config.require(id).unwrap().secret;
            assert_eq!(
                connection(&reveal),
                format!("wss://replacement.test/path/executor/{id}#secret={secret}")
            );
            assert!(matches!(
                f.persisted(id).await,
                RemoteExecutorConnection::ExecutorConnects {
                    advertised_url: None
                }
            ));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn forwarded_explicit_overrides_expand_once_and_take_precedence_over_the_public_base() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let mut body = input("Explicit");
            body["advertisedUrl"] = json!("wss://proxy.test/worker/{executorId}?route=synthetic");
            let (status, created) = f.create(None, CONTROLLER, context(true), body).await;
            assert_eq!(status, StatusCode::OK);
            let id = created["id"].as_str().unwrap();
            let address = format!("wss://proxy.test/worker/{id}?route=synthetic");
            let (status, reveal) = f
                .reveal(id, Some("https://unused.test"), CONTROLLER, context(true))
                .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(connection(&reveal), connection(&created));
            assert!(connection(&created).starts_with(&format!("{address}#secret=")));
            let RemoteExecutorConnection::ExecutorConnects { advertised_url } =
                f.persisted(id).await
            else {
                panic!("expected executor-connects");
            };
            assert_eq!(advertised_url.as_deref(), Some(address.as_str()));
            f.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn public_url_resolution_preserves_the_cli_admission_fence_before_creation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open().await;
            let ctx =
                HttpRouteContext::delegated(ORIGIN.into(), ([127, 0, 0, 1], 0).into(), || {
                    Err(DomainError::new(
                        ErrorCode::CLI_ACCESS_DENIED,
                        "Synthetic revoked grant",
                        403,
                        false,
                    ))
                });
            let (status, refusal) = f
                .create(
                    Some("https://public.test"),
                    CONTROLLER,
                    ctx,
                    input("Revoked"),
                )
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(refusal["errorCode"], "CLI_ACCESS_DENIED");
            assert!(f.manager.config.list().is_empty());
            f.dispose().await;
        })
        .await;
}
