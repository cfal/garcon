use std::{
    cell::{Cell, RefCell},
    io,
    net::SocketAddr,
    rc::Rc,
};

use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, future::LocalBoxFuture, stream};
use garcon_base::{event_loop_stalls::ActivityTracker, log::Logger};
use garcon_contract::{
    error_codes::ErrorCode,
    executor_connection_url::executor_connection_url,
    executors::{AgentExecutionTarget, ExecutorSnapshotAvailability},
};
use garcon_executor::testing::WorkerFixture;
use garcon_http::{file_response::buffered_body, listener::Listener};
use garcon_interface::{
    domain_error::as_domain_error,
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution_runtime::ExecutorAvailability,
    host::AgentResolvedCredential,
    resources::ExecutorResult,
};
use garcon_js::json::Opaque;
use garcon_link::{
    cli_protocol::CliHttpRequest,
    link_handshake::LinkRole,
    noise_ws::{
        NoiseClientOptions, NoiseConnection, NoiseMessage, NoiseServer, NoiseServerOptions,
        connect_noise_web_socket, create_noise_server,
    },
    rpc::{ExecutorRpc, RpcHandler, RpcResult},
    rpc_lane::RpcLane,
    rpc_protocol::{ExecutorRpcRequest, RpcMethod},
    websocket_link::{EXECUTOR_NOISE_CONTEXT, WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::{
    directory::ExecutionIntegrationDirectory,
    executor_manager::{
        DeniedExecutorCredentials, ExecutorCredentialAuthority, ExecutorManager,
        ExecutorManagerOptions,
    },
    executor_manager_ports::{CreateRemoteExecutor, ManagedRemoteExecutor, RemoteExecutorFactory},
    remote_client::{
        RemoteExecutorClientFactory,
        cli_dispatcher::{
            CliRouteResponse, ControllerCliDispatcher, ControllerCliRoutes, DelegatedCliContext,
        },
    },
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use http_body_util::Full;
use hyper::{Request, Response, StatusCode, client::conn::http1, upgrade::Upgraded};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tempfile::TempDir;
use tokio::{
    io::AsyncReadExt,
    net::TcpStream,
    sync::{Notify, mpsc},
    task::{JoinHandle, LocalSet},
};
use tokio_util::sync::CancellationToken;

use crate::{
    remote_fault_test,
    support::remote_faults::{AGENT, Provider, mark},
};

const FIRST: &str = "11111111-1111-4111-8111-111111111111";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";
const FIRST_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const SECOND_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE";
const ROTATED_KEY: &str = "AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI";

#[derive(Default)]
struct Warnings(RefCell<Vec<String>>);

impl Logger for Warnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        self.0.borrow_mut().push(message.into());
    }
    fn error(&self, message: &str) {
        eprintln!("{message}");
    }
}

struct SharedListener {
    root: TempDir,
    manager: Rc<ExecutorManager>,
    noise: Rc<NoiseServer>,
    address: SocketAddr,
    stop: CancellationToken,
    serving: JoinHandle<()>,
    warnings: Rc<Warnings>,
}

impl SharedListener {
    async fn start(connections: usize, pending: usize) -> Self {
        Self::start_with(
            connections,
            pending,
            Rc::new(RemoteExecutorClientFactory),
            Rc::new(DeniedExecutorCredentials),
        )
        .await
    }

    async fn start_with(
        connections: usize,
        pending: usize,
        remote_factory: Rc<dyn RemoteExecutorFactory>,
        credentials: Rc<dyn ExecutorCredentialAuthority>,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let config = json!({"version":1,"executors":[
            {"id":FIRST,"label":"First","enabled":true,"noTls":true,"secret":FIRST_KEY,
             "connection":{"kind":"executor-connects","advertisedUrl":null}},
            {"id":SECOND,"label":"Second","enabled":true,"noTls":true,"secret":SECOND_KEY,
             "connection":{"kind":"executor-connects","advertisedUrl":null}},
        ]});
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        serde_json::to_writer(
            options.open(root.path().join("executors.json")).unwrap(),
            &config,
        )
        .unwrap();
        let warnings = Rc::new(Warnings::default());
        let manager = ExecutorManager::start_without_local(ExecutorManagerOptions {
            config: ExecutorConfigStore::open(dir).await.unwrap(),
            remote_factory,
            credentials,
            logger: warnings.clone(),
        })
        .await
        .unwrap();
        let noise = Rc::new(
            create_noise_server(NoiseServerOptions {
                max_connections: Some(connections),
                max_pending_handshakes: Some(pending),
            })
            .unwrap(),
        );
        let listener = Listener::bind("0.0.0.0", 0, 1024, std::time::Duration::from_secs(120))
            .await
            .unwrap();
        let address = SocketAddr::from(([127, 0, 0, 1], listener.local_addr().unwrap().port()));
        let stop = CancellationToken::new();
        let serving = tokio::task::spawn_local(listener.serve(
            {
                let manager = manager.clone();
                let noise = noise.clone();
                move |request, _| {
                    let link = request
                        .uri()
                        .path()
                        .strip_prefix("/executor/")
                        .and_then(|id| manager.inbound_link(id));
                    let noise = noise.clone();
                    async move {
                        let reply = match link {
                            Some(link) => link.upgrade_http(request, &noise),
                            None => Response::builder()
                                .status(StatusCode::NOT_FOUND)
                                .body(())
                                .unwrap(),
                        };
                        reply.map(|()| buffered_body(Bytes::new()))
                    }
                }
            },
            stop.clone(),
        ));
        Self {
            root,
            manager,
            noise,
            address,
            stop,
            serving,
            warnings,
        }
    }

    fn url(&self, id: &str) -> String {
        format!("ws://{}/executor/{id}", self.address)
    }

    async fn upgrade(&self, id: &str) -> Result<TokioIo<Upgraded>, StatusCode> {
        let socket = TcpStream::connect(self.address).await.unwrap();
        let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await.unwrap();
        let driver = tokio::task::spawn_local(connection.with_upgrades());
        let mut reply = client
            .send_request(
                Request::get(format!("/executor/{id}"))
                    .header("Host", self.address.to_string())
                    .header("Connection", "Upgrade")
                    .header("Upgrade", "websocket")
                    .header("Sec-WebSocket-Version", "13")
                    .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let result = if reply.status() == StatusCode::SWITCHING_PROTOCOLS {
            Ok(TokioIo::new(hyper::upgrade::on(&mut reply).await.unwrap()))
        } else {
            Err(reply.status())
        };
        drop((reply, client));
        driver.await.unwrap().unwrap();
        result
    }

    fn connect_noise(&self, id: &str, key: u8) -> Rc<NoiseConnection> {
        connect_noise_web_socket(
            &self.url(id),
            NoiseClientOptions {
                psk: vec![key; 32],
                context: EXECUTOR_NOISE_CONTEXT.into(),
                limits: None,
                on_message: Rc::new(|_, _| Ok(())),
                on_open: None,
                on_error: None,
                on_close: None,
                tls: None,
                signal: None,
                allow_unverified_tls: false,
            },
        )
        .unwrap()
    }

    async fn worker(&self, id: &str, key: &str) -> (WorkerFixture, Rc<WebSocketLink>) {
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, key.into());
        options.no_tls = true;
        let link = WebSocketLink::new(options).unwrap();
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        let worker = WorkerFixture::start(
            link.clone(),
            id,
            self.root.path().to_str().unwrap(),
            Vec::new().into(),
            AGENT,
            Default::default(),
            |host| Rc::new(Provider::new(host)).integration(),
        )
        .unwrap();
        let ready = Rc::new(Notify::new());
        let _notification = self.manager.on_availability_changed(Rc::new({
            let ready = ready.clone();
            let id = id.to_owned();
            move |executor, state| {
                if executor == id && state == ExecutorAvailability::Ready {
                    ready.notify_one();
                }
            }
        }));
        link.dial(&self.url(id)).unwrap();
        ready.notified().await;
        (worker, link)
    }

    async fn stop(self) {
        self.manager.dispose().await.unwrap();
        self.noise.close();
        self.stop.cancel();
        self.serving.await.unwrap();
    }
}

struct CaptureReverseHandler(mpsc::UnboundedSender<(Rc<ExecutorRpc>, RpcHandler)>);

impl RemoteExecutorFactory for CaptureReverseHandler {
    fn create(
        &self,
        mut options: CreateRemoteExecutor,
    ) -> ExecutorResult<Rc<dyn ManagedRemoteExecutor>> {
        let bind = options.bind_reverse_requests;
        let observed = self.0.clone();
        options.bind_reverse_requests = Rc::new(move |rpc| {
            bind(rpc.clone());
            rpc.wrap_test_handler(|handler| {
                observed.send((rpc.clone(), handler.clone())).unwrap();
                handler
            });
        });
        RemoteExecutorClientFactory.create(options)
    }
}

struct CountingCredentials {
    calls: Rc<Cell<usize>>,
    authorized: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl ExecutorCredentialAuthority for CountingCredentials {
    async fn resolve_integration(
        &self,
        executor_id: &str,
        _: &[garcon_contract::api_providers::ApiProtocol],
        reference: &garcon_contract::agent_execution::AgentCredentialReference,
        _: CancellationToken,
    ) -> garcon_interface::resources::ExecutorResult<
        garcon_stores::api_providers::access::CredentialRelease<AgentResolvedCredential>,
    > {
        assert_eq!(executor_id, FIRST);
        assert_eq!(reference.api_provider_id, "synthetic_provider");
        self.calls.update(|count| count + 1);
        let authorized = self.authorized.clone();
        Ok(garcon_stores::api_providers::access::CredentialRelease {
            value: AgentResolvedCredential {
                api_key: "synthetic".into(),
                headers: Default::default(),
            },
            current: Rc::new(move || authorized.get()),
        })
    }

    async fn resolve_saved_discovery(
        &self,
        _: &str,
        _: &garcon_contract::agent_execution::AgentCredentialReference,
        _: &garcon_interface::execution_runtime::ApiProviderDiscoveryTarget,
        _: CancellationToken,
    ) -> garcon_interface::resources::ExecutorResult<
        garcon_stores::api_providers::access::CredentialRelease<
            garcon_base::sensitive::SensitiveString,
        >,
    > {
        Err("unexpected discovery credential".into())
    }
}

remote_fault_test! {
async fn reverse_provider_reads_require_the_current_primary_endpoint() {
    LocalSet::new().run_until(async {
        let (capture, mut endpoints) = mpsc::unbounded_channel();
        let calls = Rc::new(Cell::new(0));
        let authorized = Rc::new(Cell::new(true));
        let f = SharedListener::start_with(8, 4, Rc::new(CaptureReverseHandler(capture)), Rc::new(CountingCredentials {
            calls: calls.clone(),
            authorized: authorized.clone(),
        })).await;
        let (worker, _) = f.worker(FIRST, FIRST_KEY).await;
        let link = f.manager.inbound_link(FIRST).unwrap();
        let (primary, primary_handler) = endpoints.recv().await.unwrap();
        assert!(Rc::ptr_eq(&primary.transport, &link.current().unwrap()));
        let (bulk, bulk_handler) = endpoints.recv().await.unwrap();
        assert_eq!(bulk.transport.lane, RpcLane::Bulk);
        assert_eq!(bulk.transport.primary_session_id, primary.transport.id);
        let resolve = |handler: &RpcHandler| handler(Rc::new(ExecutorRpcRequest {
            id: "synthetic".into(),
            seq: 1,
            integration_id: AGENT.into(),
            method: RpcMethod::CredentialsResolve,
            request: Opaque::from_value(json!({"reference":{
                "kind":"api-provider-endpoint", "apiProviderId":"synthetic_provider", "endpointId":"synthetic_endpoint", "revision":1,
            }})),
        }), CancellationToken::new(), Rc::new(|_| {}), Rc::new(|_| {}));
        let guarded = |handler: &RpcHandler, guard: Rc<RefCell<Option<garcon_link::rpc::RpcReplyGuard>>>| handler(Rc::new(ExecutorRpcRequest {
            id: "guarded".into(),
            seq: 3,
            integration_id: AGENT.into(),
            method: RpcMethod::CredentialsResolve,
            request: Opaque::from_value(json!({"reference":{
                "kind":"api-provider-endpoint", "apiProviderId":"synthetic_provider", "endpointId":"synthetic_endpoint", "revision":1,
            }})),
        }), CancellationToken::new(), Rc::new(move |registered| { guard.replace(Some(registered)); }), Rc::new(|_| {}));
        let proxy =|handler: &RpcHandler| handler(Rc::new(ExecutorRpcRequest {
            id: "proxy".into(), seq: 2, integration_id: AGENT.into(),
            method: RpcMethod::AgentProxyResolve, request: Opaque::from_value(json!({})),
        }), CancellationToken::new(), Rc::new(|_| {}), Rc::new(|_| {}));
        let assert_denied = |error: garcon_link::message_session::SessionError| {
            let error = error.downcast_ref::<AgentCallError>().unwrap();
            assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
            assert_eq!(error.message, "Operation is not permitted on the controller");
        };
        assert_eq!(resolve(&primary_handler).await.unwrap().unwrap()["apiKey"], "synthetic");
        assert_denied(resolve(&bulk_handler).await.unwrap_err());
        assert_eq!(proxy(&primary_handler).await.unwrap().unwrap()["mode"], "inherit");
        assert_denied(proxy(&bulk_handler).await.unwrap_err());
        assert_eq!(calls.get(), 1);
        let guard = Rc::new(RefCell::new(None));
        assert_eq!(guarded(&primary_handler, guard.clone()).await.unwrap().unwrap()["apiKey"], "synthetic");
        let registered = guard.borrow_mut().take().unwrap();
        assert!(registered(0).is_ok());
        authorized.set(false);
        assert_denied(registered(0).unwrap_err());
        authorized.set(true);
        assert!(registered(0).is_ok());
        assert_eq!(calls.get(), 2);

        let ready = Rc::new(Notify::new());
        let _availability = f.manager.on_availability_changed(Rc::new({
            let ready = ready.clone();
            move |id, phase| if id == FIRST && phase == ExecutorAvailability::Ready { ready.notify_one(); }
        }));
        primary.transport.close(None);
        let (replacement, replacement_handler) = endpoints.recv().await.unwrap();
        ready.notified().await;
        assert_ne!(replacement.transport.id, primary.transport.id);
        assert!(Rc::ptr_eq(&replacement.transport, &link.current().unwrap()));
        assert_denied(resolve(&primary_handler).await.unwrap_err());
        assert_denied(proxy(&primary_handler).await.unwrap_err());
        assert_eq!(proxy(&replacement_handler).await.unwrap().unwrap()["mode"], "inherit");
        assert_denied(registered(0).unwrap_err());
        assert_eq!(resolve(&replacement_handler).await.unwrap().unwrap()["apiKey"], "synthetic");
        assert_eq!(calls.get(), 3);
        worker.dispose().await;
        f.stop().await;
    }).await;
}
}

const PREAMBLES: &str = "GET /api/v1/preambles";

#[derive(Default)]
struct HeldPreambles {
    entered: Notify,
    release: Notify,
}

#[async_trait(?Send)]
impl ControllerCliRoutes for HeldPreambles {
    async fn invoke(
        &self,
        request: CliHttpRequest,
        _: DelegatedCliContext,
    ) -> Option<CliRouteResponse> {
        assert_eq!(request.operation.as_str(), PREAMBLES);
        self.entered.notify_one();
        self.release.notified().await;
        Some(CliRouteResponse {
            status: 200,
            retry_after: None,
            body: Some(stream::iter([Ok(Bytes::from_static(b"{}"))]).boxed_local()),
        })
    }
}

type CapturedEndpoints = mpsc::UnboundedReceiver<(Rc<ExecutorRpc>, RpcHandler)>;

async fn granted_cli_listener() -> (
    SharedListener,
    WorkerFixture,
    Rc<HeldPreambles>,
    CapturedEndpoints,
) {
    let (capture, endpoints) = mpsc::unbounded_channel();
    let f = SharedListener::start_with(
        8,
        4,
        Rc::new(CaptureReverseHandler(capture)),
        Rc::new(DeniedExecutorCredentials),
    )
    .await;
    let (worker, _) = f.worker(FIRST, FIRST_KEY).await;
    f.manager
        .update(FIRST.into(), json!({"allowControllerCli": true}), None)
        .await
        .unwrap();
    let routes = Rc::new(HeldPreambles::default());
    f.manager
        .set_cli_dispatcher(Rc::new(ControllerCliDispatcher::new(
            routes.clone(),
            "controller".into(),
            None,
            Rc::new(|| false),
            Rc::new(ActivityTracker::default()),
        )));
    (f, worker, routes, endpoints)
}

fn cli_call(
    handler: &RpcHandler,
    method: RpcMethod,
    request: serde_json::Value,
) -> LocalBoxFuture<'static, RpcResult> {
    handler(
        Rc::new(ExecutorRpcRequest {
            id: "synthetic".into(),
            seq: 1,
            integration_id: String::new(),
            method,
            request: Opaque::from_value(request),
        }),
        CancellationToken::new(),
        Rc::new(|_| {}),
        Rc::new(|_| {}),
    )
}

fn describe(handler: &RpcHandler) -> LocalBoxFuture<'static, RpcResult> {
    cli_call(handler, RpcMethod::ControllerCliDescribe, json!(null))
}

fn read_preambles(handler: &RpcHandler) -> LocalBoxFuture<'static, RpcResult> {
    cli_call(
        handler,
        RpcMethod::ControllerCliRequest,
        json!({
            "expectedServerInstanceId": "controller",
            "http": {"operation": PREAMBLES, "query": [], "body": null},
        }),
    )
}

fn assert_cli_unavailable(result: RpcResult) {
    let error = result.unwrap_err();
    let error = as_domain_error(error.as_ref()).unwrap();
    assert_eq!(error.code, ErrorCode::CLI_CONTROLLER_UNAVAILABLE);
    assert_eq!(error.message, "Controller CLI connection is unavailable");
}

remote_fault_test! {
async fn controller_cli_refuses_a_bulk_lane_replaced_under_the_same_primary() {
    LocalSet::new().run_until(async {
        let (f, worker, routes, mut endpoints) = granted_cli_listener().await;
        let link = f.manager.inbound_link(FIRST).unwrap();
        let (primary, _) = endpoints.recv().await.unwrap();
        let (bulk, bulk_handler) = endpoints.recv().await.unwrap();
        assert_eq!(bulk.transport.lane, RpcLane::Bulk);
        assert!(Rc::ptr_eq(&bulk.transport, &link.bulk().unwrap()));
        describe(&bulk_handler).await.unwrap().unwrap();

        let held = tokio::task::spawn_local(read_preambles(&bulk_handler));
        routes.entered.notified().await;
        bulk.transport.close(None);
        let (replacement, replacement_handler) = endpoints.recv().await.unwrap();
        assert_eq!(replacement.transport.lane, RpcLane::Bulk);
        assert_ne!(replacement.transport.id, bulk.transport.id);
        assert_eq!(replacement.transport.primary_session_id, primary.transport.id);
        assert!(Rc::ptr_eq(&replacement.transport, &link.bulk().unwrap()));
        assert!(Rc::ptr_eq(&primary.transport, &link.current().unwrap()));
        assert!(f.manager.is_ready(FIRST));
        routes.release.notify_one();
        assert_cli_unavailable(held.await.unwrap());
        assert_cli_unavailable(describe(&bulk_handler).await);
        describe(&replacement_handler).await.unwrap().unwrap();
        worker.dispose().await;
        f.stop().await;
    }).await;
}
}

remote_fault_test! {
async fn controller_cli_refuses_a_bulk_lane_whose_primary_was_replaced() {
    LocalSet::new().run_until(async {
        let (f, worker, routes, mut endpoints) = granted_cli_listener().await;
        let link = f.manager.inbound_link(FIRST).unwrap();
        let (primary, _) = endpoints.recv().await.unwrap();
        let (bulk, bulk_handler) = endpoints.recv().await.unwrap();
        assert_eq!(bulk.transport.primary_session_id, primary.transport.id);
        describe(&bulk_handler).await.unwrap().unwrap();

        let held = tokio::task::spawn_local(read_preambles(&bulk_handler));
        routes.entered.notified().await;
        let ready = Rc::new(Notify::new());
        let _availability = f.manager.on_availability_changed(Rc::new({
            let ready = ready.clone();
            move |id, phase| if id == FIRST && phase == ExecutorAvailability::Ready { ready.notify_one(); }
        }));
        primary.transport.close(None);
        let (replacement, _) = endpoints.recv().await.unwrap();
        assert_eq!(replacement.transport.lane, RpcLane::Primary);
        assert_ne!(replacement.transport.id, primary.transport.id);
        ready.notified().await;
        let (replacement_bulk, replacement_bulk_handler) = endpoints.recv().await.unwrap();
        assert_eq!(replacement_bulk.transport.lane, RpcLane::Bulk);
        assert_eq!(replacement_bulk.transport.primary_session_id, replacement.transport.id);
        assert!(Rc::ptr_eq(&replacement.transport, &link.current().unwrap()));
        assert!(f.manager.is_ready(FIRST));
        routes.release.notify_one();
        assert_cli_unavailable(held.await.unwrap());
        assert_cli_unavailable(describe(&bulk_handler).await);
        describe(&replacement_bulk_handler).await.unwrap().unwrap();
        worker.dispose().await;
        f.stop().await;
    }).await;
}
}

remote_fault_test! {
async fn reverse_credentials_follow_the_current_assignment_in_both_dial_directions() {
    LocalSet::new().run_until(async {
        for controller_dials in [true, false] {
            tokio::time::timeout(
                std::time::Duration::from_secs(15),
                reverse_credential_policy(controller_dials),
            ).await.unwrap_or_else(|_| panic!("credential peer timed out (controller dials: {controller_dials})"));
        }
    }).await;
}
}

async fn reverse_credential_policy(controller_dials: bool) {
    use crate::support::remote_faults::Wire;
    use garcon_base::executor_secret::create_executor_secret;
    use garcon_contract::{
        agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind},
        api_providers::{ApiProtocol, ApiProviderCatalogEntry},
    };
    use garcon_controller::{
        config::{ConfigEnvironment, parse_server_config},
        server::Controller,
        workspace_version::open_workspace,
    };
    use garcon_executor::testing::WorkerFixtureRelayOptions;
    use garcon_interface::errors::executor_disconnect::as_agent_call_error;
    use garcon_interface::{
        errors::AgentIntegrationErrorCode as Code, host::AgentResolveCredentialRequest,
    };
    use serde_json::Value;
    use std::{collections::BTreeMap, path::Path};

    const KEY: &str = "synthetic-credential";
    const OTHER: &str = "claude";
    let root = TempDir::new().unwrap();
    let project = root.path().to_str().unwrap();
    let mut config = parse_server_config(
        &[
            "--port=0".into(),
            "--bind-address=0.0.0.0".into(),
            format!("--config-dir={project}/config"),
            format!("--workspace-dir={project}/workspace"),
        ],
        &ConfigEnvironment {
            variables: &BTreeMap::new(),
            server_root: project,
            process_home: project,
        },
    )
    .unwrap();
    config.auth_disabled = true;
    let workspace = Path::new(&config.workspace_dir);
    tokio::fs::create_dir_all(workspace).await.unwrap();
    open_workspace(workspace).await.unwrap();
    let store = ExecutorConfigStore::open(&config.workspace_dir)
        .await
        .unwrap();
    let wire = Wire::new();
    let link_for = |secret| {
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret);
        options.no_tls = true;
        wire.install(&mut options);
        WebSocketLink::new(options).unwrap()
    };
    let (remote, link) = if controller_dials {
        let secret = create_executor_secret().unwrap();
        let link = link_for(secret.clone());
        let address = link.listen(0, "0.0.0.0", None).await.unwrap();
        let url =
            executor_connection_url(&address.replace("0.0.0.0", "127.0.0.1"), &secret).unwrap();
        let remote = store.create(json!({
            "direction":"controller-connects", "label":"Credential peer", "connectionUrl":url, "noTls":true,
        }), None).await.unwrap();
        (remote, link)
    } else {
        let remote = store
            .create(
                json!({
                    "direction":"executor-connects", "label":"Credential peer", "noTls":true,
                }),
                None,
            )
            .await
            .unwrap();
        let link = link_for(remote.secret.clone());
        (remote, link)
    };
    wire.watch_link(&link);
    let mut descriptions = wire.hold("result", "executor.describe");
    let mut synthetic_start = wire.hold("error", "lifecycle.start");
    let mut credential_requests = wire.hold("request", "credentials.resolve");
    let mut reader = None;
    let mut proxy_reader = None;
    garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
    let worker = WorkerFixture::start(
        link.clone(),
        &remote.id,
        project,
        Vec::new().into(),
        AGENT,
        WorkerFixtureRelayOptions::default(),
        |host| {
            reader = Some(host.api_providers.clone());
            proxy_reader = Some(host.proxy.clone());
            let mut integration = Rc::new(Provider::new(host)).integration();
            integration.descriptor.supported_endpoint_protocols =
                vec![ApiProtocol::OpenAiCompatible];
            integration
        },
    )
    .unwrap();
    let reader = reader.unwrap();
    let controller = Controller::start_without_local(config).await.unwrap();
    let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
    if !controller_dials {
        link.dial(&format!("ws://{address}/executor/{}", remote.id))
            .unwrap();
    }
    descriptions.recv().await.unwrap().release_edited(|frame| {
        let value = &mut frame["value"];
        let mut other = value["integrations"][0].clone();
        other["descriptor"]["id"] = json!(OTHER);
        other["descriptor"]["supportedEndpointProtocols"] = json!([ApiProtocol::AnthropicMessages]);
        other["scope"]["integrationId"] = json!(OTHER);
        other["settings"]["defaults"]["ownerId"] = json!(OTHER);
        value["integrations"].as_array_mut().unwrap().push(other);
        value["info"]["integrationIds"]
            .as_array_mut()
            .unwrap()
            .push(json!(OTHER));
    });
    synthetic_start
        .recv()
        .await
        .unwrap()
        .release_edited(|body| {
            *body = json!({"type":"result", "id":body["id"], "value":null});
        });
    let request = async |verb: &str, path: &str, body: Value, status: StatusCode| {
        use http_body_util::BodyExt;
        let stream = TcpStream::connect(address).await.unwrap();
        let (mut conn, driver) = http1::handshake(TokioIo::new(stream)).await.unwrap();
        let driver = tokio::task::spawn_local(driver);
        let response = conn
            .send_request(
                Request::builder()
                    .method(verb)
                    .uri(path)
                    .header("Host", "localhost")
                    .header("Connection", "close")
                    .header("Content-Type", "application/json")
                    .body(Full::new(Bytes::from(body.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        driver.await.unwrap().unwrap();
        garcon_js::json::from_slice::<Value>(&body).unwrap()
    };
    loop {
        let snapshot = request("GET", "/api/v1/executors", Value::Null, StatusCode::OK).await;
        let executors = snapshot["executors"].as_array().unwrap();
        assert!(
            executors
                .iter()
                .any(|entry| entry["id"] == "local" && entry["availability"] == "offline")
        );
        if executors
            .iter()
            .any(|entry| entry["id"] == remote.id && entry["availability"] == "ready")
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    request(
        "PUT",
        &format!("/api/v1/agent-proxies?executorId={}", remote.id),
        json!({"agentId":OTHER,"expected":{"mode":"inherit"},"proxy":{"mode":"direct"}}),
        StatusCode::OK,
    )
    .await;
    let mut proxies = wire.hold("request", "agentProxy.resolve");
    let proxy_reader = proxy_reader.unwrap();
    let (policy, ()) = tokio::join!(proxy_reader.resolve(CancellationToken::new()), async {
        let frame = proxies.recv().await.unwrap();
        assert_eq!(frame.session.lane, RpcLane::Primary);
        frame.release_edited(|body| body["integrationId"] = json!(OTHER));
    });
    assert_eq!(
        policy.unwrap(),
        garcon_contract::provider_proxy::ProviderProxyPolicy::Direct
    );

    let created = request(
        "POST",
        "/api/v1/api-providers",
        json!({
            "executorIds": [], "templateId":"custom", "label":"Credential fixture",
            "endpoint":{
                "protocol":"openai-compatible", "baseUrl":"https://api.synthetic.test/v1",
                "apiKey":{"action":"replace","value":KEY}, "capabilities":{"chatCompletions":true, "responses":false},
                "defaultModel":"echo", "models":[{"value":"echo", "label":"Echo"}],
                "supportsImages":false, "modelDiscovery":"openai-models",
            },
        }),
        StatusCode::CREATED,
    )
    .await;
    let provider: ApiProviderCatalogEntry = serde_json::from_value(created).unwrap();
    let reference = AgentCredentialReference {
        kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
        api_provider_id: provider.id,
        endpoint_id: provider.endpoints[0].id.clone(),
        revision: provider.revision,
    };
    let assignment = format!(
        "/api/v1/api-provider-assignments?executorId={}&apiProviderId={}",
        remote.id, reference.api_provider_id
    );

    let mut resolve = async |integration: &str, reference: AgentCredentialReference| {
        let (result, ()) = tokio::join!(
            reader.resolve_credential(AgentResolveCredentialRequest {
                reference,
                signal: CancellationToken::new()
            }),
            async {
                let frame = credential_requests.recv().await.unwrap();
                assert_eq!(frame.session.lane, RpcLane::Primary);
                frame.release_edited(|body| body["integrationId"] = json!(integration));
            }
        );
        result
    };
    let denied = |result: ExecutorResult<Option<AgentResolvedCredential>>, code, message| {
        let error = result.expect_err("credential request must be refused");
        let error = as_agent_call_error(error.as_ref()).expect("expected a definite RPC refusal");
        assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
        assert_eq!(error.code, code);
        if let Some(message) = message {
            assert_eq!(error.message, message);
        }
    };
    let unavailable = Code::API_PROVIDER_UNAVAILABLE;
    denied(resolve(AGENT, reference.clone()).await, unavailable, None);
    request("PUT", &assignment, json!({}), StatusCode::OK).await;
    let released = resolve(AGENT, reference.clone()).await.unwrap().unwrap();
    assert_eq!(
        (released.api_key.as_str(), released.headers.len()),
        (KEY, 0)
    );
    denied(
        resolve("synthetic-uninstalled", reference.clone()).await,
        Code::UNAVAILABLE,
        Some("Operation is not permitted on the controller"),
    );
    denied(
        resolve(OTHER, reference.clone()).await,
        Code::INVALID_ENDPOINT,
        None,
    );
    denied(
        resolve(
            AGENT,
            AgentCredentialReference {
                endpoint_id: "wrong_endpoint".into(),
                ..reference.clone()
            },
        )
        .await,
        unavailable,
        None,
    );
    denied(
        resolve(
            AGENT,
            AgentCredentialReference {
                revision: reference.revision + 1,
                ..reference.clone()
            },
        )
        .await,
        Code::API_PROVIDER_CONFIGURATION_CHANGED,
        None,
    );
    request("DELETE", &assignment, Value::Null, StatusCode::OK).await;
    denied(resolve(AGENT, reference).await, unavailable, None);
    worker.dispose().await;
    controller.shutdown().await.unwrap();
}

async fn closed(mut wire: TokioIo<Upgraded>) {
    let mut first = [0];
    let received = wire.read(&mut first).await.unwrap();
    assert!(
        received == 0 || first[0] & 0x0f == 8,
        "expected WebSocket close"
    );
}

remote_fault_test! {
async fn shared_noise_admission_releases_pending_handshakes_on_disable_delete_and_quiesce() {
    LocalSet::new().run_until(async {
        let f = SharedListener::start(4, 2).await;
        mark("admit two pending upgrades on different executors");
        let a = f.upgrade(FIRST).await.unwrap();
        let b = f.upgrade(SECOND).await.unwrap();
        assert_eq!(f.noise.size(), 2);
        assert_eq!(f.upgrade(SECOND).await.unwrap_err(), StatusCode::SERVICE_UNAVAILABLE);
        mark("disable and remove pending paths");
        f.manager.update(FIRST.into(), json!({"enabled":false}), None).await.unwrap();
        assert_eq!(f.noise.size(), 1);
        closed(a).await;
        assert_eq!(f.upgrade(FIRST).await.unwrap_err(), StatusCode::NOT_FOUND);
        let c = f.upgrade(SECOND).await.unwrap();
        f.manager.remove(SECOND.into(), None).await.unwrap();
        assert_eq!(f.noise.size(), 0);
        tokio::join!(closed(b), closed(c));
        f.manager.update(FIRST.into(), json!({"enabled":true}), None).await.unwrap();
        let d = f.upgrade(FIRST).await.unwrap();
        f.manager.quiesce();
        assert_eq!(f.noise.size(), 0);
        closed(d).await;
        assert_eq!(f.upgrade(FIRST).await.unwrap_err(), StatusCode::NOT_FOUND);
        f.stop().await;
    }).await;
}
}

remote_fault_test! {
async fn shared_noise_admission_counts_authenticated_peers_across_executors() {
    LocalSet::new().run_until(async {
        let f = SharedListener::start(2, 2).await;
        mark("fill aggregate admission with authenticated peers");
        let a = f.connect_noise(FIRST, 0);
        a.ready().await.unwrap();
        let b = f.connect_noise(SECOND, 1);
        b.ready().await.unwrap();
        assert_eq!(f.noise.size(), 2);
        assert_eq!(f.upgrade(FIRST).await.unwrap_err(), StatusCode::SERVICE_UNAVAILABLE);
        f.manager.remove(SECOND.into(), None).await.unwrap();
        assert_eq!(f.noise.size(), 1);
        b.closed().await;
        let c = f.upgrade(FIRST).await.unwrap();
        a.close();
        drop(c);
        f.stop().await;
    }).await;
}
}

remote_fault_test! {
async fn shared_listener_keeps_worker_scopes_isolated_through_rename_and_key_rotation() {
    LocalSet::new().run_until(async {
        let f = SharedListener::start(8, 4).await;
        mark("connect two paired workers through one listener");
        let ((a, _), (b, _)) = tokio::join!(f.worker(FIRST, FIRST_KEY), f.worker(SECOND, SECOND_KEY));
        let integration = |id: &str| f.manager.require_integration(&AgentExecutionTarget {
            executor_id: id.into(), agent_id: AGENT.into(),
        }).unwrap();
        let first = integration(FIRST).producers.scope().unwrap();
        let second = integration(SECOND).producers.scope().unwrap();
        assert_eq!(first.executor_id, FIRST);
        assert_eq!(second.executor_id, SECOND);
        f.manager.update(FIRST.into(), json!({"label":"Renamed"}), None).await.unwrap();
        assert_eq!(integration(FIRST).producers.scope().unwrap(), first);

        let old_link = f.manager.inbound_link(FIRST).unwrap();
        let old_primary = old_link.current().unwrap();
        let pending = f.upgrade(FIRST).await.unwrap();
        mark("rotate the key with both an established and a pending socket");
        f.manager.update(FIRST.into(), json!({"connection":{
            "direction":"executor-connects",
            "connectionUrl":executor_connection_url(&f.url(FIRST), ROTATED_KEY).unwrap(),
            "noTls":true,
        }}), None).await.unwrap();
        closed(pending).await;
        assert!(!old_primary.connected() && !old_link.accepts_socket());
        a.dispose().await;
        let stale = f.connect_noise(FIRST, 0);
        assert!(stale.ready().await.is_err());
        stale.closed().await;
        assert!(!f.manager.is_ready(FIRST));
        assert_eq!(integration(SECOND).producers.scope().unwrap(), second);

        let (replacement, _) = f.worker(FIRST, ROTATED_KEY).await;
        let replaced = integration(FIRST).producers.scope().unwrap();
        assert_eq!(replaced.executor_id, FIRST);
        assert_ne!(replaced, first);
        assert_eq!(integration(SECOND).producers.scope().unwrap(), second);
        f.manager.update(FIRST.into(), json!({"enabled":false}), None).await.unwrap();
        assert!(!f.manager.is_ready(FIRST));
        assert!(f.manager.inbound_link(FIRST).is_none());
        assert!(f.manager.is_ready(SECOND));
        replacement.dispose().await;
        b.dispose().await;
        f.stop().await;
    }).await;
}
}

remote_fault_test! {
async fn unrelated_handshakes_do_not_replace_the_primary_closure_reason() {
    LocalSet::new().run_until(async {
        let f = SharedListener::start(8, 4).await;
        mark("connect a worker and fence redials");
        let (worker, source) = f.worker(FIRST, FIRST_KEY).await;
        source.quiesce();
        let link = f.manager.inbound_link(FIRST).unwrap();
        let primary = link.current().unwrap();
        mark("retire the primary and publish its reason");
        let (recorded, mut closure) = tokio::sync::mpsc::unbounded_channel();
        let _closure = link.on_closure(Rc::new(move |event| {
            if event.lane == RpcLane::Primary {
                recorded.send(event.clone()).unwrap();
            }
        }));
        primary.close(Some(Rc::new(io::Error::other("Synthetic primary loss"))));
        let closure = closure.recv().await.unwrap();
        assert_eq!(closure.session_id, primary.id);
        assert_eq!(closure.primary_session_id, primary.id);
        assert_eq!(closure.reason.as_deref(), Some("Synthetic primary loss"));
        let snapshot = || f.manager.list().into_iter().find(|entry| entry.id == FIRST).unwrap();
        let initial = snapshot();
        assert_eq!(initial.availability, ExecutorSnapshotAvailability::Reconnecting);
        let error = initial.last_error.unwrap();
        assert_eq!(error.code, ErrorCode::EXECUTOR_UNAVAILABLE.as_str());
        assert_eq!(error.message, "Executor connection lost: Synthetic primary loss");
        {
            let warnings = f.warnings.0.borrow();
            let event = warnings.iter().find(|line| {
                line.starts_with("Executor link closed:") && line.contains(&primary.id)
            }).unwrap();
            for field in [FIRST, "Primary", "SessionRetired", "Synthetic primary loss", "queues", "calls"] {
                assert!(event.contains(field), "{field}: {event}");
            }
        }

        mark("fail unrelated attempts during the primary reconnect window");
        let (report, mut failures) = tokio::sync::mpsc::unbounded_channel();
        let _errors = link.on_error(Rc::new(move |failure| {
            report.send(failure.clone()).unwrap();
        }));
        let wrong = f.connect_noise(FIRST, 1);
        assert!(wrong.ready().await.is_err());
        assert!(failures.recv().await.unwrap().lane.is_none());
        let malformed = f.connect_noise(FIRST, 0);
        malformed.ready().await.unwrap();
        malformed.send(NoiseMessage::Text("{".into())).unwrap();
        assert!(failures.recv().await.unwrap().lane.is_none());
        malformed.closed().await;
        let after = snapshot();
        assert_eq!(after.availability, ExecutorSnapshotAvailability::Reconnecting);
        assert_eq!(after.last_error.as_ref(), Some(&error));
        worker.dispose().await;
        f.stop().await;
    }).await;
}
}
