use futures::future::LocalBoxFuture;
use garcon_base::{
    keyed_lock::KeyedLock, unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_chats::{
    chat_processing_activity::{ChatProcessingActivity, RunningChatSource, TurnReservationSource},
    chat_transient_feed::ChatTransientFeedStore,
    metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
    store::ChatRegistry,
};
use garcon_contract::{
    executors::LOCAL_EXECUTOR_ID,
    terminal::TerminalCreateRequest,
    ws_events::{ChatProcessingSnapshotResult, SessionWsMessage},
    ws_requests::ReconnectStateQueryRequest,
};
use garcon_execution::transcript_mutation::TranscriptMutationRegistry;
use garcon_ledger::{
    contracts::{TranscriptView, transcript_view_id},
    reload::{
        NativeHistoryIntegration, TranscriptReloadIntegrations, TranscriptReloadService,
        TranscriptReloadServiceOptions,
    },
    service::TranscriptLedgerService,
    sqlite_operations::LedgerResult,
    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptReadSignal},
    view_mutation::{ReleaseTranscriptSnapshot, TranscriptMutationExecution},
    view_reader::{TranscriptViewAdoption, TranscriptViewReader},
};
use serde_json::json;
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::oneshot;

use crate::{
    server_event_wiring::{ServerEventWiring, ServerEventWiringDeps},
    terminal_controller::{
        terminal_authority,
        tests::{Terminals, stream_fixture},
    },
    ws::{ChatReloadHandler, ChatSessionState, ChatSubscribeHandler},
};

use super::*;

const CHAT: &str = "1000000000000001";
const VIEW: &str = "same-read-view";

#[tokio::test]
async fn bun_replays_the_recorded_websocket_callback_order() {
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new("bun")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/oracles/websocket-microtasks.ts"
            ))
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("Bun WebSocket oracle did not finish")
    .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn buffered_pair(
    sockets: &Rc<BrowserSockets>,
    first: Value,
    second: Value,
) -> (DuplexStream, impl Future<Output = ()> + 'static + use<>) {
    let first = serde_json::to_vec(&first).unwrap();
    let second = serde_json::to_vec(&second).unwrap();
    buffered_frames(sockets, &first, Some(&second)).await
}

async fn buffered_frames(
    sockets: &Rc<BrowserSockets>,
    first: &[u8],
    second: Option<&[u8]>,
) -> (DuplexStream, impl Future<Output = ()> + 'static + use<>) {
    let (server, mut client) = tokio::io::duplex(4096);
    let mut wire = client_frame(1, first);
    if let Some(second) = second {
        wire.extend(client_frame(1, second));
    }
    client.write_all(&wire).await.unwrap();
    let sockets = sockets.clone();
    let reservation = sockets.admission.try_reserve(Uuid::new_v4()).unwrap();
    let transport = BrowserTransport::new(server, None, 4096, 4096).unwrap();
    (client, async move {
        sockets
            .open_transport(transport, reservation, BrowserPrincipal::Local)
            .await;
    })
}

#[tokio::test]
async fn buffered_dispatch_matches_buns_first_hop_before_the_second_message() {
    #[derive(Default)]
    struct Observe(Rc<RefCell<Vec<String>>>);

    #[async_trait::async_trait(?Send)]
    impl PrimaryRequests for Observe {
        async fn message(&self, peer: &Rc<PrimaryPeer>, bytes: Bytes) {
            let n = std::str::from_utf8(&bytes).unwrap();
            self.0.borrow_mut().push(format!("start {n}"));
            let order = self.0.clone();
            let micro = format!("micro {n}");
            tokio::task::spawn_local(async move { order.borrow_mut().push(micro) });
            microtask_hop().await;
            self.0.borrow_mut().push(format!("after-await {n}"));
            peer.send(bytes);
        }
    }

    LocalSet::new()
        .run_until(async {
            let handler = Rc::new(Observe::default());
            let fixture = Fixture::with_primary(
                true,
                "",
                1,
                Rc::new(JsonFileStore::default()),
                handler.clone(),
            )
            .await;
            let (mut client, driver) = buffered_frames(&fixture.sockets, b"1", Some(b"2")).await;
            let driver = tokio::task::spawn_local(driver);
            tokio::time::timeout(Duration::from_secs(3), async {
                assert_eq!(server_frame(&mut client).await, (0x81, b"1".to_vec()));
                assert_eq!(server_frame(&mut client).await, (0x81, b"2".to_vec()));
            })
            .await
            .expect("buffered messages did not complete");
            let original: Value = garcon_js::json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/cases/websocket-microtasks.json"
            )))
            .unwrap();
            // Covers the first hop, not the original's full settled chain.
            let expected: Vec<_> = original["order"]
                .as_array()
                .unwrap()
                .iter()
                .map(|event| event.as_str().unwrap())
                .filter(|event| {
                    event.starts_with("start ")
                        || event.starts_with("micro ")
                        || event.starts_with("after-await ")
                })
                .collect();
            assert_eq!(*handler.0.borrow(), expected);
            drop(client);
            driver.await.unwrap();
            fixture.stop().await;
        })
        .await;
}

async fn reply(client: &mut DuplexStream) -> Value {
    let (opcode, body) = tokio::time::timeout(Duration::from_secs(3), server_frame(client))
        .await
        .expect("browser reply did not arrive");
    assert_eq!(opcode, 0x81);
    garcon_js::json::from_slice(&body).unwrap()
}

struct ReloadHold {
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

struct ReadyView {
    store: Rc<TranscriptLedgerStore>,
    reload_hold: RefCell<Option<ReloadHold>>,
}

impl TranscriptViewAdoption for ReadyView {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        self.ensure_unmanaged(key.chat_id(), signal)
    }

    fn ensure_unmanaged<'a>(
        &'a self,
        chat_id: &'a str,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(async move {
            if signal.is_some() {
                let hold = self.reload_hold.borrow_mut().take();
                if let Some(hold) = hold {
                    let _ = hold.entered.send(());
                    hold.release.await?;
                }
                return Err("synthetic reload adoption failure".into());
            }
            Ok(self.store.existing_current_view(chat_id)?.unwrap())
        })
    }
}

struct Idle;

impl RunningChatSource for Idle {
    fn is_chat_running(&self, _: &str) -> bool {
        false
    }

    fn get_running_chat_ids_snapshot(&self) -> Vec<String> {
        vec![]
    }
}

impl TurnReservationSource for Idle {
    fn is_chat_turn_reserved(&self, _: &str) -> bool {
        false
    }

    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        vec![]
    }

    fn is_chat_stop_in_flight(&self, _: &str) -> bool {
        false
    }
}

struct Unused;

#[async_trait::async_trait(?Send)]
impl ChatSessionState for Unused {
    fn processing_snapshot(&self) -> ChatProcessingSnapshotResult {
        unreachable!()
    }

    async fn reconnect(
        &self,
        _: &ReconnectStateQueryRequest,
        _: &str,
    ) -> Result<Bytes, SessionWsMessage> {
        unreachable!()
    }
}

impl TranscriptReloadIntegrations for Unused {
    fn require(&self, _: &str, _: Option<&str>) -> LedgerResult<NativeHistoryIntegration> {
        unreachable!()
    }
}

impl TranscriptMutationExecution for Unused {
    fn reserve_transcript_snapshot(&self, _: &str) -> LedgerResult<ReleaseTranscriptSnapshot> {
        unreachable!()
    }

    fn has_pending_turn_input<'a>(&'a self, _: &'a str) -> LocalBoxFuture<'a, LedgerResult<bool>> {
        unreachable!()
    }
}

async fn chat_replies(first: Value, second: Value, count: usize) -> Vec<Value> {
    chat_replies_with_reload_hold(first, Some(second), count, None).await
}

async fn chat_replies_with_reload_hold(
    first: Value,
    second: Option<Value>,
    count: usize,
    hold: Option<(ReloadHold, oneshot::Receiver<()>, oneshot::Sender<()>)>,
) -> Vec<Value> {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("chats.json"),
        json!({"version":6,"sessions":{(CHAT):{
            "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
            "projectPath":"/synthetic","carryOverSegments":[],"parentChatId":null,
            "lineage":null,"nativeSeedReceipt":null,"carryOverMigrationQuarantine":null,
        }}})
        .to_string(),
    )
    .unwrap();
    let registry = ChatRegistry::open(root.path()).await.unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new(
            &root.path().join("ledger").to_string_lossy(),
            Default::default(),
        )
        .unwrap(),
    );
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let ledger = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        Default::default(),
    ));
    let (reload_hold, held) = match hold {
        Some((hold, entered, release)) => (Some(hold), Some((entered, release))),
        None => (None, None),
    };
    let adoption = Rc::new(ReadyView {
        store: store.clone(),
        reload_hold: RefCell::new(reload_hold),
    });
    let reader = Rc::new(TranscriptViewReader::new(store.clone(), adoption.clone()));
    let processing = Rc::new(ChatProcessingActivity {
        running: Rc::new(Idle),
        reservations: Rc::new(Idle),
        is_chat_executor_reconnecting: Rc::new(|_| false),
    });
    let feeds = Rc::new(ChatTransientFeedStore::new("same-read".into()).unwrap());
    let metadata = MetadataIndex::open(
        registry.clone(),
        Rc::new(LedgerMetadataSource::new(store.clone())),
        Default::default(),
    )
    .await;
    let reload = Rc::new(ChatReloadHandler::new(
        registry.clone(),
        Rc::new(TranscriptReloadService::new(
            TranscriptReloadServiceOptions {
                ledger: ledger.clone(),
                adoption,
                registry: Rc::new(TranscriptMutationRegistry::new(registry.clone())),
                integrations: Rc::new(Unused),
                execution: Rc::new(Unused),
                reopen_producer: Rc::new(|_| unreachable!()),
                carryover_revision: Rc::new(|_, _| unreachable!()),
                chat_mutation_lock: Rc::new(KeyedLock::default()),
                unhandled_rejections: Rc::new(install_unhandled_rejection_policy(Rc::new(
                    create_logger("same-read"),
                ))),
                clock: None,
            },
        )),
        reader.clone(),
    ));
    reload.bind_event_wiring(ServerEventWiring::new(ServerEventWiringDeps {
        registry: registry.clone(),
        ledger,
        metadata: metadata.clone(),
        processing: processing.clone(),
        feeds: feeds.clone(),
        activities: Rc::default(),
        replace_metadata: Rc::new(|_, _| unreachable!()),
        resend_candidates: Rc::new(|_| Ok(vec![])),
        queued_resend_candidates: Rc::new(|_, _| unreachable!()),
        publish: Rc::new(|_| unreachable!()),
        publish_execution_control: Rc::new(|_| unreachable!()),
    }));
    let (_terminal_root, controller, _) = stream_fixture().await;
    let clock: Rc<dyn Clock> = Rc::new(SystemClock);
    let handler = PrimaryHandler::new(
        "same-read".into(),
        clock.clone(),
        BrowserChatServices {
            subscriptions: Rc::new(ChatSubscribeHandler {
                registry,
                reader,
                processing,
                feeds,
                resend_candidates: Rc::new(|_| Ok(vec![])),
            }),
            session_state: Rc::new(Unused),
            reload: Some(reload),
        },
        TerminalStreams::new(controller, clock),
        Rc::new(ActivityTracker::default()),
    );
    let fixture = Fixture::with_primary(
        true,
        "",
        1,
        Rc::new(JsonFileStore::default()),
        Rc::new(handler),
    )
    .await;
    let first = serde_json::to_vec(&first).unwrap();
    let second = second.map(|frame| serde_json::to_vec(&frame).unwrap());
    let (mut client, driver) = buffered_frames(&fixture.sockets, &first, second.as_deref()).await;
    let driver = tokio::task::spawn_local(driver);
    let mut replies = Vec::new();
    if let Some((entered, release)) = held {
        tokio::time::timeout(Duration::from_secs(3), entered)
            .await
            .expect("reload did not enter held adoption")
            .unwrap();
        let preparing = reply(&mut client).await;
        let (opcode, bytes) =
            tokio::time::timeout(Duration::from_secs(3), server_frame(&mut client))
                .await
                .expect("held reload did not emit its raw heartbeat");
        assert_eq!(opcode, 0x81);
        let heartbeat: Value = garcon_js::json::from_slice(&bytes).unwrap();
        assert_eq!(preparing, heartbeat);
        assert_eq!(heartbeat["type"], "chat-reload-progress");
        assert_eq!(heartbeat["phase"], "preparing");
        assert_eq!(heartbeat["clientRequestId"], "reload");
        assert_eq!(heartbeat["chatId"], CHAT);
        replies.extend([preparing, heartbeat]);
        release.send(()).unwrap();
    }
    for _ in replies.len()..count {
        replies.push(reply(&mut client).await);
    }
    drop(client);
    driver.await.unwrap();
    fixture.stop().await;
    metadata.close().await;
    store.close().unwrap();
    replies
}

fn reload() -> Value {
    json!({"type":"chat-reload","chatId":CHAT,"clientRequestId":"reload"})
}

#[tokio::test]
async fn reload_reports_a_raw_heartbeat_before_held_adoption_can_finish() {
    LocalSet::new()
        .run_until(async {
            let (entered, wait_for_entry) = oneshot::channel();
            let (release, wait_for_release) = oneshot::channel();
            let hold = ReloadHold {
                entered,
                release: wait_for_release,
            };
            let replies = chat_replies_with_reload_hold(
                reload(),
                None,
                3,
                Some((hold, wait_for_entry, release)),
            )
            .await;
            assert_eq!(replies[2]["type"], "client-request-error");
            assert_eq!(replies[2]["clientRequestId"], "reload");
            assert_eq!(replies[2]["code"], "HISTORY_LOAD_FAILED");
        })
        .await;
}

#[tokio::test]
async fn buffered_subscribe_answers_before_reload_prepares() {
    LocalSet::new().run_until(async {
        let subscribe = json!({"type":"chat-subscribe","chatId":CHAT,"clientRequestId":"subscribe",
            "transcriptViewId":VIEW,"afterOrdinal":0});
        let replies = chat_replies(subscribe, reload(), 3).await;
        assert_eq!(replies[0]["type"], "chat-subscribed");
        assert_eq!(replies[0]["clientRequestId"], "subscribe");
        assert_eq!(replies[1]["type"], "chat-reload-progress");
        assert_eq!(replies[1]["phase"], "preparing");
        assert_eq!(replies[2]["code"], "HISTORY_LOAD_FAILED");
    }).await;
}

#[tokio::test]
async fn buffered_reload_fails_before_cancel_can_act() {
    LocalSet::new()
        .run_until(async {
            let cancel =
                json!({"type":"chat-reload-cancel","chatId":CHAT,"reloadRequestId":"reload"});
            let replies = chat_replies(reload(), cancel, 2).await;
            assert_eq!(replies[0]["type"], "chat-reload-progress");
            assert_eq!(replies[1]["code"], "HISTORY_LOAD_FAILED");
        })
        .await;
}

#[tokio::test]
async fn buffered_reload_completes_before_duplicate_checks_request_id() {
    LocalSet::new()
        .run_until(async {
            let replies = chat_replies(reload(), reload(), 4).await;
            for pair in replies.as_chunks::<2>().0 {
                assert_eq!(pair[0]["type"], "chat-reload-progress");
                assert_eq!(pair[1]["code"], "HISTORY_LOAD_FAILED");
            }
        })
        .await;
}

async fn terminal_fixture() -> (tempfile::TempDir, Fixture, Rc<Terminals>, String) {
    let (root, controller, service) = stream_fixture().await;
    let local = terminal_authority("local", "local", None);
    let runtime_id = controller
        .list(local.clone(), LOCAL_EXECUTOR_ID)
        .await
        .unwrap()
        .terminal_runtime_id;
    let terminal = controller
        .create(
            local,
            TerminalCreateRequest {
                request_id: Uuid::new_v4().to_string(),
                executor_id: None,
                expected_terminal_runtime_id: runtime_id,
                requested_initial_working_directory: None,
            },
        )
        .await
        .unwrap()
        .terminal
        .terminal_id;
    let clock: Rc<dyn Clock> = Rc::new(SystemClock);
    let handler = PrimaryHandler::new(
        "same-read".into(),
        clock.clone(),
        crate::ws::primary::no_chat_services(),
        TerminalStreams::new(controller, clock),
        Rc::new(ActivityTracker::default()),
    );
    let fixture = Fixture::with_primary(
        true,
        "",
        1,
        Rc::new(JsonFileStore::default()),
        Rc::new(handler),
    )
    .await;
    (root, fixture, service, terminal)
}

fn attach(terminal: &str) -> Value {
    json!({"type":"terminal-attach","terminalId":terminal,"attachmentId":"browser",
        "attachmentEpoch":"epoch","clientId":"browser","afterSequence":0,"intent":"restore"})
}

#[tokio::test]
async fn buffered_attach_publishes_before_detach() {
    LocalSet::new()
        .run_until(async {
            let (_root, fixture, service, terminal) = terminal_fixture().await;
            let detach =
                json!({"type":"terminal-detach","terminalId":terminal,"attachmentId":"browser"});
            let (mut client, driver) =
                buffered_pair(&fixture.sockets, attach(&terminal), detach).await;
            let driver = tokio::task::spawn_local(driver);
            assert_eq!(reply(&mut client).await["type"], "terminal-attached");
            // The ping acknowledges that the earlier detach was dispatched.
            client.write_all(&client_frame(9, b"")).await.unwrap();
            let pong = tokio::time::timeout(Duration::from_secs(3), server_frame(&mut client))
                .await
                .unwrap();
            assert_eq!(pong.0, 0x8a);
            assert_control_order(&service, ["attach", "detach"]);
            drop(client);
            driver.await.unwrap();
            fixture.stop().await;
        })
        .await;
}

#[tokio::test]
async fn buffered_input_uses_the_settled_attachment() {
    LocalSet::new().run_until(async {
        let (_root, fixture, service, terminal) = terminal_fixture().await;
        let input = json!({"type":"terminal-input","terminalId":terminal,"attachmentId":"browser","data":"x"});
        let (mut client, driver) = buffered_pair(&fixture.sockets, attach(&terminal), input).await;
        let driver = tokio::task::spawn_local(driver);
        assert_eq!(reply(&mut client).await["type"], "terminal-attached");
        let output = reply(&mut client).await;
        assert_eq!(output["type"], "terminal-output");
        assert_eq!(output["data"], "x");
        assert_control_order(&service, ["attach", "input"]);
        drop(client);
        driver.await.unwrap();
        fixture.stop().await;
    }).await;
}

fn assert_control_order(service: &Terminals, expected: [&str; 2]) {
    let calls = service.control_calls.borrow();
    let stream_calls: Vec<_> = calls
        .iter()
        .filter_map(|call| call[0].as_str())
        .filter(|kind| matches!(*kind, "attach" | "detach" | "input"))
        .collect();
    assert_eq!(stream_calls, expected);
}
