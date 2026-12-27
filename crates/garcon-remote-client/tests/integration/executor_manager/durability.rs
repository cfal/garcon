use std::{io, time::Duration};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use bytes::Bytes;
use futures::{StreamExt, stream};
use garcon_base::{
    json_file_store::{
        WriteFileError,
        testing::{fail_directory_sync, hold_rename},
    },
    subscription::Subscription,
};
use garcon_contract::{
    executor_connection_url::executor_connection_url,
    script_permissions::{
        CliDefaults, CliPermissionKey, CliPermissionMode, CliPermissionValue, CliPermissions,
        SetExecutorScriptPermissionsRequest, SetWorkspaceScriptPermissionsRequest,
        WorkspaceScriptPolicySnapshot,
    },
};
use garcon_link::{
    noise_ws::{NoiseClientOptions, NoiseConnection, NoiseMessage, connect_noise_web_socket},
    websocket_link::{EXECUTOR_NOISE_CONTEXT, LinkFailure},
};
use garcon_stores::settings::SettingsStore;
use garcon_test_doubles::{LogLevel, RecordingLogger};
use tempfile::TempDir;
use tokio::{
    sync::{Notify, mpsc},
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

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
            let warnings = Rc::new(RecordingLogger::default());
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
                .messages(LogLevel::Warn)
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
            let warnings = Rc::new(RecordingLogger::default());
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
                    .messages(LogLevel::Warn)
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
    config: Rc<ExecutorConfigStore>,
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
                config: config.clone(),
                remote_factory: factory.clone(),
                credentials: Rc::new(
                    garcon_remote_client::executor_manager::DeniedExecutorCredentials,
                ),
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
            config,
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

impl FixedReply {
    fn response() -> CliRouteResponse {
        CliRouteResponse {
            status: 200,
            retry_after: None,
            body: Some(
                stream::iter([Ok(Bytes::from_static(br#"{"private":true}"#))]).boxed_local(),
            ),
        }
    }
}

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
        Some(Self::response())
    }
}

#[derive(Debug)]
struct AdmittedCliRead {
    signal: CancellationToken,
    release: oneshot::Sender<()>,
}

struct HeldCliRead(mpsc::UnboundedSender<AdmittedCliRead>);

#[async_trait(?Send)]
impl ControllerCliRoutes for HeldCliRead {
    async fn invoke(
        &self,
        request: CliHttpRequest,
        context: DelegatedCliContext,
    ) -> Option<CliRouteResponse> {
        assert_eq!(request.operation.as_str(), "GET /api/v1/chats/turn-receipt");
        assert!(context.permissions().allows(CliPermissionKey::Control));
        context.assert_current().unwrap();
        let (release, wait) = oneshot::channel();
        self.0
            .send(AdmittedCliRead {
                signal: context.signal().clone(),
                release,
            })
            .unwrap();
        wait.await.unwrap();
        Some(FixedReply::response())
    }
}

fn workspace_cli_defaults(
    current: WorkspaceScriptPolicySnapshot,
    cli_defaults: CliDefaults,
) -> SetWorkspaceScriptPermissionsRequest {
    SetWorkspaceScriptPermissionsRequest {
        initial_cli: cli_defaults,
        ..current
    }
}

#[tokio::test]
async fn registration_copies_confirmed_defaults_during_an_unrelated_settings_write() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(30), async {
            let (root, manager, _remote) = fixture().await;
            let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
                .await
                .unwrap();
            manager.set_cli_permission_settings(settings.clone());
            let mut policy = settings.script_policy().unwrap();
            policy.initial_script = policy.local_script.clone();
            policy
                .initial_cli
                .rules
                .insert(CliPermissionKey::Control, CliPermissionValue::Allow);
            let saved = settings.set_script_policy(policy).await.unwrap();
            let mut gate = hold_rename(&root.path().join("project-settings.json"), 0);
            let write = tokio::task::spawn_local({
                let settings = settings.clone();
                async move { settings.set_transcript_search_enabled(true).await }
            });
            (&mut gate.entered).await.unwrap();
            assert!(settings.script_policy_editor().is_none());
            let register = |label: &str| {
                manager.create(
                    json!({"direction":"executor-connects","label":label,"noTls":true}),
                    None,
                    None,
                )
            };
            let created = register("During unrelated write").await.unwrap();
            gate.release.send(Ok(())).unwrap();
            write.await.unwrap().unwrap();
            assert_eq!(created.script, saved.initial_script);
            assert_eq!(
                created.cli_permissions,
                CliPermissions::from_defaults(&saved.initial_cli)
            );

            let mut change = settings.script_policy().unwrap();
            change.initial_cli = CliDefaults::default();
            let failure = fail_directory_sync(root.path());
            assert!(settings.set_script_policy(change).await.is_err());
            drop(failure);
            let count = manager.list().len();
            let error = register("Unconfirmed").await.err().unwrap();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::SCRIPT_POLICY_UNAVAILABLE);
            assert_eq!(error.status, 503);
            assert!(error.retryable);
            assert_eq!(manager.list().len(), count);
            settings.confirm_durability().await.unwrap();
            let recovered = register("Confirmed").await.unwrap();
            assert_eq!(
                recovered.cli_permissions,
                CliPermissions::from_defaults(&CliDefaults::default())
            );
            manager.dispose().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn only_executor_edits_revoke_an_admitted_call_without_replacing_the_link() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(30), async {
            for controller_dials in [false, true] {
                let live = Live::start(controller_dials).await;
                let settings =
                    SettingsStore::open(live.root.path().to_str().unwrap(), Default::default())
                        .await
                        .unwrap();
                let granted = CliDefaults {
                    rules: [(CliPermissionKey::Control, CliPermissionValue::Allow)].into(),
                    ..Default::default()
                };
                settings
                    .set_script_policy(workspace_cli_defaults(
                        settings.script_policy().unwrap(),
                        granted.clone(),
                    ))
                    .await
                    .unwrap();
                live.manager.set_cli_permission_settings(settings.clone());
                let executor = live.config.require(&live.id).unwrap();
                let executor = live
                    .manager
                    .set_script_policy(
                        live.id.clone(),
                        SetExecutorScriptPermissionsRequest {
                            policy_revision: executor.script_policy_revision,
                            script: executor.script,
                            cli_permissions: CliPermissions::from_defaults(&granted),
                            allow_executor_management: false,
                        },
                        Rc::new(|| Ok(())),
                    )
                    .await
                    .unwrap();
                assert_eq!(executor.cli_permissions.mode(), CliPermissionMode::Custom);
                let (send, mut entered) = mpsc::unbounded_channel();
                live.manager
                    .set_cli_dispatcher(Rc::new(ControllerCliDispatcher::new(
                        Rc::new(HeldCliRead(send)),
                        "controller".into(),
                        None,
                        Rc::new(|| false),
                        Rc::new(ActivityTracker::default()),
                    )));
                let describe = || {
                    live.rpc.call(
                        "",
                        RpcMethod::ControllerCliDescribe,
                        Opaque::from_value(Value::Null),
                        RpcCallOptions::default(),
                    )
                };
                let receipt = || {
                    live.rpc.call(
                        "",
                        RpcMethod::ControllerCliRequest,
                        Opaque::from_value(json!({
                            "expectedServerInstanceId":"controller",
                            "http":{
                                "operation":"GET /api/v1/chats/turn-receipt",
                                "query":[["chatId","1787000000000101"]],
                                "body":null,
                            }
                        })),
                        RpcCallOptions::default(),
                    )
                };
                let error = |error: garcon_link::message_session::SessionError| {
                    let error = as_domain_error(error.as_ref()).unwrap();
                    (error.status, error.code)
                };
                assert_eq!(
                    describe().await.unwrap().unwrap().as_value()["defaultExecutorId"],
                    live.id
                );

                let pending = receipt();
                let AdmittedCliRead { signal, release } = entered.recv().await.unwrap();
                let enabled = !settings.feature_settings().transcript_search.enabled;
                let changed = settings
                    .set_transcript_search_enabled(enabled)
                    .await
                    .unwrap();
                assert_eq!(changed.transcript_search.enabled, enabled);
                assert_eq!(settings.script_policy().unwrap().initial_cli, granted);
                assert!(!signal.is_cancelled());
                release.send(()).unwrap();
                let accepted = pending.await.unwrap().unwrap();
                assert_eq!(accepted.as_value()["status"].as_f64(), Some(200.0));
                assert_eq!(accepted.as_value()["body"], json!({"private":true}));

                let pending = receipt();
                let AdmittedCliRead { signal, release } = entered.recv().await.unwrap();
                assert!(!signal.is_cancelled());
                settings
                    .set_script_policy(workspace_cli_defaults(
                        settings.script_policy().unwrap(),
                        CliDefaults::default(),
                    ))
                    .await
                    .unwrap();
                assert!(!signal.is_cancelled());
                live.manager
                    .set_script_policy(
                        live.id.clone(),
                        SetExecutorScriptPermissionsRequest {
                            policy_revision: executor.policy_revision.clone(),
                            script: executor.script,
                            cli_permissions: CliPermissions::default(),
                            allow_executor_management: false,
                        },
                        Rc::new(|| Ok(())),
                    )
                    .await
                    .unwrap();
                assert!(
                    signal.is_cancelled(),
                    "revocation did not cancel the admitted handler"
                );
                assert_eq!(
                    error(pending.await.unwrap_err()),
                    (503, ErrorCode::CLI_CONTROLLER_UNAVAILABLE)
                );
                release.send(()).unwrap();
                assert_eq!(
                    error(describe().await.unwrap_err()),
                    (403, ErrorCode::CLI_ACCESS_DENIED)
                );
                assert_eq!(
                    error(receipt().await.unwrap_err()),
                    (403, ErrorCode::CLI_ACCESS_DENIED)
                );
                assert!(matches!(
                    entered.try_recv(),
                    Err(mpsc::error::TryRecvError::Empty)
                ));
                assert!(live.rpc.active() && live.manager.is_ready(&live.id));
                assert_ne!(
                    live.config
                        .require(&live.id)
                        .unwrap()
                        .script_policy_revision,
                    executor.policy_revision
                );
                live.dispose().await;
            }
        }))
        .await
        .unwrap();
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
