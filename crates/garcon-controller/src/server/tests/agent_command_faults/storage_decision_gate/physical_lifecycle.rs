pub(super) mod collector;
mod idle_delete;

use garcon_base::{
    errors::ErrorInput,
    http_error::json_error_from_unknown,
    panic_containment::test_fault,
    workspace_lease::{AcquireWorkspaceLeaseError, WorkspaceLeaseOptions, acquire_workspace_lease},
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::chat_activity::ChatRunOutcome;
use garcon_http::server_event_wiring::ServerEventWiring;
use garcon_ledger::{
    errors::{LedgerError, safe_fence_diagnostic},
    fault_points,
    sqlite_operations::LedgerResult,
    storage_gate::{IoKind, LoopIoCounts, StorageIoHold},
    store::{LedgerAdmissionError, LedgerKey, LedgerKeyError, PinAcquireError, PinInstalledError},
};
use rusqlite::{Connection, OpenFlags};
use std::{
    io::{BufRead, Write},
    process::Stdio,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::task::JoinHandle;

use super::lifecycle_report::{ShutdownEvidence, ShutdownScenario};
use super::*;

async fn wait_for_io_entry(hold: &mut StorageIoHold) -> Instant {
    timeout(WAIT, hold.entered())
        .await
        .expect("the held lifecycle operation did not enter")
        .expect("the held lifecycle operation dropped its entry receipt")
}

pub(super) struct ServingWitness<T = ()> {
    entered: Instant,
    auth: Duration,
    pong: Duration,
    durable_row_and_fanout: Duration,
    followup: T,
}

pub(super) async fn witness_lifecycle_hold(
    gate: &Gate<'_>,
    view: &TranscriptViewId,
    id: String,
    hold: StorageIoHold,
    before_release: impl Future<Output = ()> + Send + 'static,
) -> (oneshot::Receiver<Instant>, JoinHandle<ServingWitness>) {
    witness_lifecycle_hold_with_followup(gate, view, id, hold, before_release, || Ok(())).await
}

async fn witness_lifecycle_hold_with_followup<T: Send + 'static>(
    gate: &Gate<'_>,
    view: &TranscriptViewId,
    id: String,
    mut hold: StorageIoHold,
    before_release: impl Future<Output = ()> + Send + 'static,
    arm_after: impl FnOnce() -> LedgerResult<T> + Send + 'static,
) -> (oneshot::Receiver<Instant>, JoinHandle<ServingWitness<T>>) {
    let client = gate.client.clone();
    let view = view.as_str().to_owned();
    let key = gate.store.capture_chat_key(HEALTHY_CHAT).unwrap();
    let pin = gate.store.pin_installed(&key).unwrap();
    let before = gate.store.high_watermark(HEALTHY_CHAT).unwrap().ordinal;
    drop(pin);
    let database = gate.database(HEALTHY_CHAT);
    let (ready, receive_ready) = oneshot::channel();
    let (entered_io, receive_entry) = oneshot::channel();
    let driver = tokio::spawn(on_driver(async move {
        let (mut subscriber, mut ping) = timeout(WAIT, async {
            tokio::join!(
                client.subscribe(HEALTHY_CHAT, &view, before),
                client.socket()
            )
        })
        .await
        .expect("lifecycle witness sockets did not become ready");
        ready.send(()).unwrap();
        let entered = wait_for_io_entry(&mut hold).await;
        entered_io.send(entered).unwrap();
        let (auth, pong, durable_row_and_fanout) = timeout(SOCKET_TIMEOUT, async {
            tokio::join!(
                measure(async {
                    let reply = client.request("GET", "auth/user", Value::Null).await;
                    assert_eq!(reply["user"]["username"], "storage-gate");
                }),
                measure(async {
                    ping.send(json!({"type": "ws-ping", "clientRequestId": id, "sentAt": 0}))
                        .await;
                    let reply = ping.next_matching(&["ws-pong", "ws-fault"]).await;
                    assert_eq!(reply["type"], "ws-pong", "{reply}");
                    assert_eq!(reply["clientRequestId"], id);
                }),
                measure(async {
                    let ordinal = client.append(HEALTHY_CHAT, &view, &id).await;
                    assert_eq!(ordinal, before + 1);
                    let event = subscriber.next_matching(&["chat-messages"]).await;
                    assert_eq!(
                        wire::check_frame(&event, HEALTHY_CHAT, &view, ordinal),
                        wire::row_content(&id),
                    );
                    let read =
                        Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
                            .unwrap();
                    wire::verify_rows(&read, &view, &[(ordinal, id.clone())]);
                    read.close().unwrap();
                })
            )
        })
        .await
        .expect("a serving witness did not complete with lifecycle I/O held");
        timeout(WAIT, before_release)
            .await
            .expect("the lifecycle ordering assertion did not settle while held");
        let followup = arm_after().expect("could not arm the next physical operation");
        hold.release();
        ServingWitness {
            entered,
            auth,
            pong,
            durable_row_and_fanout,
            followup,
        }
    }));
    timeout(WAIT, receive_ready).await.unwrap().unwrap();
    (receive_entry, driver)
}

async fn measure(action: impl Future<Output = ()>) -> Duration {
    let started = Instant::now();
    action.await;
    started.elapsed()
}

pub(super) async fn start_managed_controller(root: &Path, cache_size: usize) -> Controller {
    start_managed_with_logs(root, cache_size, Logs::default()).await
}

pub(super) async fn start_managed_with_logs(
    root: &Path,
    cache_size: usize,
    logs: Logs,
) -> Controller {
    start_managed(root, cache_size, logs, |local| local).await
}

async fn start_managed(
    root: &Path,
    cache_size: usize,
    logs: Logs,
    configure: impl FnOnce(Local) -> Local,
) -> Controller {
    start_managed_with_provider(
        root,
        cache_size,
        logs,
        &Rc::new(Provider::default()),
        configure,
    )
    .await
}

pub(super) async fn start_managed_with_provider(
    root: &Path,
    cache_size: usize,
    logs: Logs,
    provider: &Rc<Provider>,
    configure: impl FnOnce(Local) -> Local,
) -> Controller {
    let mut config = config(root);
    config.project_base_path = root.to_str().unwrap().into();
    let local = configure(Local::new(config.project_base_path.clone(), provider))
        .with_agent(&Rc::new(Provider::default()), "codex");
    let mut resources = ControllerResources::default();
    resources.test.ledger_connection_cache_size = Some(cache_size);
    Controller::start_with_resources(
        config,
        async move |_| Ok(Some(Rc::new(local) as Rc<dyn ExecutionRuntimeApi>)),
        resources,
        Rc::new(logs),
        bind_listener,
    )
    .await
    .unwrap()
}

pub(super) async fn serving_gate<'a>(controller: &'a Controller, root: &'a Path) -> Gate<'a> {
    let commands = &controller.chats().execution.start_commands;
    Gate {
        controller,
        root,
        store: commands.transcript_store.clone(),
        ledger: commands.transcript_service.clone(),
        recorder: Recorder::covering(root),
        client: Client::register(controller.address).await,
        logs: Logs::default(),
    }
}

pub(super) async fn seed_writer(gate: &Gate<'_>, id: &str) -> (LedgerKey, TranscriptViewId) {
    let view = gate.seed(id).await;
    (gate.store.capture_chat_key(id).unwrap(), view)
}

pub(super) async fn fail_delete_at_trash_rename(gate: &Gate<'_>, id: &str) {
    let database = gate.database(id);
    let trash = database.parent().unwrap().parent().unwrap().join(".trash");
    let mut hold = gate.store.hold_next_trash_rename_for_test(id).unwrap();
    let driver = tokio::spawn(on_driver(async move {
        wait_for_io_entry(&mut hold).await;
        tokio::fs::remove_dir(trash).await.unwrap();
        hold.release();
    }));
    let (status, body) = timeout(
        WAIT,
        gate.client
            .exchange("DELETE", "chats", json!({"chatId": id})),
    )
    .await
    .unwrap();
    driver.await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["success"], true);
    assert!(
        database.is_file(),
        "failed rename did not retain its source"
    );
    let receipts = gate.recorder.take_io();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].kind, IoKind::TrashRename);
    assert!(!receipts[0].success, "trash rename did not fail");
    assert!(gate.controller.chats().registry().get_chat(id).is_none());
    assert!(gate.controller.chats().ownership.has_pending(id));
    assert!(matches!(
        gate.store.capture_chat_key(id),
        Err(LedgerKeyError::Admission(LedgerAdmissionError::Retired))
    ));
}

#[tokio::test]
async fn startup_replays_the_failed_rename_before_same_id_can_be_seeded() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (_, old_view) = seed_writer(&gate, CHAT).await;
            let old_path = gate.database(CHAT);
            fail_delete_at_trash_rename(&gate, CHAT).await;
            controller.shutdown().await.unwrap();

            let controller = start_managed_controller(root.path(), 10).await;
            controller
                .chats()
                .ownership
                .wait_for_provider_cleanup()
                .await;
            assert!(!controller.chats().ownership.has_pending(CHAT));
            assert!(!old_path.exists());
            let store = &controller.chats().execution.start_commands.transcript_store;
            let target = store.reserve_prospective_chat(CHAT).await.unwrap();
            let pin = store.ensure_open_pinned(target.key()).await.unwrap();
            assert!(
                store
                    .current_view_for_pin(target.key(), &pin)
                    .unwrap()
                    .is_none()
            );
            let new_view = store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            assert_ne!(old_view, new_view.view_id);
            assert!(old_path.is_file());
            assert!(store.current_rows(CHAT).unwrap().is_empty());
            drop(pin);
            drop(target);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn startup_retires_the_bootstrapped_key_for_a_prepared_delete() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            seed_writer(&gate, CHAT).await;
            let registry = controller.chats().registry().path().to_owned();
            let before_removal = tokio::fs::read(&registry).await.unwrap();
            let ledger = gate.database(CHAT);
            fail_delete_at_trash_rename(&gate, CHAT).await;
            controller.shutdown().await.unwrap();

            tokio::fs::write(registry, before_removal).await.unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            assert!(controller.chats().registry().get_chat(CHAT).is_none());
            assert!(!ledger.exists());
            controller
                .chats()
                .ownership
                .wait_for_provider_cleanup()
                .await;
            assert!(!controller.chats().ownership.has_pending(CHAT));
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn delete_success_keeps_a_refused_writer_fenced_until_shutdown_and_replay() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let controller = start_managed_controller(root.path(), 10).await;
            let _recorder = Recorder::install(root.path());
            let gate = serving_gate(&controller, root.path()).await;
            let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
            let (key, _) = seed_writer(&gate, CHAT).await;
            let pin = gate.store.pin_installed(&key).unwrap();
            let statement = gate.store.hold_writer_statement_for_test(CHAT).unwrap();
            drop(pin);
            let database = gate.database(CHAT);
            let hold = gate.store.hold_next_physical_close_for_test(CHAT).unwrap();
            let (entered, driver) = witness_lifecycle_hold(
                &gate,
                &healthy,
                "refused-delete-close".into(),
                hold,
                ready(()),
            )
            .await;
            let delete = gate
                .client
                .exchange("DELETE", "chats", json!({"chatId": CHAT}));
            let (reply, entered, witnessed) =
                timeout(WAIT, async { tokio::join!(delete, entered, driver) })
                    .await
                    .unwrap();
            entered.unwrap();
            witnessed.unwrap();
            assert_eq!(reply.0, 200, "{}", reply.1);
            assert_eq!(reply.1["success"], true);
            let receipts = gate.recorder.take_io();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].kind, IoKind::PhysicalClose);
            assert!(!receipts[0].success);
            assert!(controller.chats().registry().get_chat(CHAT).is_none());
            assert!(controller.chats().ownership.has_pending(CHAT));
            assert!(gate.store.probe_existing_pinned(&key).await.is_err());
            assert!(gate.store.reserve_prospective_chat(CHAT).await.is_err());
            assert!(database.is_file());
            drop(statement);
            controller.shutdown().await.unwrap();

            let controller = start_managed_controller(root.path(), 10).await;
            controller
                .chats()
                .ownership
                .wait_for_provider_cleanup()
                .await;
            assert!(!controller.chats().ownership.has_pending(CHAT));
            assert!(!database.exists());
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn idle_eviction_retires_the_unpinned_writer_without_stalling_serving() {
    const PRESSURE_CHAT: &str = "1111111111111120";
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let before = recorder.loop_io();
            let controller = start_managed_controller(root.path(), 1).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (healthy_key, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
            let healthy_pin = gate.store.pin_installed(&healthy_key).unwrap();
            let (victim, view) = seed_writer(&gate, CHAT).await;
            let (checked, check) = oneshot::channel();
            let hold = gate.store.hold_next_physical_close_for_test(CHAT).unwrap();
            let (entered, witness) =
                witness_lifecycle_hold(&gate, &healthy, "idle-eviction".into(), hold, async move {
                    check.await.unwrap()
                })
                .await;

            seed_writer(&gate, PRESSURE_CHAT).await;
            timeout(WAIT, entered).await.unwrap().unwrap();
            let mut reopened = Box::pin(gate.store.probe_existing_pinned(&victim));
            assert!(futures::poll!(&mut reopened).is_pending());
            assert_eq!(
                gate.store
                    .existing_current_view(CHAT)
                    .unwrap()
                    .unwrap()
                    .view_id,
                view,
            );
            checked.send(()).unwrap();
            let witness = witness.await.unwrap();
            let pin = timeout(WAIT, reopened).await.unwrap().unwrap().unwrap();
            assert_eq!(gate.store.high_watermark(CHAT).unwrap().view_id, view);
            drop(pin);
            drop(healthy_pin);
            assert_completed_hold(&recorder, before, IoKind::PhysicalClose, witness);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn pin_close_failure_keeps_generic_and_row_error_responses_distinct() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let _recorder = Recorder::install(root.path());
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (key, view) = seed_writer(&gate, CHAT).await;
            let pin = gate.store.pin_installed(&key).unwrap();
            let statement = gate.store.hold_writer_statement_for_test(CHAT).unwrap();
            drop(pin);
            assert!(gate.ledger.close_managed_chat(CHAT).await.is_err());

            assert!(matches!(
                gate.ledger.pin_installed(&key),
                Err(PinInstalledError::Fenced { chat_id, .. }) if chat_id == CHAT
            ));
            let erased = gate.ledger.open_producer(CHAT, AGENT).err().unwrap();
            assert!(matches!(
                erased.downcast_ref(),
                Some(LedgerError::Fenced { chat_id, .. }) if chat_id == CHAT
            ));
            assert_eq!(
                safe_fence_diagnostic(erased.as_ref()).cause_code,
                "SQLITE_BUSY"
            );
            let response =
                json_error_from_unknown(ErrorInput::Error(erased.as_ref()), None, None, None);
            let body: Value = garcon_js::json::from_slice(response.body()).unwrap();
            assert_eq!(response.status().as_u16(), 500);
            assert_eq!(body["errorCode"], "INTERNAL_ERROR");
            assert_eq!(body["error"], "Internal server error");

            let (status, body) = gate
                .client
                .append_reply(CHAT, view.as_str(), "close-fence")
                .await;
            assert_eq!(status, 422, "{body}");
            assert_eq!(body["errorCode"], "TRANSCRIPT_UNAVAILABLE");
            assert_eq!(body["retryable"], false);

            drop(statement);
            gate.ledger.close_managed_chat(CHAT).await.unwrap();
            assert!(matches!(
                gate.ledger.pin_installed(&key),
                Err(PinInstalledError::Admission(
                    LedgerAdmissionError::NotInstalled
                ))
            ));
            let erased = gate.ledger.open_producer(CHAT, AGENT).err().unwrap();
            assert_eq!(
                erased.downcast_ref(),
                Some(&LedgerAdmissionError::NotInstalled)
            );
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn explicit_last_close_joins_after_its_waiter_is_cancelled() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let before = recorder.loop_io();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
            let (key, view) = seed_writer(&gate, CHAT).await;
            let (checked, check) = oneshot::channel();
            let hold = gate.store.hold_next_physical_close_for_test(CHAT).unwrap();
            let (entered, witness) = witness_lifecycle_hold(
                &gate,
                &healthy,
                "explicit-last-close".into(),
                hold,
                async move { check.await.unwrap() },
            )
            .await;
            let mut close = Box::pin(gate.ledger.close_managed_chat(CHAT));
            assert!(futures::poll!(&mut close).is_pending());
            timeout(WAIT, entered).await.unwrap().unwrap();
            drop(close);

            let mut reopened = Box::pin(gate.store.probe_existing_pinned(&key));
            assert!(futures::poll!(&mut reopened).is_pending());
            assert!(matches!(
                gate.store.pin_installed(&key),
                Err(PinInstalledError::Admission(
                    LedgerAdmissionError::CheckoutBusy
                ))
            ));
            checked.send(()).unwrap();
            let witness = witness.await.unwrap();
            let pin = timeout(WAIT, reopened).await.unwrap().unwrap().unwrap();
            assert_eq!(
                gate.store
                    .current_view_for_pin(&key, &pin)
                    .unwrap()
                    .unwrap()
                    .view_id,
                view,
            );
            drop(pin);
            assert_completed_hold(&recorder, before, IoKind::PhysicalClose, witness);
            controller.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn delete_keeps_same_id_fenced_through_reader_join_and_trash_rename() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let before = recorder.loop_io();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (_, healthy) = seed_writer(&gate, HEALTHY_CHAT).await;
            let (old_key, old_view) = seed_writer(&gate, CHAT).await;
            let pin = gate.store.pin_installed(&old_key).unwrap();
            let row = LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Synthetic row".into(),
                    detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(
                        json!({"type": "text"}).into(),
                    ),
                },
            };
            gate.store.append(CHAT, &old_view, &vec![row; 257]).unwrap();
            let (reader, release_reader) =
                hold_activity_reader(gate.store.clone(), CHAT.into(), old_view.clone()).await;
            drop(pin);

            let hold = gate.store.hold_next_trash_rename_for_test(CHAT).unwrap();
            let (checked, check) = oneshot::channel();
            let (mut entered, witness) = witness_lifecycle_hold(
                &gate,
                &healthy,
                "delete-and-recreate".into(),
                hold,
                async move { check.await.unwrap() },
            )
            .await;
            let mut delete = Box::pin(gate.client.exchange("DELETE", "chats", json!({"chatId": CHAT})));
            tokio::select! {
                result = &mut delete => panic!("DELETE returned with the reader alive: {result:?}"),
                result = &mut entered => panic!("Trash rename entered with the reader alive: {result:?}"),
                result = timeout(WAIT, async {
                    while gate.store.capture_chat_key(CHAT).is_ok() {
                        tokio::task::yield_now().await;
                    }
                }) => result.unwrap(),
            }
            assert!(gate.store.register_chat_key(CHAT).is_err());
            assert!(gate.store.reserve_prospective_chat(CHAT).await.is_err());
            assert_eq!(
                gate.store.last_run_outcome(CHAT, &old_view).await.unwrap_err().to_string(),
                "Ledger activity read was retired",
            );
            release_reader.release();
            assert!(timeout(WAIT, reader).await.unwrap().unwrap().is_err());

            tokio::select! {
                result = &mut delete => panic!("DELETE returned before the rename: {result:?}"),
                result = timeout(WAIT, entered) => { result.unwrap().unwrap(); },
            }
            #[cfg(windows)]
            assert_sqlite_handle_released(&gate.database(CHAT));
            assert!(gate.database(CHAT).is_file());
            assert!(gate.store.register_chat_key(CHAT).is_err());
            assert!(gate.store.reserve_prospective_chat(CHAT).await.is_err());
            drop(delete);
            checked.send(()).unwrap();
            let witness = witness.await.unwrap();
            timeout(WAIT, async {
                while controller.chats().ownership.has_pending(CHAT) {
                    tokio::task::yield_now().await;
                }
            }).await.expect("the admitted delete did not finish after disconnect");
            assert_completed_hold(&recorder, before, IoKind::TrashRename, witness);
            assert!(!gate.database(CHAT).exists());
            let (successor, view) = seed_writer(&gate, CHAT).await;
            assert!(successor != old_key);
            assert_ne!(view, old_view);
            assert!(matches!(
                gate.store.probe_existing_pinned(&old_key).await,
                Err(PinAcquireError::Admission(LedgerAdmissionError::Retired))
            ));
            let pin = gate.store.pin_installed(&successor).unwrap();
            assert_eq!(gate.store.high_watermark(CHAT).unwrap().ordinal, 1);
            drop(pin);
            let (status, result) = gate
                .client
                .exchange("DELETE", "chats", json!({"chatId": CHAT}))
                .await;
            assert_eq!(status, 200, "{result}");
            assert!(!gate.database(CHAT).exists());
            controller.shutdown().await.unwrap();
        })
        .await;
}

pub(super) fn assert_completed_hold(
    recorder: &Recorder,
    before: LoopIoCounts,
    kind: IoKind,
    witness: ServingWitness,
) {
    let receipts = recorder.take_io();
    assert_eq!(receipts.len(), 1);
    let receipt = &receipts[0];
    assert_eq!(receipt.kind, kind);
    assert!(receipt.success);
    assert!(receipt.entered_us <= receipt.completed_us);
    assert!(
        witness.entered.elapsed()
            >= witness
                .auth
                .max(witness.pong)
                .max(witness.durable_row_and_fanout)
    );
    let loop_io = recorder.loop_io();
    assert_eq!(
        loop_io.lifecycle_sqlite_on_loop,
        before.lifecycle_sqlite_on_loop
    );
    assert_eq!(loop_io.closes_on_loop, before.closes_on_loop);
    assert_eq!(loop_io.handle_drops_on_loop, before.handle_drops_on_loop);
}

pub(super) type ActivityReader = JoinHandle<LedgerResult<Option<ChatRunOutcome>>>;

pub(super) async fn hold_activity_reader(
    store: Rc<TranscriptLedgerStore>,
    chat: String,
    view: TranscriptViewId,
) -> (ActivityReader, test_fault::Gate) {
    let mut page_hold = test_fault::hold(
        fault_points::ACTIVITY_BETWEEN_PAGES,
        &store.ledger_directory_for_test(&chat),
    );
    let reader =
        tokio::task::spawn_local(async move { store.last_run_outcome(&chat, &view).await });
    timeout(WAIT, page_hold.entered())
        .await
        .expect("activity reader did not enter with its SQLite handle");
    (reader, page_hold)
}

async fn assert_lease_held(workspace: &Path) {
    let result = timeout(
        WAIT,
        acquire_workspace_lease(
            workspace,
            WorkspaceLeaseOptions {
                retries: Some(0),
                ..WorkspaceLeaseOptions::default()
            },
        ),
    )
    .await
    .expect("competing lease claimant did not return");
    match result {
        Err(AcquireWorkspaceLeaseError::InUse(_)) => {}
        Ok(lease) => {
            lease.release().await.unwrap();
            panic!("workspace was claimed before physical ledger settlement");
        }
        Err(error) => panic!("competing lease claimant failed for another reason: {error}"),
    }
}

fn witness_shutdown_hold(
    workspace: PathBuf,
    mut hold: StorageIoHold,
    after_shutdown_state: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<(Instant, Instant, Instant)> {
    tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        LocalSet::new().block_on(&runtime, async move {
            let entered = wait_for_io_entry(&mut hold).await;
            timeout(WAIT, after_shutdown_state)
                .await
                .expect("shutdown did not reach the requested state while retirement was held");
            assert_lease_held(&workspace).await;
            let denied = Instant::now();
            tokio::time::sleep(Duration::from_millis(1)).await;
            let released = Instant::now();
            hold.release();
            (entered, denied, released)
        })
    })
}

async fn register_startup_chat(workspace: &Path, cwd: &Path) {
    tokio::fs::create_dir_all(workspace).await.unwrap();
    crate::workspace_version::open_workspace(workspace)
        .await
        .unwrap();
    let registry = ChatRegistry::open(workspace).await.unwrap();
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(HEALTHY_CHAT).unwrap(),
        AGENT.into(),
        MODEL.into(),
        cwd.to_str().unwrap().into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.agent_ownership_epoch = "synthetic-startup".into();
    assert!(registry.add_chat(entry).unwrap());
    registry.flush().await.unwrap();
}

async fn start_managed_without_binding(
    config: ServerConfig,
) -> Result<Controller, Box<dyn std::error::Error>> {
    let resources = ControllerResources::default();
    Controller::start_with_resources(
        config,
        async |_| Ok(None),
        resources,
        Rc::new(create_logger("server")),
        async |_| panic!("exceptional startup reached listener bind"),
    )
    .await
}

#[tokio::test]
async fn failed_startup_keeps_installed_writer_and_workspace_lease_until_physical_close() {
    LocalSet::new().run_until(startup_unwind_evidence()).await;
}

pub(super) async fn startup_unwind_evidence() -> ShutdownEvidence {
    let root = tempfile::tempdir().unwrap();
    let recorder = Recorder::install(root.path());
    let config = config(root.path());
    let workspace = PathBuf::from(&config.workspace_dir);
    register_startup_chat(&workspace, root.path()).await;
    let ledger_root = workspace.join("transcript-ledgers");
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(&ledger_root.to_string_lossy(), Default::default())
            .unwrap(),
    );
    store
        .with_pin_for_test(HEALTHY_CHAT, |pinned| {
            pinned.initialize_current_view(
                HEALTHY_CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
        })
        .await
        .unwrap();
    store.close_for_test().await.unwrap();
    let hold = store
        .hold_next_physical_close_for_test(HEALTHY_CHAT)
        .unwrap();
    drop(store);

    tokio::fs::write(workspace.join("agent-ownership-journal.json"), b"{broken")
        .await
        .unwrap();
    let _controller_loop = recorder.mark_controller_loop();
    let before = recorder.loop_io();
    let witness = witness_shutdown_hold(workspace.clone(), hold, ready(()));
    let startup = start_managed_without_binding(config);
    let (result, witnessed) = timeout(WAIT, async { tokio::join!(startup, witness) })
        .await
        .expect("startup did not finish after releasing the physical close");
    let (entered, denied, released) = witnessed.unwrap();
    let error = result.err().expect("startup accepted the invalid journal");
    assert!(
        error.to_string().contains("agent-ownership-journal.json"),
        "{error}"
    );
    let retired = observed_physical_close(&recorder, true).await;
    let after = recorder.loop_io();
    assert_eq!(after.closes_on_loop, before.closes_on_loop);
    assert_eq!(after.handle_drops_on_loop, before.handle_drops_on_loop);
    let db = ledger_root.join(HEALTHY_CHAT).join("ledger-v4.sqlite");
    let (acquired, reopened) =
        claim_and_reopen(&workspace, &db, WorkspaceLeaseOptions::default()).await;
    ShutdownEvidence {
        scenario: ShutdownScenario::StartupUnwind,
        entered,
        denied,
        released,
        retired,
        acquired,
        reopened,
    }
}

#[tokio::test]
async fn cancelled_shutdown_waiter_does_not_release_the_workspace_lease() {
    LocalSet::new()
        .run_until(shutdown_writer_evidence(true))
        .await;
}

pub(super) async fn shutdown_writer_evidence(cancel_waiter: bool) -> ShutdownEvidence {
    let root = tempfile::tempdir().unwrap();
    let workspace = config(root.path()).workspace_dir;
    let recorder = Recorder::install(root.path());
    let _loop_marker = recorder.mark_controller_loop();
    let controller = start_managed_controller(root.path(), 10).await;
    let gate = serving_gate(&controller, root.path()).await;
    seed_writer(&gate, CHAT).await;
    let db = gate.database(CHAT);
    let mut hold = gate.store.hold_next_physical_close_for_test(CHAT).unwrap();
    let address = controller.address;
    drop(gate);

    let (entered, entrance) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let driver = tokio::spawn(on_driver(async move {
        entered.send(wait_for_io_entry(&mut hold).await).unwrap();
        timeout(WAIT, released).await.unwrap().unwrap();
        let released = Instant::now();
        hold.release();
        released
    }));
    let shutdown = tokio::task::spawn_local(controller.shutdown());
    let entered = timeout(WAIT, entrance).await.unwrap().unwrap();
    let shutdown = if cancel_waiter {
        shutdown.abort();
        assert!(
            matches!(timeout(WAIT, shutdown).await.unwrap(), Err(error) if error.is_cancelled())
        );
        None
    } else {
        assert!(!shutdown.is_finished());
        Some(shutdown)
    };
    assert!(
        timeout(WAIT, tokio::net::TcpStream::connect(address))
            .await
            .unwrap()
            .is_err()
    );
    assert_lease_held(&workspace).await;
    let denied = Instant::now();
    tokio::time::sleep(Duration::from_millis(1)).await;
    release.send(()).unwrap();
    let released = driver.await.unwrap();
    let retired = observed_physical_close(&recorder, true).await;
    if let Some(shutdown) = shutdown {
        timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap();
    }
    let (acquired, reopened) =
        claim_and_reopen(&workspace, &db, WorkspaceLeaseOptions::default()).await;
    let scenario = if cancel_waiter {
        ShutdownScenario::DroppedWaiter
    } else {
        ShutdownScenario::Normal
    };
    ShutdownEvidence {
        scenario,
        entered,
        denied,
        released,
        retired,
        acquired,
        reopened,
    }
}

async fn observed_physical_close(recorder: &Recorder, success: bool) -> Instant {
    timeout(WAIT, async {
        loop {
            let receipts = recorder.take_io();
            if !receipts.is_empty() {
                let [receipt]: [_; 1] = receipts
                    .try_into()
                    .ok()
                    .expect("one physical close receipt");
                assert_eq!(receipt.kind, IoKind::PhysicalClose);
                assert_eq!(receipt.success, success);
                assert!(!receipt.entered_on_loop);
                return Instant::now();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("physical ledger close did not settle")
}

async fn claim_and_reopen(
    workspace: &Path,
    db: &Path,
    options: WorkspaceLeaseOptions,
) -> (Instant, Instant) {
    let successor = timeout(WAIT, acquire_workspace_lease(workspace, options))
        .await
        .expect("a new controller could not claim the drained workspace")
        .unwrap();
    let acquired = Instant::now();
    #[cfg(windows)]
    assert_sqlite_handle_released(db);
    let db = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let version: i64 = db
        .query_row("PRAGMA schema_version", [], |row| row.get(0))
        .unwrap();
    assert!(version > 0);
    db.close().unwrap();
    let reopened = Instant::now();
    successor.release().await.unwrap();
    (acquired, reopened)
}

#[tokio::test]
async fn an_undrained_shutdown_holds_the_workspace_until_process_exit() {
    LocalSet::new()
        .run_until(terminal_close_failure_evidence())
        .await;
}

pub(super) async fn terminal_close_failure_evidence() -> ShutdownEvidence {
    const CHILD_ROOT: &str = "GARCON_PHYSICAL_DRAIN_TEST_ROOT";
    const ENTERED: &str = "undrained-shutdown-entered-close";
    const READY: &str = "undrained-shutdown-error-dropped";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let recorder = Recorder::install(&root);
        let _loop_marker = recorder.mark_controller_loop();
        let controller = start_managed_controller(&root, 10).await;
        let gate = serving_gate(&controller, &root).await;
        let (key, _) = seed_writer(&gate, CHAT).await;
        let pin = gate.store.pin_installed(&key).unwrap();
        let _refused = gate.store.hold_writer_statement_for_test(CHAT).unwrap();
        drop(pin);
        let mut hold = gate.store.hold_next_physical_close_for_test(CHAT).unwrap();
        let driver = tokio::spawn(on_driver(async move {
            wait_for_io_entry(&mut hold).await;
            shutdown_child_barrier(ENTERED, "close");
            hold.release();
        }));
        let error = controller.shutdown().await.unwrap_err();
        driver.await.unwrap();
        observed_physical_close(&recorder, false).await;
        assert!(
            error
                .to_string()
                .starts_with("Managed ledger is not physically drained")
        );
        drop(error);
        shutdown_child_barrier(READY, "exit");
        std::process::exit(1);
    }

    let root = tempfile::tempdir().unwrap();
    let workspace = config(root.path()).workspace_dir;
    let test = concat!(
        module_path!(),
        "::an_undrained_shutdown_holds_the_workspace_until_process_exit"
    )
    .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
    .unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--include-ignored", "--exact", test, "--nocapture"])
        .env(CHILD_ROOT, root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut input = child.stdin.take().unwrap();
    async fn wait_for_child(
        lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
        marker: &str,
    ) -> Instant {
        timeout(WAIT, async {
            loop {
                let line = lines
                    .next_line()
                    .await
                    .unwrap()
                    .expect("child exited without reporting undrained shutdown");
                if line.contains(marker) {
                    return Instant::now();
                }
            }
        })
        .await
        .expect("terminal shutdown child did not reach its boundary")
    }
    let entered = wait_for_child(&mut lines, ENTERED).await;
    input.write_all(b"close\n").await.unwrap();
    let error_dropped = wait_for_child(&mut lines, READY).await;
    assert_lease_held(&workspace).await;
    let denied = Instant::now();
    tokio::time::sleep(Duration::from_millis(1)).await;
    let released = Instant::now();
    input.write_all(b"exit\n").await.unwrap();
    drop(input);
    let exit = timeout(WAIT, child.wait()).await.unwrap().unwrap();
    assert_eq!(exit.code(), Some(1));
    let retired = Instant::now();

    let db = workspace
        .join("transcript-ledgers")
        .join(CHAT)
        .join("ledger-v4.sqlite");
    let (acquired, reopened) = claim_and_reopen(
        &workspace,
        &db,
        WorkspaceLeaseOptions {
            stale_after: Some(Duration::from_secs(2)),
            ..Default::default()
        },
    )
    .await;
    ShutdownEvidence {
        scenario: ShutdownScenario::TerminalCloseFailure { error_dropped },
        entered,
        denied,
        released,
        retired,
        acquired,
        reopened,
    }
}

pub(super) async fn capture_shutdown(mut save: impl FnMut(ShutdownEvidence)) {
    save(shutdown_writer_evidence(false).await);
    save(shutdown_writer_evidence(true).await);
    save(startup_unwind_evidence().await);
    save(terminal_close_failure_evidence().await);
}

fn shutdown_child_barrier(marker: &str, command: &str) {
    println!("{marker}");
    std::io::stdout().flush().unwrap();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).unwrap();
    assert_eq!(line.trim(), command);
}

#[tokio::test]
async fn shutdown_admits_the_cold_probe_for_already_committed_fanout() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (key, view) = seed_writer(&gate, CHAT).await;
            let wiring = controller.chats().wiring_for_test().clone();
            let (at_barrier, barrier) = oneshot::channel();
            let (release_fanout, released) = oneshot::channel();
            wiring.schedule_chat_task_for_test(CHAT, async move {
                at_barrier.send(()).unwrap();
                released.await.unwrap();
                Ok(())
            });
            timeout(WAIT, barrier).await.unwrap().unwrap();
            assert_eq!(gate.client.append(CHAT, view.as_str(), "shutdown-fanout").await, 2);
            gate.store.evict_if_idle(&key).await.unwrap();
            assert!(gate.store.pin_installed(&key).is_err());
            let mut hold = gate.store.hold_next_cold_open_for_test(CHAT).unwrap();
            let workspace = config(root.path()).workspace_dir;
            drop(gate);

            let mut shutdown = Box::pin(controller.shutdown());
            assert!(futures::poll!(&mut shutdown).is_pending());
            release_fanout.send(()).unwrap();
            tokio::select! {
                result = &mut shutdown => panic!("shutdown settled before the fanout probe: {result:?}"),
                _ = wait_for_io_entry(&mut hold) => {}
            }
            assert_lease_held(&workspace).await;
            hold.release();
            timeout(WAIT, shutdown).await.unwrap().unwrap();
            let receipts = recorder.take_io();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].kind, IoKind::ColdOpen);
            assert!(receipts[0].success);
        })
        .await;
}

async fn hold_chat_fanout(wiring: &Rc<ServerEventWiring>) -> oneshot::Sender<()> {
    timeout(WAIT, wiring.wait_for_idle())
        .await
        .unwrap()
        .unwrap();
    let (at_barrier, barrier) = oneshot::channel();
    let (release_fanout, released) = oneshot::channel();
    wiring.schedule_chat_task_for_test(CHAT, async move {
        at_barrier.send(()).unwrap();
        released.await.unwrap();
        Ok(())
    });
    timeout(WAIT, barrier).await.unwrap().unwrap();
    release_fanout
}

async fn append_and_evict(gate: &Gate<'_>, key: &LedgerKey, view: &str, text: &str) {
    assert_eq!(gate.client.append(CHAT, view, text).await, 2);
    gate.store.evict_if_idle(key).await.unwrap();
    assert!(gate.store.pin_installed(key).is_err());
}

#[tokio::test]
async fn fanout_settles_cleanly_when_delete_retires_its_held_cold_probe() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (key, view) = seed_writer(&gate, CHAT).await;
            let wiring = controller.chats().wiring_for_test().clone();
            let release_fanout = hold_chat_fanout(&wiring).await;
            append_and_evict(&gate, &key, view.as_str(), "retired-fanout").await;
            let mut hold = gate.store.hold_next_cold_open_for_test(CHAT).unwrap();
            release_fanout.send(()).unwrap();
            wait_for_io_entry(&mut hold).await;

            let mut removing = Box::pin(collector::delete(&gate, CHAT));
            tokio::select! {
                () = &mut removing => panic!("DELETE finished during the held fanout probe"),
                fenced = timeout(WAIT, collector::wait_for_delete_fence(&gate)) => fenced.unwrap(),
            }
            hold.release();
            timeout(WAIT, removing).await.unwrap();
            timeout(WAIT, wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                gate.store.probe_existing_pinned(&key).await,
                Err(PinAcquireError::Admission(LedgerAdmissionError::Retired))
            ));
            drop(gate);
            timeout(WAIT, controller.shutdown()).await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test]
async fn fanout_fails_with_the_fence_of_a_ledger_its_cold_probe_cannot_open() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let _loop_marker = recorder.mark_controller_loop();
            let controller = start_managed_controller(root.path(), 10).await;
            let gate = serving_gate(&controller, root.path()).await;
            let (key, view) = seed_writer(&gate, CHAT).await;
            let wiring = controller.chats().wiring_for_test().clone();
            let release_fanout = hold_chat_fanout(&wiring).await;
            append_and_evict(&gate, &key, view.as_str(), "fenced-fanout").await;
            std::fs::write(
                gate.database(CHAT),
                b"synthetic bytes that are not a database",
            )
            .unwrap();
            release_fanout.send(()).unwrap();
            let error = timeout(WAIT, wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap_err();
            assert!(
                matches!(
                    error.downcast_ref(),
                    Some(LedgerError::Fenced { chat_id, .. }) if chat_id == CHAT
                ),
                "{error}"
            );
            drop(gate);
            timeout(WAIT, controller.shutdown()).await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test]
async fn cancelled_startup_holds_the_workspace_lease_through_orphan_rename() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let recorder = Recorder::install(root.path());
            let config = config(root.path());
            let workspace = PathBuf::from(&config.workspace_dir);
            register_startup_chat(&workspace, root.path()).await;
            let ledger_root = workspace.join("transcript-ledgers");
            let store = TranscriptLedgerStore::new_managed(
                &ledger_root.to_string_lossy(),
                Default::default(),
            )
            .unwrap();
            let orphan = ledger_root.join(CHAT);
            std::fs::create_dir(&orphan).unwrap();
            let mut hold = store.hold_next_trash_rename_for_test(CHAT).unwrap();
            drop(store);

            let _controller_loop = recorder.mark_controller_loop();
            let (entered, entrance) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let driver = tokio::spawn(on_driver(async move {
                wait_for_io_entry(&mut hold).await;
                entered.send(()).unwrap();
                timeout(WAIT, released)
                    .await
                    .expect("startup did not cancel while the orphan rename was held")
                    .unwrap();
                hold.release();
            }));
            let startup = tokio::task::spawn_local(start_managed_without_binding(config));
            timeout(WAIT, entrance).await.unwrap().unwrap();
            startup.abort();
            assert!(matches!(
                timeout(WAIT, startup).await.unwrap(),
                Err(error) if error.is_cancelled()
            ));
            assert!(orphan.is_dir(), "orphan moved before the rename release");
            assert_lease_held(&workspace).await;
            release.send(()).unwrap();
            driver.await.unwrap();

            let successor = timeout(
                WAIT,
                acquire_workspace_lease(&workspace, WorkspaceLeaseOptions::default()),
            )
            .await
            .expect("workspace remained locked after the orphan rename")
            .unwrap();
            assert!(!orphan.exists());
            let receipts = recorder.take_io();
            assert_eq!(receipts.len(), 1);
            assert_eq!(
                receipts[0].kind,
                garcon_ledger::storage_gate::IoKind::TrashRename
            );
            assert!(receipts[0].success);
            successor.release().await.unwrap();
        })
        .await;
}

#[cfg(windows)]
fn assert_sqlite_handle_released(db: &Path) {
    use std::os::windows::fs::OpenOptionsExt;

    drop(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(db)
            .expect("SQLite still owns the ledger file"),
    );
}
