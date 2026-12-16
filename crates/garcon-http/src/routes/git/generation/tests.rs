use std::{cell::RefCell, time::Duration};

use garcon_contract::{
    agents::AgentCatalogEntry, executors::LOCAL_EXECUTOR_ID, git_execution::GitExecutorScope,
};
use garcon_execution::{
    generation_config_source::{AgentAuthMap, AgentReadinessMap},
    types::ExecutionOperationResult,
};
use garcon_js::SystemClock;
use garcon_link::{
    link_handshake::LinkRole,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::{
    directory::AgentDirectory,
    executor_manager::ExecutorManagerOptions,
    executor_manager_ports::{CreateRemoteExecutor, RemoteExecutorFactory},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::{
    api_providers::{
        access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
        endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
    },
    executors::config_store::ExecutorConfigStore,
};
use http::Request;
use tokio::{sync::Notify, task::LocalSet, time::timeout};

use super::*;
use crate::{
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::RequestBody,
    test_bodies::FailingBody,
};

const COMMIT: &str = "/api/v1/git/generate-commit-message";
const NAME: &str = "/api/v1/git/generate-name";

mod commit_settings;
mod name;

pub(super) async fn failed_body_read_for_test() -> Box<dyn Error> {
    let f = Fixture::new(Rc::new(Discovery::default())).await;
    let mut failures = Vec::new();
    for path in [COMMIT, NAME] {
        let url = Url::parse(&format!("http://localhost{path}")).unwrap();
        let result = invoke_raw_route(
            &f.routes[path][&Method::POST],
            Request::post(url.as_str())
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(RequestBody::new(
                    FailingBody::new(std::io::Error::other("Stream aborted")),
                    Default::default(),
                ))
                .unwrap(),
            url,
            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
        )
        .await;
        let Err(failure) = result else {
            panic!("{path} swallowed a failed stream");
        };
        assert!(failure.is::<std::io::Error>());
        failures.push(failure);
    }
    f.executors.dispose().await.unwrap();
    assert_eq!(failures[0].to_string(), failures[1].to_string());
    failures.pop().unwrap()
}

#[derive(Default)]
struct Discovery {
    hold: bool,
    started: Notify,
    release: Notify,
    complete: Notify,
}

#[async_trait::async_trait(?Send)]
impl GenerationDiscoveryAgents for Discovery {
    async fn get_agent_auth_status_map(&self) -> ExecutionOperationResult<AgentAuthMap> {
        assert!(self.hold, "invalid input must not reach discovery");
        self.started.notify_one();
        self.release.notified().await;
        Ok(Default::default())
    }
    async fn get_agent_readiness_map(
        &self,
        _: &AgentAuthMap,
    ) -> ExecutionOperationResult<AgentReadinessMap> {
        self.complete.notify_one();
        Ok(Default::default())
    }
    async fn get_agent_catalog_entries(&self) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
        assert!(self.hold, "invalid input must not reach catalog discovery");
        self.release.notified().await;
        Ok(Vec::new())
    }
}

struct Fixture {
    _workspace: tempfile::TempDir,
    executors: Rc<ExecutorManager>,
    routes: RouteMap<Route>,
}

impl Fixture {
    async fn new(discovery: Rc<dyn GenerationDiscoveryAgents>) -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().to_str().unwrap();
        let factory = Rc::new(RemoteExecutorClientFactory);
        let logger = Rc::new(create_logger("generation-test"));
        let mut options = WebSocketLinkOptions::new(
            LinkRole::Controller,
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAQ".into(),
        );
        options.executor_id = Some(LOCAL_EXECUTOR_ID.into());
        let local = factory
            .create(CreateRemoteExecutor {
                executor_id: LOCAL_EXECUTOR_ID.into(),
                link: WebSocketLink::new(options).unwrap(),
                bind_reverse_requests: Rc::new(|_| {}),
                report_setup_error: Rc::new(|_| {}),
                previous_inventory: None,
                logger: logger.clone(),
            })
            .unwrap();
        let executors = ExecutorManager::start_with_test_local(
            ExecutorManagerOptions {
                config: ExecutorConfigStore::open(root).await.unwrap(),
                remote_factory: factory,
                resolve_credential: Rc::new(|_, _, _| {
                    Box::pin(async { panic!("unexpected credentials") })
                }),
                logger,
            },
            local,
        )
        .await
        .unwrap();
        let settings = SettingsStore::open(root, Default::default()).await.unwrap();
        ApiProviderAssignmentStore::initialize_fresh_workspace(workspace.path())
            .await
            .unwrap();
        let access = ApiProviderAccess::new(
            ApiProviderStore::open(root, Rc::new(SystemClock))
                .await
                .unwrap(),
            ApiProviderAssignmentStore::open(root).await.unwrap(),
            Rc::new(|id| id == LOCAL_EXECUTOR_ID),
        );
        let routes = create_git_generation_routes(Rc::new(GitGenerationRoutes {
            executors: executors.clone(),
            settings,
            discovery,
            query: Rc::new(SingleQueryService {
                directory: Rc::new(AgentDirectory::new(executors.clone())),
                endpoints: Rc::new(ApiProviderEndpointResolver::new(
                    access,
                    Rc::new(|_, _| panic!("unexpected endpoint resolution")),
                )),
            }),
        }));
        Self {
            _workspace: workspace,
            executors,
            routes,
        }
    }

    async fn post(
        &self,
        path: &str,
        payload: Value,
        signal: CancellationToken,
    ) -> (StatusCode, Value) {
        post_route(&self.routes[path][&Method::POST], path, payload, signal).await
    }
}

async fn post_route(
    route: &Route,
    path: &str,
    payload: Value,
    signal: CancellationToken,
) -> (StatusCode, Value) {
    let (status, _, body) = post_raw(route, path, payload, signal).await;
    (status, garcon_js::json::from_slice(&body).unwrap())
}

async fn post_raw(
    route: &Route,
    path: &str,
    payload: Value,
    signal: CancellationToken,
) -> (StatusCode, http::HeaderMap, Vec<u8>) {
    let url = Url::parse(&format!("http://localhost{path}")).unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(payload.to_string().into_bytes().into()),
            signal,
        ))
        .unwrap();
    let response = invoke_raw_route(
        route,
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
    .unwrap();
    let RouteBody::Buffered(Some(body)) = response.body() else {
        panic!("expected a JSON response");
    };
    (response.status(), response.headers().clone(), body.to_vec())
}

#[tokio::test]
async fn rejects_an_invalid_explicit_effort() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::new(Rc::new(Discovery::default())).await;
            let (status, body) = fixture.post(COMMIT, json!({
            "project": "/synthetic/repo", "files": ["src/a.rs"], "thinkingMode": "extreme",
        }), CancellationToken::new()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            fixture.executors.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn body_routed_git_operations_reject_url_targets_before_resolving_any_executor_or_generator()
{
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(Rc::new(Discovery::default())).await;
            let git = super::super::create_git_routes_with(async |_, _, _| {
                panic!("unexpected Git dispatch")
            });
            for (path, methods) in git.iter().chain(f.routes.iter()) {
                let Some(route) = methods.get(&Method::POST) else {
                    continue;
                };
                let target = format!("{path}?executorId=00000000-0000-4000-8000-000000000001");
                let (status, body) = post_route(
                    route,
                    &target,
                    json!({"project":"/project","message":"synthetic commit","files":["file.txt"]}),
                    CancellationToken::new(),
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
                assert_eq!(body["errorCode"], "GIT_INVALID_INPUT", "{path}");
                assert_eq!(
                    body["error"], "Git body-routed requests do not accept query parameters",
                    "{path}"
                );
            }
            f.executors.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn stops_automatic_configuration_discovery_when_the_request_is_cancelled() {
    LocalSet::new()
        .run_until(async {
            let discovery = Rc::new(Discovery {
                hold: true,
                ..Default::default()
            });
            let fixture = Fixture::new(discovery.clone()).await;
            timeout(Duration::from_secs(2), async {
                let signal = CancellationToken::new();
                let request = fixture.post(
                    COMMIT,
                    json!({
                        "project": "/synthetic/repo", "files": ["src/a.rs"],
                    }),
                    signal.clone(),
                );
                let cancel = async {
                    discovery.started.notified().await;
                    signal.cancel();
                };
                let ((status, body), ()) = tokio::join!(request, cancel);
                assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
                assert_eq!(body["errorCode"], "INTERNAL_ERROR");
                discovery.release.notify_waiters();
                discovery.complete.notified().await;
            })
            .await
            .unwrap();
            fixture.executors.dispose().await.unwrap();
        })
        .await;
}

#[test]
fn commit_generation_requires_nonempty_paths_without_trimming() {
    for input in [
        json!(["repo", ["file"]]),
        json!({"project":"","files":["path"]}),
        json!({"project":"repo","files":[]}),
        json!({"project":"repo","files":["path",""]}),
        json!({"project":"repo","files":[null]}),
    ] {
        assert!(commit_input(&input).is_err());
    }
    let input = commit_input(&json!({"project":" ", "files":[" a ", " a "]}))
        .ok()
        .unwrap();
    assert_eq!(input.project, " ");
    assert_eq!(input.files, [" a ", " a "]);
}
