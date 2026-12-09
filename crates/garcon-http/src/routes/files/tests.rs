use std::{cell::Cell, time::Duration};

use bytes::Bytes;
use garcon_base::log::create_logger;
use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::{
    api_providers::ApiProviderModelDiscoveryResponse, chat_id::parse_chat_id,
    executors::LOCAL_EXECUTOR_ID, preambles::ChatPreambleSelection,
};
use garcon_interface::{
    abort_signal::AbortSignal,
    execution_runtime::{
        ApiProviderDiscoveryRequest, ExecutionProjectInspectResponse, ExecutionProjectService,
        ExecutionRuntimeApi, ExecutorAvailability, ExecutorInfo, ExecutorServices,
        ResolveFileMentionsRequest, TicketProjectDefaultRequest,
    },
    git::{ExecutionGhService, ExecutionGitService},
    integration::AgentIntegration,
    terminals::ExecutionTerminalService,
};
use garcon_remote_client::{
    executor_manager::ExecutorManagerOptions, remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use http::Request;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};

use crate::{
    file_response::buffered_body,
    http_route::invoke_raw_route,
    http_route_types::{HttpRouteContext, RouteBody},
    listener::{Listener, RequestBody},
};

use super::*;

const CHAT: &str = "1000000000000001";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
const EDIT: &str = r#"{"content":"must not write","expectedRevision":"v1:synthetic","conflictResolution":"overwrite"}"#;

#[test]
fn maps_a_requested_directory_read_failure_instead_of_returning_an_empty_tree() {
    let response = tree_error(
        DomainError::new(
            ErrorCode::FILE_PERMISSION_DENIED,
            "Permission denied",
            403,
            false,
        )
        .into(),
    )
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
    assert_eq!(body["errorCode"], "FILE_TREE_PERMISSION_DENIED");
    assert!(body.get("entries").is_none());
}

#[derive(Default)]
struct Probe {
    inspections: Cell<usize>,
    request_signal: Cell<Option<CancellationToken>>,
}

#[async_trait::async_trait(?Send)]
impl ExecutionProjectService for Probe {
    async fn inspect(
        &self,
        request: ExecutionProjectInspectRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<ExecutionProjectInspectResponse> {
        assert_eq!(request.project_path, "/project");
        assert_eq!(request.include_git_repository, None);
        let options = options.unwrap();
        assert!(options.timeout_ms.is_none());
        let signal = options.signal.unwrap();
        let original = self.request_signal.take().expect("unexpected inspection");
        assert!(!original.is_cancelled());
        self.inspections.set(self.inspections.get() + 1);
        signal.cancel();
        assert!(
            original.is_cancelled(),
            "inspection must receive the request token"
        );
        Err("Aborted inspection".into())
    }

    async fn ticket_project_default(
        &self,
        _: TicketProjectDefaultRequest,
        _: Option<ExecutorCallOptions<AbortSignal>>,
    ) -> ExecutorResult<garcon_contract::tickets::TicketProjectDefault> {
        panic!("unexpected ticket operation")
    }

    async fn resolve_file_mentions(
        &self,
        _: ResolveFileMentionsRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<String> {
        panic!("unexpected file mention operation")
    }
}

struct Local(Rc<Probe>);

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
            instance_id: "synthetic-files-runtime".into(),
            project_base_path: "/project".into(),
            integration_ids: Vec::new(),
            services: ExecutorServices {
                files: true,
                git: false,
                gh: false,
                terminals: false,
                directory_creation: false,
                network_proxy: false,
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
        panic!("file operation dispatched after cancellation or stale chat ownership")
    }

    async fn get_git_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGitService>> {
        panic!("unexpected Git lookup")
    }

    async fn get_gh_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionGhService>> {
        panic!("unexpected GH lookup")
    }

    async fn get_terminal_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn ExecutionTerminalService>> {
        panic!("unexpected terminal lookup")
    }

    async fn get_network_proxy_service(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Rc<dyn garcon_interface::network_proxy::ExecutionNetworkProxyService>> {
        Err("No fixture network proxy service".into())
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
    registry: Rc<ChatRegistry>,
    executors: Rc<ExecutorManager>,
    probe: Rc<Probe>,
}

impl Fixture {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let probe = Rc::new(Probe::default());
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let executors = ExecutorManager::start(ExecutorManagerOptions {
            config,
            local: Some(Rc::new(Local(probe.clone()))),
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
            logger: Rc::new(create_logger("file-routes-test")),
        })
        .await
        .unwrap();
        Self {
            root,
            registry,
            executors,
            probe,
        }
    }

    fn routes(&self) -> RouteMap<Route> {
        create_files_routes(self.registry.clone(), self.executors.clone())
    }
}

#[tokio::test]
async fn cancels_project_inspection_before_dispatching_file_operations() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::start().await;
            let routes = f.routes();
            for (endpoint, method) in [
                ("list", Method::GET),
                ("identity", Method::GET),
                ("revision", Method::GET),
                ("content", Method::GET),
                ("text", Method::GET),
                ("text", Method::PUT),
            ] {
                let path = format!("/api/v1/files/{endpoint}");
                let url = Url::parse(&format!(
                    "http://localhost{path}?projectPath=/project&path=example.txt"
                ))
                .unwrap();
                let signal = CancellationToken::new();
                let payload = if method == Method::PUT {
                    Bytes::from_static(EDIT.as_bytes())
                } else {
                    Bytes::new()
                };
                let request = Request::builder()
                    .method(method.clone())
                    .uri(url.as_str())
                    .header(CONTENT_TYPE, "application/json")
                    .body(RequestBody::buffered(payload, signal.clone()))
                    .unwrap();
                f.probe.request_signal.set(Some(signal.clone()));
                let reply = invoke_raw_route(
                    &routes[&path][&method],
                    request,
                    url,
                    HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
                )
                .await
                .unwrap();
                assert_eq!(reply.status().as_u16(), 499, "{method} {endpoint}");
                assert!(signal.is_cancelled());
            }
            assert_eq!(f.probe.inspections.get(), 6);
            f.executors.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn rejects_a_file_put_when_the_chat_moves_to_a_remote_executor_while_its_body_is_read() {
    LocalSet::new().run_until(async {
        let f = Fixture::start().await;
        let project = f.root.path().join("project");
        tokio::fs::create_dir(&project).await.unwrap();
        let file = project.join("example.txt");
        tokio::fs::write(&file, "unchanged").await.unwrap();
        let project = project.to_str().unwrap().to_owned();
        f.registry.add_chat(NewChatRegistryEntry::new(
            parse_chat_id(&json!(CHAT)).unwrap(), "direct-openai-compatible".into(),
            "synthetic-model".into(), project.clone(),
            ChatPreambleSelection { revision: 0, ordered_preamble_ids: Vec::new() },
        )).unwrap();
        let route = f.routes()["/api/v1/files/text"][&Method::PUT].clone();
        let path = format!("/api/v1/files/text?chatId={CHAT}&path=example.txt");
        let listener = Listener::bind("0.0.0.0", 0, 16 * 1024, 0).await.unwrap();
        let address = ([127,0,0,1], listener.local_addr().unwrap().port());
        let url = Url::parse(&format!("http://localhost{path}")).unwrap();
        let shutdown = CancellationToken::new();
        let running = tokio::task::spawn_local(listener.serve(move |request, peer| {
            let route = route.clone();
            let url = url.clone();
            async move {
                let reply = invoke_raw_route(&route, request, url, HttpRouteContext::new(None, peer)).await.unwrap();
                let (parts, RouteBody::Buffered(Some(body))) = reply.into_parts() else {
                    panic!("expected a buffered error");
                };
                Response::from_parts(parts, buffered_body(body))
            }
        }, shutdown.clone()));

        timeout(Duration::from_secs(5), async {
            let mut client = BufReader::new(TcpStream::connect(std::net::SocketAddr::from(address)).await.unwrap());
            client.write_all(format!(
                "PUT {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nExpect: 100-continue\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                EDIT.len(),
            ).as_bytes()).await.unwrap();
            // Hyper sends 100 Continue when the route reaches its first body read.
            let mut line = String::new();
            client.read_line(&mut line).await.unwrap();
            assert_eq!(line, "HTTP/1.1 100 Continue\r\n");
            line.clear();
            client.read_line(&mut line).await.unwrap();
            assert_eq!(line, "\r\n");
            f.registry.install_agent_ownership(CHAT, Some(REMOTE.into()), project, Default::default()).await.unwrap().unwrap();
            client.write_all(EDIT.as_bytes()).await.unwrap();
            let mut reply = String::new();
            client.read_to_string(&mut reply).await.unwrap();
            let (head, body) = reply.split_once("\r\n\r\n").unwrap();
            assert_eq!(head.split_ascii_whitespace().nth(1), Some("409"));
            assert_eq!(garcon_js::json::from_str::<Value>(body).unwrap()["errorCode"], "STALE_CHAT_OWNERSHIP");
        }).await.unwrap();
        assert_eq!(f.probe.inspections.get(), 0);
        assert_eq!(tokio::fs::read_to_string(file).await.unwrap(), "unchanged");
        shutdown.cancel();
        running.await.unwrap();
        f.executors.dispose().await.unwrap();
    }).await;
}
