//! Managed Local: a worker on a loopback link backs "local" through the same
//! remote client as other executors, with Local's wire shape and authority.

use std::{
    cell::{Cell, RefCell},
    error::Error,
    rc::Rc,
    time::Duration,
};

use garcon_base::{
    domain_error::{DomainError, as_domain_error},
    errors::{abort_error, is_abort_error},
    executor_disconnect::as_agent_call_error,
    log::create_logger,
    subscription::Subscription,
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    api_providers::ApiProtocol,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    executors::{
        AgentExecutionTarget, ExecutorSnapshotAvailability, LOCAL_EXECUTOR_ID, parse_executors,
    },
    terminal::{
        TerminalAttachIntent, TerminalErrorCode, TerminalStreamServerMessage,
        TerminalStreamServerPayload,
    },
};
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    execution_runtime::ExecutorAvailability,
    execution_v5::{AgentExecutionContextV5, AgentStartRequestV5},
    files::ExecutionFileTarget,
    host::AgentResolvedCredential,
    producer::AgentProducerBindRequest,
    resources::{AgentProducerBinding, AgentProducerBindingKind},
    terminals::{TerminalAttachKind, TerminalAttachRequest, TerminalAuthority, TerminalPeer},
};
use garcon_js::{Number, json::Opaque};
use garcon_link::{
    link_handshake::LinkRole,
    message_session::SessionError,
    rpc::{ExecutorRpc, RpcCallOptions, RpcResult},
    rpc_connection::{ExecutorRpcConnection, RpcConnectionOptions},
    rpc_lane::RpcLane,
    websocket_link::{WebSocketLink, WebSocketLinkOptions},
};
use garcon_remote_client::{
    directory::ExecutionIntegrationDirectory,
    executor_manager::{ExecutorManager, ExecutorManagerOptions},
    executor_manager_fixture::{Runtime, SECRET},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::executors::config_store::ExecutorConfigStore;
use indexmap::IndexSet;
use serde_json::{Value, json};
use tokio::{
    sync::Notify,
    task::{JoinHandle, LocalSet, spawn_local, yield_now},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const PROJECT: &str = "/synthetic-local";
const DEADLINE: Duration = Duration::from_secs(15);

/// Executor IDs and endpoint protocols the controller's resolver received.
type Resolutions = Rc<RefCell<Vec<(String, Vec<ApiProtocol>)>>>;

fn description(instance: &str) -> Value {
    json!({
        "info": {
            "executorId": LOCAL_EXECUTOR_ID, "instanceId": instance, "projectBasePath": PROJECT,
            "integrationIds": ["fixture"],
            "services": {"files":true,"git":true,"gh":true,"terminals":true,"directoryCreation":true},
        },
        "integrations": [{
            "descriptor": {"id":"fixture","label":"Fixture","icon":null,"supportedPermissionModes":[],"supportedThinkingModes":[],"supportsImages":false,"supportsProjectPathUpdate":false,"requiresNativePathForProjectPathUpdate":false,"supportedEndpointProtocols":["openai-compatible"],"configuration":[]},
            "scope": {"executorId":LOCAL_EXECUTOR_ID,"instanceId":instance,"integrationId":"fixture"},
            "settings": {"descriptors":[],"defaults":{"ownerId":"fixture","schemaVersion":1,"values":{}}},
            "attachments": null, "capabilities": {}, "literalExecution": null,
            "authMethods": {"launchLogin":false,"completeLogin":false,"loginStatus":false},
            "singleQueryRunsToolsWithoutPermission": false,
        }],
    })
}

fn ready_wire(instance: &str) -> String {
    format!(
        concat!(
            r#"{{"id":"local","label":"Local","kind":"local","enabled":true,"direction":null,"#,
            r#""allowControllerCli":true,"allowExecutorManagement":true,"availability":"ready","#,
            r#""projectBasePath":"{}","instanceId":"{}","bulk":null,"lastError":null,"#,
            r#""executorServices":{{"files":true,"git":true,"gh":true,"terminals":true,"#,
            r#""directoryCreation":true}}}}"#,
        ),
        PROJECT, instance
    )
}

/// Requests a holding worker answers only after the test releases them.
const HELD: [&str; 3] = [
    "projects.resolveFileMentions",
    "files.read",
    "execution.start",
];

/// Requests one worker received, in arrival order, with the lane each used.
#[derive(Default)]
struct Received {
    calls: RefCell<Vec<(String, RpcLane)>>,
    arrived: Notify,
    release: Notify,
}

async fn serve(
    method: &str,
    lane: RpcLane,
    instance: &str,
    hold: bool,
    received: &Received,
) -> RpcResult {
    received.calls.borrow_mut().push((method.to_owned(), lane));
    received.arrived.notify_one();
    match method {
        "executor.describe" => Ok(Some(Opaque::from_value(description(instance)))),
        "lifecycle.migrateOwnedStorage"
        | "lifecycle.start"
        | "producers.bind"
        | "terminals.attach" => Ok(None),
        method if HELD.contains(&method) => {
            if hold {
                received.release.notified().await;
            }
            Ok(Some(Opaque::from_value(json!(instance))))
        }
        method => Err(Rc::new(std::io::Error::other(format!(
            "unexpected worker request: {method}"
        )))),
    }
}

fn credential_reference(provider: &str) -> Opaque {
    Opaque::from_value(json!({"reference": {
        "kind":"api-provider-endpoint","apiProviderId":provider,"endpointId":"endpoint","revision":1,
    }}))
}

/// Stands in for one `garcon-executor --managed-local` process.
struct Worker {
    link: Rc<WebSocketLink>,
    serving: Rc<RefCell<Option<Rc<ExecutorRpcConnection>>>>,
    received: Rc<Received>,
    _session: Subscription,
}

impl Worker {
    fn dial(address: &str, instance: &'static str, hold: bool) -> Self {
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, SECRET.into());
        options.no_tls = true;
        // An exited process never redials; keep a closed fixture from returning.
        options.redial_delays_ms = Some(vec![600_000]);
        let link = WebSocketLink::new(options).unwrap();
        let serving = Rc::new(RefCell::new(None));
        let received = Rc::new(Received::default());
        let session = link
            .on_session(Rc::new({
                let (link, serving, received) =
                    (Rc::downgrade(&link), serving.clone(), received.clone());
                move |transport| {
                    let link = link.upgrade().unwrap();
                    let connection = ExecutorRpcConnection::new(
                        link,
                        transport,
                        RpcConnectionOptions::default(),
                    )?;
                    let received = received.clone();
                    let endpoint = connection.on_endpoint(Rc::new(move |endpoint| {
                        let (received, lane) = (received.clone(), endpoint.transport.lane);
                        endpoint.handle(Rc::new(move |call, _, _, _| {
                            let received = received.clone();
                            Box::pin(async move {
                                serve(&call.method, lane, instance, hold, &received).await
                            })
                        }));
                        Ok(())
                    }))?;
                    connection.retain_subscription(endpoint);
                    serving.replace(Some(connection));
                    Ok(())
                }
            }))
            .unwrap();
        link.dial(address).unwrap();
        Self {
            link,
            serving,
            received,
            _session: session,
        }
    }

    fn primary(&self) -> Rc<ExecutorRpc> {
        self.serving.borrow().as_ref().unwrap().primary.clone()
    }

    async fn call(&self, integration: &str, method: &str, request: Value) -> RpcResult {
        self.primary()
            .call(
                integration,
                method,
                Opaque::from_value(request),
                RpcCallOptions::default(),
            )
            .await
    }

    async fn resolve(&self, integration: &str, provider: &str) -> RpcResult {
        self.primary()
            .call(
                integration,
                "credentials.resolve",
                credential_reference(provider),
                RpcCallOptions::default(),
            )
            .await
    }

    /// Waits until `method` arrives and returns the lane it arrived on.
    async fn received(&self, method: &str) -> RpcLane {
        timeout(DEADLINE, async {
            loop {
                let lane = self
                    .received
                    .calls
                    .borrow()
                    .iter()
                    .find(|(received, _)| received == method)
                    .map(|(_, lane)| *lane);
                if let Some(lane) = lane {
                    return lane;
                }
                self.received.arrived.notified().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the worker never received {method}"))
    }

    fn release(&self) {
        self.received.release.notify_one();
    }
}

/// The controller resolver's view of a request that holds until cancelled.
#[derive(Default)]
struct HeldCredential {
    signal: RefCell<Option<CancellationToken>>,
    entered: Notify,
}

#[derive(Default)]
struct Peer {
    owned: RefCell<IndexSet<String>>,
    messages: RefCell<Vec<TerminalStreamServerMessage>>,
}

impl TerminalPeer for Peer {
    fn connection_id(&self) -> &str {
        "browser"
    }
    fn owned_terminal_ids(&self) -> &RefCell<IndexSet<String>> {
        &self.owned
    }
    fn send_terminal_message(&self, message: TerminalStreamServerMessage) {
        self.messages.borrow_mut().push(message);
    }
}

struct Controller {
    _root: tempfile::TempDir,
    manager: Rc<ExecutorManager>,
    link: Rc<WebSocketLink>,
    address: String,
    resolutions: Resolutions,
    held_credential: Rc<HeldCredential>,
    availability: Rc<RefCell<Vec<ExecutorAvailability>>>,
    changes: Rc<Cell<usize>>,
    changed: Rc<Notify>,
    _subscriptions: [Subscription; 2],
}

impl Controller {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let mut options = WebSocketLinkOptions::new(LinkRole::Controller, SECRET.into());
        options.executor_id = Some(LOCAL_EXECUTOR_ID.into());
        options.no_tls = true;
        let link = WebSocketLink::new(options).unwrap();
        let address = link.listen(0, "127.0.0.1", None).await.unwrap();
        let resolutions = Resolutions::default();
        let held_credential = Rc::new(HeldCredential::default());
        let manager = ExecutorManager::start_with_managed_local(
            ExecutorManagerOptions {
                local: None,
                config,
                remote_factory: Rc::new(RemoteExecutorClientFactory),
                resolve_credential: Rc::new({
                    let (resolutions, held) = (resolutions.clone(), held_credential.clone());
                    move |executor, protocols, request| {
                        resolutions.borrow_mut().push((executor, protocols));
                        let held = held.clone();
                        Box::pin(async move {
                            match request.reference.api_provider_id.as_str() {
                                "held" => {
                                    held.signal.replace(Some(request.signal.clone()));
                                    held.entered.notify_one();
                                    request.signal.cancelled().await;
                                    Err(abort_error())
                                }
                                "aborted" => Err(abort_error()),
                                "unassigned" => Err(DomainError::new(
                                    ErrorCode::API_PROVIDER_UNAVAILABLE,
                                    "The endpoint does not belong to this provider.",
                                    409,
                                    false,
                                )
                                .into()),
                                "unsupported" => Err(AgentCallError::with_code(
                                    AgentDeliveryOutcome::Rejected,
                                    "This integration does not support the provider endpoint protocol.",
                                    AgentIntegrationErrorCode::INVALID_ENDPOINT,
                                )
                                .into()),
                                _ => Ok(Some(AgentResolvedCredential {
                                    kind: "api-key".into(),
                                    value: "synthetic-key".into(),
                                })),
                            }
                        })
                    }
                }),
                logger: Rc::new(create_logger("managed-local-test")),
            },
            link.clone(),
        )
        .await
        .unwrap();
        let availability = Rc::new(RefCell::new(Vec::new()));
        let changes = Rc::new(Cell::new(0));
        let changed = Rc::new(Notify::new());
        let subscriptions = [
            manager.on_availability_changed(Rc::new({
                let (availability, changed) = (availability.clone(), changed.clone());
                move |id, value| {
                    assert_eq!(id, LOCAL_EXECUTOR_ID);
                    availability.borrow_mut().push(value);
                    changed.notify_one();
                }
            })),
            manager.on_changed(Rc::new({
                let (changes, changed) = (changes.clone(), changed.clone());
                move || {
                    changes.set(changes.get() + 1);
                    changed.notify_one();
                }
            })),
        ];
        Self {
            _root: root,
            manager,
            link,
            address,
            resolutions,
            held_credential,
            availability,
            changes,
            changed,
            _subscriptions: subscriptions,
        }
    }

    async fn until(&self, reached: impl Fn() -> bool) {
        timeout(DEADLINE, async {
            while !reached() {
                self.changed.notified().await;
            }
        })
        .await
        .expect("managed Local did not reach the expected state");
    }

    async fn connect(&self, instance: &'static str, hold: bool) -> Worker {
        let worker = Worker::dial(&self.address, instance, hold);
        self.until(|| {
            self.manager.is_ready(LOCAL_EXECUTOR_ID)
                && self
                    .manager
                    .instance_id(LOCAL_EXECUTOR_ID)
                    .is_ok_and(|id| id == instance)
        })
        .await;
        assert_eq!(
            self.availability.borrow().last(),
            Some(&ExecutorAvailability::Ready)
        );
        worker
    }

    fn local(&self) -> garcon_contract::executors::ExecutorSnapshot {
        self.manager.list().remove(0)
    }

    fn wire(&self) -> String {
        let wire = self.manager.list_wire();
        let bytes = serde_json::to_string(&wire).unwrap();
        let parsed = parse_executors(&garcon_js::json::from_str(&bytes).unwrap());
        assert_eq!(parsed.unwrap(), self.manager.list());
        serde_json::to_string(&wire[0]).unwrap()
    }

    fn resolve_mentions(&self) -> JoinHandle<Result<String, String>> {
        let manager = self.manager.clone();
        spawn_local(async move {
            manager
                .resolve_file_mentions("@fixture".into(), PROJECT.into(), None, None)
                .await
                .map_err(|error| outcome(error.as_ref()))
        })
    }
}

/// Renders a call failure as its delivery outcome and message.
fn outcome(error: &(dyn Error + 'static)) -> String {
    let call = as_agent_call_error(error)
        .unwrap_or_else(|| panic!("expected a delivery outcome: {error:?}"));
    format!("{:?}: {}", call.outcome, call.message)
}

fn domain(error: &SessionError) -> (ErrorCode, String, u16, bool) {
    let error = as_domain_error(error.as_ref())
        .unwrap_or_else(|| panic!("expected a typed controller error: {error:?}"));
    (
        error.code,
        error.message.clone(),
        error.status,
        error.retryable,
    )
}

#[tokio::test]
async fn managed_local_requires_the_in_process_slot_to_be_empty() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            let mut options = WebSocketLinkOptions::new(LinkRole::Controller, SECRET.into());
            options.executor_id = Some(LOCAL_EXECUTOR_ID.into());
            options.no_tls = true;
            let error = ExecutorManager::start_with_managed_local(
                ExecutorManagerOptions {
                    local: Some(Rc::new(Runtime::new(
                        LOCAL_EXECUTOR_ID,
                        ExecutorAvailability::Ready,
                    ))),
                    config,
                    remote_factory: Rc::new(RemoteExecutorClientFactory),
                    resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
                    logger: Rc::new(create_logger("managed-local-test")),
                },
                WebSocketLink::new(options).unwrap(),
            )
            .await
            .err()
            .unwrap();
            assert_eq!(
                error.to_string(),
                "A managed Local executor replaces the in-process runtime"
            );
        })
        .await;
}

#[tokio::test]
async fn managed_local_projects_the_local_wire_shape_and_serves_only_credential_resolution() {
    LocalSet::new()
        .run_until(async {
            let controller = Controller::start().await;
            let manager = &controller.manager;
            assert!(!manager.is_ready(LOCAL_EXECUTOR_ID));
            assert_eq!(
                controller.local().availability,
                ExecutorSnapshotAvailability::Offline
            );

            // A worker that exits before connecting reports its reason without a transition.
            manager.local_worker_exited("Local executor exited with status 101");
            assert_eq!(controller.changes.get(), 1);
            assert!(controller.availability.borrow().is_empty());
            let offline = controller.local();
            assert_eq!(offline.availability, ExecutorSnapshotAvailability::Offline);
            assert_eq!(
                offline.last_error.unwrap().message,
                "Local executor exited with status 101"
            );
            assert!(controller.wire().contains(r#""bulk":null"#));

            let worker = controller.connect("first-instance", false).await;
            assert_eq!(controller.wire(), ready_wire("first-instance"));
            assert_eq!(manager.local_project_base_path(), Some(PROJECT));
            assert_eq!(manager.known_agent_support("fixture", None), Some(true));
            assert!(manager.inbound_link(LOCAL_EXECUTOR_ID).is_none());
            assert_eq!(
                controller.resolve_mentions().await.unwrap(),
                Ok("first-instance".into())
            );

            let credential = worker.resolve("fixture", "assigned").await.unwrap();
            assert_eq!(
                credential.unwrap().as_value(),
                &json!({"kind":"api-key","value":"synthetic-key"})
            );
            assert_eq!(
                *controller.resolutions.borrow(),
                [(
                    LOCAL_EXECUTOR_ID.to_owned(),
                    vec![ApiProtocol::OpenAiCompatible]
                )]
            );
            let unassigned = worker.resolve("fixture", "unassigned").await.unwrap_err();
            assert_eq!(
                domain(&unassigned),
                (
                    ErrorCode::API_PROVIDER_UNAVAILABLE,
                    "The endpoint does not belong to this provider.".into(),
                    409,
                    false
                )
            );
            let unsupported = worker.resolve("fixture", "unsupported").await.unwrap_err();
            let unsupported = as_agent_call_error(unsupported.as_ref()).unwrap();
            assert_eq!(unsupported.outcome, AgentDeliveryOutcome::Rejected);
            assert_eq!(
                unsupported.code,
                AgentIntegrationErrorCode::INVALID_ENDPOINT
            );
            let unknown = worker.resolve("unknown", "assigned").await.unwrap_err();
            assert_eq!(
                as_agent_call_error(unknown.as_ref()).unwrap().message,
                "Operation is not permitted on the controller"
            );
            assert_eq!(controller.resolutions.borrow().len(), 3);

            // Local reports CLI authority for the controller's own listener; the
            // managed worker link never forwards controller CLI calls.
            let cli = worker
                .call("", "controllerCli.describe", Value::Null)
                .await
                .unwrap_err();
            assert_eq!(
                domain(&cli),
                (
                    ErrorCode::CLI_ACCESS_DENIED,
                    "Workspace CLI access is not enabled for this executor".into(),
                    403,
                    false
                )
            );

            manager.quiesce();
            assert!(controller.link.quiescing());
            manager.dispose().await.unwrap();
            assert_eq!(
                manager.list()[0].availability,
                ExecutorSnapshotAvailability::Offline
            );
            worker.link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn worker_exit_after_link_loss_skips_the_reconnect_grace_and_a_replacement_recovers() {
    LocalSet::new()
        .run_until(async {
            let controller = Controller::start().await;
            let manager = &controller.manager;
            let first = controller.connect("first-instance", true).await;
            let in_flight = controller.resolve_mentions();
            assert_eq!(
                first.received("projects.resolveFileMentions").await,
                RpcLane::Primary
            );

            first.link.dispose().await;
            controller
                .until(|| manager.is_reconnecting(LOCAL_EXECUTOR_ID))
                .await;
            assert_eq!(
                controller.availability.borrow().last(),
                Some(&ExecutorAvailability::Reconnecting)
            );
            let reconnecting = controller.local();
            assert_eq!(
                reconnecting.availability,
                ExecutorSnapshotAvailability::Reconnecting
            );
            assert_eq!(reconnecting.instance_id.as_deref(), Some("first-instance"));
            assert!(controller.wire().contains(r#""bulk":null"#));
            let held = controller.resolve_mentions();
            for _ in 0..10 {
                yield_now().await;
            }
            assert!(!in_flight.is_finished());
            assert!(!held.is_finished());

            let changes = controller.changes.get();
            manager.local_worker_exited("Local executor exited with status 1");
            assert!(!manager.is_reconnecting(LOCAL_EXECUTOR_ID));
            assert_eq!(
                controller.availability.borrow().last(),
                Some(&ExecutorAvailability::Offline)
            );
            assert_eq!(controller.changes.get(), changes + 1);
            let offline = controller.local();
            assert_eq!(offline.availability, ExecutorSnapshotAvailability::Offline);
            assert_eq!(offline.instance_id, None);
            assert!(controller.wire().contains(r#""bulk":null"#));
            assert_eq!(
                offline.last_error.unwrap().message,
                "Local executor exited with status 1"
            );
            assert_eq!(
                timeout(DEADLINE, in_flight).await.unwrap().unwrap(),
                Err("Unknown: The connection to the executor dropped before it replied.".into())
            );
            assert_eq!(
                timeout(DEADLINE, held).await.unwrap().unwrap(),
                Err("NotDispatched: Executor is offline".into())
            );

            let changes = controller.changes.get();
            let second = controller.connect("second-instance", false).await;
            assert!(controller.changes.get() > changes);
            assert_eq!(controller.wire(), ready_wire("second-instance"));
            assert_eq!(manager.known_agent_support("fixture", None), Some(true));
            assert_eq!(
                controller.resolve_mentions().await.unwrap(),
                Ok("second-instance".into())
            );
            assert!(
                second
                    .resolve("fixture", "assigned")
                    .await
                    .unwrap()
                    .is_some()
            );
            assert_eq!(
                controller.resolutions.borrow().last().unwrap().0,
                LOCAL_EXECUTOR_ID
            );
            manager.dispose().await.unwrap();
            second.link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn worker_exit_observed_before_socket_loss_never_enters_the_reconnect_grace() {
    LocalSet::new()
        .run_until(async {
            let controller = Controller::start().await;
            let manager = &controller.manager;
            let first = controller.connect("first-instance", true).await;
            let in_flight = controller.resolve_mentions();
            assert_eq!(
                first.received("projects.resolveFileMentions").await,
                RpcLane::Primary
            );

            manager.local_worker_exited("Local executor was terminated by signal 9");
            assert_eq!(
                controller.availability.borrow().last(),
                Some(&ExecutorAvailability::Offline)
            );
            assert_eq!(
                timeout(DEADLINE, in_flight).await.unwrap().unwrap(),
                Err("Unknown: The connection to the executor dropped before it replied.".into())
            );
            first.link.dispose().await;
            for _ in 0..10 {
                yield_now().await;
            }
            assert!(
                !controller
                    .availability
                    .borrow()
                    .contains(&ExecutorAvailability::Reconnecting)
            );
            assert_eq!(
                controller.local().availability,
                ExecutorSnapshotAvailability::Offline
            );

            let second = controller.connect("second-instance", false).await;
            assert_eq!(controller.wire(), ready_wire("second-instance"));
            assert_eq!(
                *controller.availability.borrow(),
                [
                    ExecutorAvailability::Ready,
                    ExecutorAvailability::Offline,
                    ExecutorAvailability::Ready
                ]
            );
            manager.dispose().await.unwrap();
            second.link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn an_exit_report_for_a_replaced_worker_leaves_the_replacement_serving() {
    LocalSet::new()
        .run_until(async {
            let controller = Controller::start().await;
            let manager = &controller.manager;
            let first = controller.connect("instance-a", false).await;
            first.link.dispose().await;
            controller
                .until(|| manager.is_reconnecting(LOCAL_EXECUTOR_ID))
                .await;
            let second = controller.connect("instance-b", true).await;
            let held = controller.resolve_mentions();
            second.received("projects.resolveFileMentions").await;

            let (changes, events) = (
                controller.changes.get(),
                controller.availability.borrow().len(),
            );
            manager.local_worker_exited_for_instance(
                Some("instance-a"),
                "Local executor exited with status 1",
            );
            assert!(manager.is_ready(LOCAL_EXECUTOR_ID));
            assert_eq!(
                manager.instance_id(LOCAL_EXECUTOR_ID).unwrap(),
                "instance-b"
            );
            assert_eq!(controller.changes.get(), changes);
            assert_eq!(controller.availability.borrow().len(), events);
            assert_eq!(controller.wire(), ready_wire("instance-b"));
            second.release();
            assert_eq!(
                timeout(DEADLINE, held).await.unwrap().unwrap(),
                Ok("instance-b".into())
            );
            // Reconnecting projects the recorded error, so the stale reason would show here.
            second.link.dispose().await;
            controller
                .until(|| manager.is_reconnecting(LOCAL_EXECUTOR_ID))
                .await;
            assert_eq!(controller.local().last_error, None);

            manager.local_worker_exited_for_instance(
                Some("instance-b"),
                "Local executor exited with status 2",
            );
            assert_eq!(
                controller.availability.borrow().last(),
                Some(&ExecutorAvailability::Offline)
            );
            let changes = controller.changes.get();
            // A repeated report for the settled process changes nothing.
            manager.local_worker_exited_for_instance(Some("instance-b"), "duplicate report");
            assert_eq!(controller.changes.get(), changes);
            assert_eq!(
                controller.local().last_error.unwrap().message,
                "Local executor exited with status 2"
            );
            manager.dispose().await.unwrap();
            second.link.dispose().await;
        })
        .await;
}

#[tokio::test]
async fn credential_resolution_cancellation_is_driven_by_the_worker() {
    LocalSet::new()
        .run_until(async {
            let controller = Controller::start().await;
            let worker = controller.connect("first-instance", false).await;
            let resolve = |provider: &str, signal: &CancellationToken| {
                worker.primary().call(
                    "fixture",
                    "credentials.resolve",
                    credential_reference(provider),
                    RpcCallOptions {
                        signal: Some(signal.clone()),
                        ..Default::default()
                    },
                )
            };

            let cancelled = CancellationToken::new();
            cancelled.cancel();
            let error = resolve("held", &cancelled).await.unwrap_err();
            assert_eq!(
                outcome(error.as_ref()),
                "NotDispatched: Executor is unavailable"
            );
            assert!(controller.resolutions.borrow().is_empty());

            // The worker's cancellation reaches the resolver, and the worker's call
            // settles from that cancellation rather than from the resolver's reply.
            let signal = CancellationToken::new();
            let pending = spawn_local(resolve("held", &signal));
            timeout(DEADLINE, controller.held_credential.entered.notified())
                .await
                .unwrap();
            let resolver = controller.held_credential.signal.borrow().clone().unwrap();
            assert!(!resolver.is_cancelled());
            signal.cancel();
            let error = timeout(DEADLINE, pending)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(
                outcome(error.as_ref()),
                "Unknown: The request was cancelled after it was sent to the executor."
            );
            timeout(DEADLINE, resolver.cancelled()).await.unwrap();

            // An abort has no wire form, so one the controller raises on its own
            // reaches the worker as a provider failure.
            let error = worker.resolve("fixture", "aborted").await.unwrap_err();
            assert!(!is_abort_error(error.as_ref()));
            let failure = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(failure.code, AgentIntegrationErrorCode::PROVIDER_FAILURE);
            assert_eq!(failure.message, "The operation was aborted.");
            assert!(!failure.retryable);
            assert_eq!(controller.resolutions.borrow().len(), 2);
            controller.manager.dispose().await.unwrap();
            worker.link.dispose().await;
        })
        .await;
}

fn start_request(binding: &AgentProducerBinding) -> AgentStartRequestV5 {
    AgentStartRequestV5 {
        context: AgentExecutionContextV5 {
            chat_id: "1783725900000000".into(),
            project_path: PROJECT.into(),
            model: "fixture".into(),
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            settings: AgentSettingsEnvelope {
                owner_id: "fixture".into(),
                schema_version: 1,
                values: Opaque::from_value(json!({})),
            },
            endpoint: None,
            run_id: "run".into(),
            producer_binding: binding.clone(),
            submission: None,
        },
        prompt: "synthetic prompt".into(),
        prompt_had_unpaired_surrogate: false,
        raw_prompt: None,
        attachments: Vec::new(),
        carried_context: None,
    }
}

fn terminal_authority() -> TerminalAuthority {
    TerminalAuthority {
        key: "synthetic".into(),
        expires_at_ms: None,
    }
}

/// Holds a bulk call, a launch on a bound producer and a terminal attachment
/// on the first worker, then reports its exit with or without a prior socket loss.
async fn exit_settles_bulk_producer_and_terminal_work(socket_lost_first: bool) {
    let controller = Controller::start().await;
    let manager = &controller.manager;
    let first = controller.connect("instance-a", true).await;
    let runtime = manager.require_executor(LOCAL_EXECUTOR_ID).unwrap();

    let files = runtime.get_files_service(None).await.unwrap();
    let read = spawn_local(async move {
        files
            .read(
                ExecutionFileTarget {
                    project_path: PROJECT.into(),
                    file_path: "sample.txt".into(),
                },
                None,
            )
            .await
            .map(|_| ())
            .map_err(|error| outcome(error.as_ref()))
    });
    assert_eq!(first.received("files.read").await, RpcLane::Bulk);

    let integration = manager
        .require_integration(&AgentExecutionTarget {
            agent_id: "fixture".into(),
            executor_id: LOCAL_EXECUTOR_ID.into(),
        })
        .unwrap();
    let binding = AgentProducerBinding {
        scope: integration.producers.scope().unwrap(),
        kind: AgentProducerBindingKind::Producer,
        id: "binding".into(),
    };
    let bind = || AgentProducerBindRequest {
        binding: binding.clone(),
        chat_id: "1783725900000000".into(),
    };
    integration.producers.bind(bind(), None).await.unwrap();
    let launch = spawn_local({
        let (integration, request) = (integration.clone(), start_request(&binding));
        async move {
            integration
                .execution
                .start(request, None)
                .await
                .map(|_| ())
                .map_err(|error| outcome(error.as_ref()))
        }
    });
    assert_eq!(first.received("execution.start").await, RpcLane::Primary);

    let terminals = runtime.get_terminal_service(None).await.unwrap();
    let peer = Rc::new(Peer::default());
    let browser: Rc<dyn TerminalPeer> = peer.clone();
    terminals
        .attach(
            terminal_authority(),
            browser.clone(),
            TerminalAttachRequest {
                r#type: TerminalAttachKind::TerminalAttach,
                terminal_id: "terminal".into(),
                client_id: "browser".into(),
                after_sequence: Number(0.0),
                intent: TerminalAttachIntent::Restore,
                attachment_epoch: None,
                attachment_id: None,
            },
        )
        .await
        .unwrap();
    let input = || {
        terminals.input(
            terminal_authority(),
            browser.clone(),
            "terminal".into(),
            "x".into(),
        )
    };

    if socket_lost_first {
        first.link.dispose().await;
        controller
            .until(|| manager.is_reconnecting(LOCAL_EXECUTOR_ID))
            .await;
    }
    manager.local_worker_exited_for_instance(
        Some("instance-a"),
        "Local executor exited with status 1",
    );
    assert_eq!(
        controller.local().availability,
        ExecutorSnapshotAvailability::Offline
    );
    let lost = Err("Unknown: The connection to the executor dropped before it replied.".into());
    assert_eq!(timeout(DEADLINE, read).await.unwrap().unwrap(), lost);
    assert_eq!(timeout(DEADLINE, launch).await.unwrap().unwrap(), lost);
    // The retired binding is not held for a reconnect that cannot come.
    let closed = timeout(DEADLINE, integration.producers.close(binding.clone(), None))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(
        outcome(closed.as_ref()),
        "NotDispatched: Executor is offline"
    );
    {
        let messages = peer.messages.borrow();
        assert_eq!(messages.len(), 1);
        assert!(matches!(
            &messages[0].payload,
            TerminalStreamServerPayload::TerminalError { terminal_id: Some(terminal), code, message }
                if terminal == "terminal"
                    && *code == TerminalErrorCode::TERMINAL_UNAVAILABLE
                    && message == "Terminal executor disconnected."
        ));
    }
    let unavailable = "NotDispatched: Terminal attachment is unavailable";
    assert_eq!(outcome(input().await.unwrap_err().as_ref()), unavailable);

    // The replacement neither adopts the retired binding nor the old attachment.
    let second = controller.connect("instance-b", false).await;
    let stale = integration.producers.bind(bind(), None).await.unwrap_err();
    let stale = as_agent_call_error(stale.as_ref()).unwrap();
    assert_eq!(stale.outcome, AgentDeliveryOutcome::Rejected);
    assert_eq!(stale.code, AgentIntegrationErrorCode::STALE_RESOURCE);
    assert_eq!(outcome(input().await.unwrap_err().as_ref()), unavailable);
    assert_eq!(peer.messages.borrow().len(), 1);
    assert!(
        !second
            .received
            .calls
            .borrow()
            .iter()
            .any(|(method, _)| method.starts_with("terminals.") || method.starts_with("producers."))
    );
    manager.dispose().await.unwrap();
    first.link.dispose().await;
    second.link.dispose().await;
}

#[tokio::test]
async fn worker_exit_after_socket_loss_settles_bulk_producer_and_terminal_work() {
    LocalSet::new()
        .run_until(exit_settles_bulk_producer_and_terminal_work(true))
        .await;
}

#[tokio::test]
async fn worker_exit_before_socket_loss_settles_bulk_producer_and_terminal_work() {
    LocalSet::new()
        .run_until(exit_settles_bulk_producer_and_terminal_work(false))
        .await;
}
