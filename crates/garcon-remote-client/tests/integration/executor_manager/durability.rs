use std::{io, time::Duration};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_base::{
    executor_connection_url::executor_connection_url,
    json_file_store::{
        WriteFileError,
        testing::{fail_directory_sync, hold_rename},
    },
    log::Logger,
    subscription::Subscription,
};
use garcon_link::{
    noise_ws::{NoiseClientOptions, NoiseConnection, NoiseMessage, connect_noise_web_socket},
    websocket_link::{EXECUTOR_NOISE_CONTEXT, LinkFailure},
};
use tempfile::TempDir;
use tokio::{
    sync::{Notify, mpsc},
    time::{Instant, sleep_until, timeout},
};

use super::*;
use garcon_link::rpc_protocol::RpcMethod;

const BAD_KEY: &str = "Executor encrypted connection failed (AUTHENTICATION_FAILED)";
const BAD_HELLO: &str = "Executor authentication failed: Malformed executor handshake frame";

fn probe(address: &str, correct_key: bool) -> Rc<NoiseConnection> {
    open_probe(address, vec![if correct_key { 0 } else { 1 }; 32])
}

fn open_probe(address: &str, psk: Vec<u8>) -> Rc<NoiseConnection> {
    connect_noise_web_socket(
        address,
        NoiseClientOptions {
            psk,
            context: EXECUTOR_NOISE_CONTEXT.into(),
            limits: None,
            on_open: None,
            on_message: Rc::new(|_, _| Ok(())),
            on_error: None,
            on_close: None,
            tls: None,
            allow_unverified_tls: false,
            signal: None,
        },
    )
    .unwrap()
}

fn malformed_hello(probe: &Rc<NoiseConnection>) {
    probe.send(NoiseMessage::Text("{".into())).unwrap();
}

fn failures(link: &WebSocketLink) -> (Subscription, mpsc::UnboundedReceiver<LinkFailure>) {
    let (send, receive) = mpsc::unbounded_channel();
    (
        link.on_error(Rc::new(move |failure| {
            send.send(failure.clone()).unwrap();
        })),
        receive,
    )
}

#[derive(Default)]
struct Warnings(RefCell<Vec<String>>);

impl Logger for Warnings {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, message: &str) {
        self.0.borrow_mut().push(message.into());
    }
    fn error(&self, _: &str) {}
}

fn snapshot_error(manager: &ExecutorManager, id: &str) -> Option<String> {
    manager
        .list()
        .into_iter()
        .find(|entry| entry.id == id)
        .unwrap()
        .last_error
        .map(|error| {
            assert_eq!(error.code, ErrorCode::EXECUTOR_UNAVAILABLE.as_str());
            error.message
        })
}

#[tokio::test]
async fn failed_connection_snapshots_deduplicate_and_publish_the_latest_at_most_once_a_second() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(30), async {
            let warnings = Rc::new(Warnings::default());
            let (_root, manager, _) = fixture_with_logger(
                Rc::new(Runtime::new("local", ExecutorAvailability::Ready)),
                warnings.clone(),
            )
            .await;
            let link = manager.inbound_link(ID).unwrap();
            let address = link.listen(0, "0.0.0.0", None).await.unwrap();
            let (_off, mut errors) = failures(&link);
            let (notify, mut notices) = mpsc::unbounded_channel();
            let _notice = manager.on_changed(Rc::new({
                let manager = Rc::downgrade(&manager);
                move || {
                    notify
                        .send((
                            Instant::now(),
                            snapshot_error(&manager.upgrade().unwrap(), ID),
                        ))
                        .unwrap();
                }
            }));
            for (correct_key, count, message) in [
                (false, 1, BAD_KEY),
                (false, 2, BAD_KEY),
                (true, 1, BAD_HELLO),
                (false, 3, BAD_KEY),
                (true, 2, BAD_HELLO),
                (false, 4, BAD_KEY),
            ] {
                let pending = probe(&address, correct_key);
                if correct_key {
                    pending.ready().await.unwrap();
                    malformed_hello(&pending);
                }
                let failure = errors.recv().await.unwrap();
                assert_eq!(failure.count, count);
                pending.closed().await;
                assert_eq!(snapshot_error(&manager, ID).as_deref(), Some(message));
                if !correct_key && count == 1 {
                    let (at, published) = notices.recv().await.unwrap();
                    assert_eq!(published.as_deref(), Some(BAD_KEY));
                    sleep_until(at + Duration::from_secs(1)).await;
                }
                if !correct_key && count == 2 {
                    assert!(
                        notices.try_recv().is_err(),
                        "duplicate failure changed the snapshot"
                    );
                }
            }
            let (mut previous, first) = notices.recv().await.unwrap();
            assert_eq!(first.as_deref(), Some(BAD_HELLO));
            loop {
                let (at, published) = notices.recv().await.unwrap();
                assert!(at.duration_since(previous) >= Duration::from_millis(990));
                previous = at;
                if published.as_deref() == Some(BAD_KEY) && notices.is_empty() {
                    break;
                }
            }
            let warnings = warnings
                .0
                .borrow()
                .iter()
                .filter(|line| line.starts_with("Executor link failed:"))
                .cloned()
                .collect::<Vec<_>>();
            let expected = [
                (BAD_KEY, 1),
                (BAD_KEY, 2),
                ("Executor authentication failed", 1),
                ("Executor authentication failed", 2),
                (BAD_KEY, 4),
            ];
            assert_eq!(warnings.len(), expected.len());
            for (line, (message, count)) in warnings.iter().zip(expected) {
                assert!(
                    line.contains(ID)
                        && line.contains(message)
                        && line.contains(&format!("count: {count}")),
                    "{line}"
                );
            }
            manager.dispose().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn logs_failed_connections_alongside_a_ready_executor_without_changing_its_snapshot() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(30), async {
            let warnings = Rc::new(Warnings::default());
            let (_root, manager, _) = fixture_with_logger(
                Rc::new(Runtime::new("local", ExecutorAvailability::Ready)),
                warnings.clone(),
            )
            .await;
            let link = manager.inbound_link(ID).unwrap();
            let address = link.listen(0, "0.0.0.0", None).await.unwrap();
            let mut options = WebSocketLinkOptions::new(LinkRole::Worker, SECRET.into());
            options.no_tls = true;
            let worker = WebSocketLink::new(options).unwrap();
            let ready = Rc::new(Notify::new());
            let _ready = manager.on_availability_changed(Rc::new({
                let ready = ready.clone();
                move |id, state| {
                    if id == ID && state == ExecutorAvailability::Ready {
                        ready.notify_one();
                    }
                }
            }));
            worker.dial(&address).unwrap();
            ready.notified().await;
            let original = link.current().unwrap();
            let (_off, mut errors) = failures(&link);
            let changes = Rc::new(Cell::new(0));
            let _changes = manager.on_changed(Rc::new({
                let changes = changes.clone();
                move || changes.update(|count| count + 1)
            }));
            for correct_key in [false, true] {
                let pending = probe(&address, correct_key);
                if correct_key {
                    pending.ready().await.unwrap();
                    malformed_hello(&pending);
                }
                assert_eq!(errors.recv().await.unwrap().count, 1);
                pending.closed().await;
                assert!(Rc::ptr_eq(&original, &link.current().unwrap()));
                assert!(manager.is_ready(ID));
                assert_eq!(snapshot_error(&manager, ID), None);
                assert_eq!(changes.get(), 0);
            }
            assert_eq!(
                warnings
                    .0
                    .borrow()
                    .iter()
                    .filter(|line| line.starts_with("Executor link failed:"))
                    .count(),
                2
            );
            manager.dispose().await.unwrap();
            worker.dispose().await;
        }))
        .await
        .unwrap();
}

struct Live {
    root: TempDir,
    manager: Rc<ExecutorManager>,
    worker: Rc<WebSocketLink>,
    rpc: Rc<ExecutorRpc>,
    controller_rpc: Rc<ExecutorRpc>,
    id: String,
    inbound: Option<(String, Vec<u8>)>,
}

impl Live {
    async fn start(controller_dials: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = ExecutorConfigStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let factory = Rc::new(Factory::default());
        let manager = ExecutorManager::start_with_test_local(
            ExecutorManagerOptions {
                config,
                remote_factory: factory.clone(),
                resolve_credential: Rc::new(|_, _, _| Box::pin(async { Ok(None) })),
                logger: Rc::new(create_logger("executor-manager-durability-test")),
            },
            Rc::new(Runtime::new("local", ExecutorAvailability::Ready)),
        )
        .await
        .unwrap();
        let inbound = if controller_dials {
            None
        } else {
            Some(manager.create(json!({"direction":"executor-connects","label":"Synthetic worker","noTls":true}), None, None).await.unwrap())
        };
        let secret = inbound.as_ref().map_or(SECRET, |entry| &entry.secret);
        let mut options = WebSocketLinkOptions::new(LinkRole::Worker, secret.into());
        options.no_tls = true;
        let worker = WebSocketLink::new(options).unwrap();
        let (sessions, mut connected) = mpsc::unbounded_channel();
        let _session = worker
            .on_session(Rc::new(move |transport| {
                sessions
                    .send(ExecutorRpc::new(
                        transport,
                        ExecutorRpcContinuity::default(),
                    ))
                    .unwrap();
                Ok(())
            }))
            .unwrap();
        let (id, inbound) = if let Some(configured) = inbound {
            let address = manager
                .inbound_link(&configured.id)
                .unwrap()
                .listen(0, "0.0.0.0", None)
                .await
                .unwrap();
            worker.dial(&address).unwrap();
            let psk = BASE64_URL_SAFE_NO_PAD.decode(configured.secret).unwrap();
            (configured.id, Some((address, psk)))
        } else {
            let address = worker.listen(0, "0.0.0.0", None).await.unwrap();
            let url = executor_connection_url(&address, secret).unwrap();
            let configured = manager.create(json!({"direction":"controller-connects","label":"Synthetic worker","connectionUrl":url,"noTls":true}), None, None).await.unwrap();
            (configured.id, None)
        };
        let ready = Rc::new(Notify::new());
        let _ready = manager.on_availability_changed(Rc::new({
            let ready = ready.clone();
            let id = id.clone();
            move |executor, phase| {
                if phase == ExecutorAvailability::Ready && executor == id {
                    ready.notify_one();
                }
            }
        }));
        let rpc = connected.recv().await.unwrap();
        if !manager.is_ready(&id) {
            ready.notified().await;
        }
        assert!(manager.is_ready(&id));
        let controller_rpc = factory.controller_rpc().unwrap();
        Self {
            root,
            manager,
            worker,
            rpc,
            controller_rpc,
            id,
            inbound,
        }
    }

    async fn dispose(self) {
        self.manager.dispose().await.unwrap();
        self.worker.dispose().await;
    }
}

struct FixedReply;

#[async_trait(?Send)]
impl ControllerCliRoutes for FixedReply {
    async fn invoke(
        &self,
        request: CliHttpRequest,
        context: DelegatedCliContext,
    ) -> Option<CliRouteResponse> {
        assert!(matches!(
            request.operation.as_str(),
            "GET /api/v1/chats/turn-receipt" | "POST /api/v1/chats/stop"
        ));
        context.assert_current().unwrap();
        Some(CliRouteResponse {
            status: 200,
            retry_after: None,
            body: Some(
                stream::iter([Ok(Bytes::from_static(br#"{"private":true}"#))]).boxed_local(),
            ),
        })
    }
}

#[tokio::test]
async fn quiescence_after_handler_settlement_fences_noise_rpc_publication() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(30), async {
            for operation in [
                None,
                Some(("GET /api/v1/chats/turn-receipt", Value::Null)),
                Some(("POST /api/v1/chats/stop", json!({}))),
            ] {
                let live = Live::start(false).await;
                live.manager
                    .update(live.id.clone(), json!({"allowControllerCli":true}), None)
                    .await
                    .unwrap();
                live.manager
                    .set_cli_dispatcher(Rc::new(ControllerCliDispatcher::new(
                        Rc::new(FixedReply),
                        "controller".into(),
                        None,
                        Rc::new(|| false),
                        Rc::new(ActivityTracker::default()),
                    )));
                let quiesced = Rc::new(Cell::new(false));
                live.controller_rpc.wrap_test_handler({
                    let manager = Rc::downgrade(&live.manager);
                    let quiesced = quiesced.clone();
                    move |handler| {
                        Rc::new(move |call, signal, guard, undelivered| {
                            let settled = handler(call, signal, guard, undelivered);
                            let manager = manager.clone();
                            let quiesced = quiesced.clone();
                            Box::pin(async move {
                                let reply = settled.await;
                                assert!(
                                    matches!(reply, Ok(Some(_))),
                                    "handler must succeed before quiescing: {reply:?}"
                                );
                                manager.upgrade().unwrap().quiesce();
                                assert!(!quiesced.replace(true));
                                reply
                            })
                        })
                    }
                });
                let (method, payload, expected) = match operation {
                    None => (
                        RpcMethod::ControllerCliDescribe,
                        Value::Null,
                        ErrorCode::CLI_CONTROLLER_UNAVAILABLE,
                    ),
                    Some((operation, body)) => {
                        let code = if operation.starts_with("POST") {
                            ErrorCode::CLI_OUTCOME_UNKNOWN
                        } else {
                            ErrorCode::CLI_CONTROLLER_UNAVAILABLE
                        };
                        (
                            RpcMethod::ControllerCliRequest,
                            json!({"expectedServerInstanceId":"controller",
                        "http":{"operation":operation,"query":[],"body":body}}),
                            code,
                        )
                    }
                };
                let error = live
                    .rpc
                    .call(
                        "",
                        method,
                        Opaque::from_value(payload),
                        RpcCallOptions::default(),
                    )
                    .await
                    .unwrap_err();
                assert_eq!(as_domain_error(error.as_ref()).unwrap().code, expected);
                assert!(quiesced.get());
                assert!(live.rpc.active());
                live.dispose().await;
            }
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn uncertain_grants_retire_authority_and_prevent_reconnection_in_both_directions() {
    LocalSet::new().run_until(timeout(Duration::from_secs(30), async {
        for controller_dials in [false, true] {
            let live = Live::start(controller_dials).await;
            let manager = &live.manager;
            manager.set_cli_dispatcher(Rc::new(ControllerCliDispatcher::new(
                Rc::new(NoRoutes), "controller".into(), None, Rc::new(|| false), Rc::new(ActivityTracker::default()),
            )));
            let describe = || live.rpc.call("", RpcMethod::ControllerCliDescribe, Opaque::from_value(Value::Null), RpcCallOptions::default());
            let denied = describe().await.unwrap_err();
            assert_eq!(as_domain_error(denied.as_ref()).unwrap().code, ErrorCode::CLI_ACCESS_DENIED);

            let failure = fail_directory_sync(live.root.path());
            let error = manager.update(live.id.clone(), json!({"allowControllerCli":true,"allowExecutorManagement":true}), None).await.err().unwrap();
            drop(failure);
            assert!(matches!(error.downcast_ref(), Some(WriteFileError::Atomic(error)) if error.renamed), "{error}");
            let snapshot = manager.list().into_iter().find(|entry| entry.id == live.id).unwrap();
            assert_eq!(snapshot.availability, ExecutorSnapshotAvailability::Offline);
            assert!(!snapshot.enabled && !snapshot.allow_controller_cli && !snapshot.allow_executor_management);
            assert_eq!(snapshot.last_error.unwrap().code, ErrorCode::EXECUTOR_UNAVAILABLE.as_str());
            assert!(manager.inbound_link(&live.id).is_none());
            assert!(manager.require_executor(&live.id).is_err());
            assert!(describe().await.is_err());
            assert!(manager.is_ready("local"));
            live.dispose().await;
        }
    })).await.unwrap();
}

#[tokio::test]
async fn retained_connections_publish_ready_after_a_disruptive_update_fails_to_persist() {
    LocalSet::new().run_until(timeout(Duration::from_secs(30), async {
        for controller_dials in [false, true] {
            let live = Live::start(controller_dials).await;
            let manager = &live.manager;
            let running = manager.require_executor(&live.id).unwrap();
            let pending = if let Some((address, psk)) = &live.inbound {
                let link = manager.inbound_link(&live.id).unwrap();
                let (report, errors) = failures(&link);
                let pending = open_probe(address, psk.clone());
                pending.ready().await.unwrap();
                Some((pending, errors, report))
            } else {
                None
            };
            let ready = Rc::new(Notify::new());
            let _ready = manager.on_availability_changed(Rc::new({
                let (id, ready) = (live.id.clone(), ready.clone());
                move |executor, phase| {
                    if executor == id && phase == ExecutorAvailability::Ready {
                        ready.notify_one();
                    }
                }
            }));
            let mut gate = hold_rename(&live.root.path().join("executors.json"), 0);
            let update = manager.update(live.id.clone(), json!({"enabled":false}), None);
            (&mut gate.entered).await.unwrap();
            assert!(!manager.is_ready(&live.id));
            assert!(live.rpc.active());
            if let Some((pending, mut errors, _report)) = pending {
                malformed_hello(&pending);
                let failure = errors.recv().await.unwrap();
                assert_eq!(failure.reason.as_deref(), Some("Malformed executor handshake frame"));
                pending.closed().await;
                assert_eq!(snapshot_error(manager, &live.id), None);
            }
            gate.release.send(Err(io::Error::other("Synthetic write failure"))).unwrap();
            let error = update.await.err().unwrap();
            assert!(matches!(error.downcast_ref(), Some(WriteFileError::Atomic(error)) if !error.renamed), "{error}");
            ready.notified().await;
            assert!(manager.is_ready(&live.id) && live.rpc.active());
            assert!(Rc::ptr_eq(&running, &manager.require_executor(&live.id).unwrap()));
            let snapshot = manager.list().into_iter().find(|entry| entry.id == live.id).unwrap();
            assert!(snapshot.enabled && snapshot.last_error.is_none());
            live.dispose().await;
        }
    })).await.unwrap();
}
