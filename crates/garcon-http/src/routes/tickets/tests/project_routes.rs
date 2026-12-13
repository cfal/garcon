use std::cell::RefCell;

use garcon_base::log::create_logger;
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse,
    executors::LOCAL_EXECUTOR_ID,
    ticket_records::parse_ticket_write_result,
    ticket_responses::{
        parse_ticket_bootstrap, parse_ticket_comments_page, parse_ticket_detail,
        parse_ticket_history_page, parse_ticket_page, parse_ticket_project_default,
    },
    tickets::{TicketCounts, TicketFacets, TicketProjectDefault, TicketProjectKind, TicketStatus},
};
use garcon_interface::{
    abort_signal::AbortSignal,
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectRequest,
        ExecutionProjectInspectResponse, ExecutionProjectService, ExecutionRuntimeApi,
        ExecutorAvailability, ExecutorInfo, ExecutorServices, ResolveFileMentionsRequest,
        TicketProjectDefaultRequest,
    },
    files::ExecutionFilesService,
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    resources::{ExecutorCallOptions, ExecutorResult},
    terminals::ExecutionTerminalService,
};
use garcon_remote_client::{
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;

use crate::{
    compose_routes::compose_routes, routes::ticket_projects::create_ticket_project_routes,
};

use super::*;

const PROJECT: &str = "/api/v1/tickets/project-default";
const ROOT: &str = "/api/v1/tickets";

#[derive(Default)]
struct ProjectProbe {
    lookups: Cell<usize>,
    directories: RefCell<Vec<String>>,
}

#[async_trait::async_trait(?Send)]
impl ExecutionProjectService for ProjectProbe {
    async fn ticket_project_default(
        &self,
        request: TicketProjectDefaultRequest,
        options: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<TicketProjectDefault> {
        assert!(!options.unwrap().signal.unwrap().aborted());
        self.directories.borrow_mut().push(request.project_path);
        Ok(TicketProjectDefault {
            project: "/synthetic/shared".into(),
            kind: TicketProjectKind::Repository,
        })
    }

    async fn inspect(
        &self,
        _: ExecutionProjectInspectRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        panic!("the route must use the ticket-project service");
    }

    async fn resolve_file_mentions(
        &self,
        _: ResolveFileMentionsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        panic!("the route must not resolve file mentions");
    }
}

struct Local(Rc<ProjectProbe>);

#[async_trait::async_trait(?Send)]
impl ExecutionRuntimeApi for Local {
    fn id(&self) -> &str {
        LOCAL_EXECUTOR_ID
    }
    fn availability(&self) -> ExecutorAvailability {
        ExecutorAvailability::Ready
    }
    async fn get_info(&self, _: Option<ExecutorCallOptions>) -> ExecutorResult<ExecutorInfo> {
        Ok(ExecutorInfo {
            executor_id: self.id().into(),
            instance_id: "synthetic-ticket-runtime".into(),
            project_base_path: "/synthetic".into(),
            integration_ids: Vec::new(),
            services: ExecutorServices {
                files: false,
                git: false,
                gh: false,
                terminals: false,
                directory_creation: false,
                browser: false,
            },
        })
    }
    async fn get_agent_integration(
        &self,
        _: &str,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        panic!("unexpected agent lookup")
    }
    async fn get_project_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionProjectService>> {
        self.0.lookups.set(self.0.lookups.get() + 1);
        Ok(self.0.clone())
    }
    async fn discover_api_provider_models(
        &self,
        _: ApiProviderDiscoveryRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ApiProviderModelDiscoveryResponse> {
        panic!("unexpected model discovery")
    }
    async fn get_files_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        panic!("unexpected Files service")
    }
    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        panic!("unexpected Git service")
    }
    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        panic!("unexpected GH service")
    }
    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        panic!("unexpected terminal service")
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
    probe: Rc<ProjectProbe>,
}

impl Fixture {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let probe = Rc::new(ProjectProbe::default());
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let manager = ExecutorManager::start_with_test_local(
            ExecutorManagerOptions {
                config,
                remote_factory: Rc::new(RemoteExecutorClientFactory),
                resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
                logger: Rc::new(create_logger("ticket-project-test")),
            },
            Rc::new(Local(probe.clone())),
        )
        .await
        .unwrap();
        Self {
            root,
            manager,
            probe,
        }
    }

    fn project_routes(&self) -> RouteMap<Route> {
        create_ticket_project_routes(self.manager.clone())
    }
}

#[tokio::test]
async fn rejects_invalid_and_unavailable_targets_without_probing_local() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let routes = f.project_routes();
            for (executor, expected_status, code) in [
                (
                    "invalid",
                    StatusCode::BAD_REQUEST,
                    "TICKET_VALIDATION_FAILED",
                ),
                (
                    "33333333-3333-4333-8333-333333333333",
                    StatusCode::SERVICE_UNAVAILABLE,
                    "TICKET_PROJECT_UNAVAILABLE",
                ),
            ] {
                let (status, body) = call(
                    &routes[PROJECT][&Method::POST],
                    Method::POST,
                    PROJECT,
                    json!({"directory":"/project","executorId":executor})
                        .to_string()
                        .into(),
                    Some(ServerPrincipal::Local),
                    None,
                )
                .await;
                assert_eq!(status, expected_status);
                assert_eq!(
                    garcon_js::json::from_slice::<Value>(&body).unwrap()["errorCode"],
                    code,
                );
            }
            assert_eq!(f.probe.lookups.get(), 0);
            assert!(f.probe.directories.borrow().is_empty());
            f.manager.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn refuses_project_default_bodies_that_do_not_fit_before_probing() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let routes = f.project_routes();
            for body in [
                Value::Null,
                json!(["/project"]),
                json!({}),
                json!({"directory":7}),
                json!({"directory":"/project","executorId":7}),
                json!({"directory":"/project","extra":true}),
            ] {
                let (status, reply) = call(
                    &routes[PROJECT][&Method::POST],
                    Method::POST,
                    PROJECT,
                    body.to_string().into(),
                    Some(ServerPrincipal::Local),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(
                    garcon_js::json::from_slice::<Value>(&reply).unwrap()["errorCode"],
                    "TICKET_VALIDATION_FAILED",
                    "{body}"
                );
            }
            assert!(f.probe.directories.borrow().is_empty());
            f.manager.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn authenticates_project_default_before_accessing_request_bodies() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let routes = f.project_routes();
            let (status, body) = call(
                &routes[PROJECT][&Method::POST],
                Method::POST,
                PROJECT,
                Bytes::from_static(b"\xff"),
                None,
                Some(usize::MAX),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(
                garcon_js::json::from_slice::<Value>(&body).unwrap()["errorCode"],
                "TICKET_UNAUTHORIZED"
            );
            assert_eq!(f.probe.lookups.get(), 0);
            f.manager.dispose().await.unwrap();
        })
        .await;
}

async fn get(routes: &RouteMap<Route>, path: &str) -> Value {
    let route = path.split_once('?').map_or(path, |(path, _)| path);
    let (status, body) = call(
        &routes[route][&Method::GET],
        Method::GET,
        path,
        Bytes::new(),
        Some(ServerPrincipal::Local),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{path}: {}",
        String::from_utf8_lossy(&body)
    );
    garcon_js::json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn round_trips_typed_reads_and_principal_attributed_creation_without_probing_an_explicit_project()
 {
    LocalSet::new().run_until(async {
        let f = Fixture::start().await;
        let runtime = runtime(f.root.path()).await;
        let routes = compose_routes([&create_ticket_routes(&runtime), &f.project_routes()]).unwrap();
        let bootstrap = parse_ticket_bootstrap(&get(&routes, &format!("{ROOT}/bootstrap")).await).unwrap();
        assert_eq!(bootstrap.version.store_id, runtime.service().unwrap().store_id());
        let (status, body) = mutate(&routes, &bootstrap.version.store_id, 1, json!({
            "action":"create","input":{"title":"Synthetic title","project":"Arbitrary <project>"}
        })).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let created = parse_ticket_write_result(&body).unwrap();
        assert_eq!(body["ticket"]["createdBy"], json!({"kind":"user","username":"local","principalMode":"local","declaredChatId":null}));
        let ticket = created.ticket;
        let (status, body) = mutate(&routes, &bootstrap.version.store_id, 2, json!({
            "action":"comment","ticketId":ticket.id,"body":"Synthetic comment",
        })).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let detail = get(&routes, &format!("{ROOT}/detail?ticketId={}", ticket.id)).await;
        assert!(parse_ticket_detail(&detail).unwrap().comments.items[0].can_edit);
        assert_eq!(parse_ticket_page(&get(&routes, ROOT).await).unwrap().items[0].comment_count, 1);
        assert_eq!(serde_json::from_value::<TicketCounts>(get(&routes, &format!("{ROOT}/counts")).await).unwrap().counts[&TicketStatus::Open], 1);
        assert_eq!(serde_json::from_value::<TicketFacets>(get(&routes, &format!("{ROOT}/facets?field=project&prefix=Arbitrary")).await).unwrap().values, ["Arbitrary <project>"]);
        let comments = get(&routes, &format!("{ROOT}/comments?ticketId={}", ticket.id)).await;
        assert_eq!(parse_ticket_comments_page(&comments).unwrap().items.len(), 1);
        let history = get(&routes, &format!("{ROOT}/history?ticketId={}", ticket.id)).await;
        assert_eq!(parse_ticket_history_page(&history).unwrap().items.len(), 2);
        assert_eq!(f.probe.lookups.get(), 0);
        assert!(f.probe.directories.borrow().is_empty());

        let (status, project) = call(
            &routes[PROJECT][&Method::POST], Method::POST, PROJECT,
            json!({"directory":"/synthetic/worktree"}).to_string().into(),
            Some(ServerPrincipal::Local), None,
        ).await;
        assert_eq!(status, StatusCode::OK);
        let project = parse_ticket_project_default(&garcon_js::json::from_slice(&project).unwrap()).unwrap();
        assert_eq!(project.kind, TicketProjectKind::Repository);
        assert_eq!(project.project, "/synthetic/shared");
        assert_eq!(f.probe.lookups.get(), 1);
        assert_eq!(f.probe.directories.borrow().as_slice(), ["/synthetic/worktree"]);
        f.manager.dispose().await.unwrap();
    }).await;
}
