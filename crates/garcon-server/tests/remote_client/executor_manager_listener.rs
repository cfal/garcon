use std::{
    cell::{Cell, RefCell},
    io,
    net::SocketAddr,
    rc::Rc,
};

use bytes::Bytes;
use garcon_base::{executor_connection_url::executor_connection_url, log::Logger};
use garcon_contract::{
    error_codes::ErrorCode,
    executors::{AgentExecutionTarget, ExecutorSnapshotAvailability},
};
use garcon_executor::testing::WorkerFixture;
use garcon_http::{file_response::buffered_body, listener::Listener};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution_runtime::ExecutorAvailability,
    host::AgentResolvedCredential,
    resources::ExecutorResult,
};
use garcon_js::json::Opaque;
use garcon_link::{
    link_handshake::LinkRole,
    noise_ws::{
        NoiseClientOptions, NoiseConnection, NoiseMessage, NoiseServer, NoiseServerOptions,
        connect_noise_web_socket, create_noise_server,
    },
    rpc::{ExecutorRpc, RpcHandler},
    rpc_lane::RpcLane,
    rpc_protocol::{ExecutorRpcRequest, method},
    websocket_link::{EXECUTOR_NOISE_CONTEXT, WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::{
    directory::ExecutionIntegrationDirectory,
    executor_manager::{ExecutorManager, ExecutorManagerOptions, ResolveExecutorCredential},
    executor_manager_ports::{CreateRemoteExecutor, ManagedRemoteExecutor, RemoteExecutorFactory},
    remote_client::RemoteExecutorClientFactory,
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
            Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
        )
        .await
    }

    async fn start_with(
        connections: usize,
        pending: usize,
        remote_factory: Rc<dyn RemoteExecutorFactory>,
        resolve_credential: ResolveExecutorCredential,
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
        let manager = ExecutorManager::start(ExecutorManagerOptions {
            local: None,
            config: ExecutorConfigStore::open(dir).await.unwrap(),
            remote_factory,
            resolve_credential,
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
        let listener = Listener::bind("0.0.0.0", 0, 1024, 120).await.unwrap();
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

remote_fault_test! {
async fn reverse_credentials_require_the_current_primary_endpoint() {
    LocalSet::new().run_until(async {
        let (capture, mut endpoints) = mpsc::unbounded_channel();
        let calls = Rc::new(Cell::new(0));
        let f = SharedListener::start_with(8, 4, Rc::new(CaptureReverseHandler(capture)), Rc::new({
            let calls = calls.clone();
            move |executor, _, request| {
                assert_eq!(executor, FIRST);
                assert_eq!(request.reference.api_provider_id, "synthetic_provider");
                calls.update(|count| count + 1);
                Box::pin(async { Ok(Some(AgentResolvedCredential { kind: "api-key".into(), value: "synthetic".into() })) })
            }
        })).await;
        let (worker, _) = f.worker(FIRST, FIRST_KEY).await;
        let link = f.manager.inbound_link(FIRST).unwrap();
        let (primary, primary_handler) = endpoints.recv().await.unwrap();
        assert!(Rc::ptr_eq(&primary.transport, &link.current().unwrap()));
        let (bulk, bulk_handler) = endpoints.recv().await.unwrap();
        assert_eq!(bulk.transport.lane, RpcLane::Bulk);
        assert_eq!(bulk.transport.primary_session_id, primary.transport.id);
        // Exercise the authority guard itself, not RPC lane routing or socket closure.
        let resolve = |handler: &RpcHandler| handler(Rc::new(ExecutorRpcRequest {
            id: "synthetic".into(),
            seq: 1,
            integration_id: AGENT.into(),
            method: method::CREDENTIALS_RESOLVE.into(),
            request: Opaque::from_value(json!({"reference":{
                "kind":"api-provider-endpoint", "apiProviderId":"synthetic_provider", "endpointId":"synthetic_endpoint", "revision":1,
            }})),
            prompt_had_unpaired_surrogate: false,
            controller_cli_raw_body: None,
        }), CancellationToken::new(), Rc::new(|_| {}), Rc::new(|_| {}));
        let assert_denied = |error: garcon_link::message_session::SessionError| {
            let error = error.downcast_ref::<AgentCallError>().unwrap();
            assert_eq!(error.outcome, AgentDeliveryOutcome::Rejected);
            assert_eq!(error.message, "Operation is not permitted on the controller");
        };
        assert_eq!(resolve(&primary_handler).await.unwrap().unwrap()["value"], "synthetic");
        assert_denied(resolve(&bulk_handler).await.unwrap_err());
        assert_eq!(calls.get(), 1);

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
        assert_eq!(resolve(&replacement_handler).await.unwrap().unwrap()["value"], "synthetic");
        assert_eq!(calls.get(), 2);
        worker.dispose().await;
        f.stop().await;
    }).await;
}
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
