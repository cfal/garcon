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

async fn buffered_pair(
    sockets: &Rc<BrowserSockets>,
    first: Value,
    second: Value,
) -> (DuplexStream, impl Future<Output = ()> + 'static) {
    let (server, mut client) = tokio::io::duplex(4096);
    let mut wire = client_frame(1, &serde_json::to_vec(&first).unwrap());
    wire.extend(client_frame(1, &serde_json::to_vec(&second).unwrap()));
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

async fn reply(client: &mut DuplexStream) -> Value {
    let (opcode, body) = tokio::time::timeout(Duration::from_secs(3), server_frame(client))
        .await
        .expect("browser reply did not arrive");
    assert_eq!(opcode, 0x81);
    garcon_js::json::from_slice(&body).unwrap()
}

struct ReadyView(Rc<TranscriptLedgerStore>);

impl TranscriptViewAdoption for ReadyView {
    fn ensure<'a>(
        &'a self,
        chat_id: &'a str,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(async move {
            if signal.is_some() {
                return Err("synthetic reload adoption failure".into());
            }
            Ok(self.0.existing_current_view(chat_id)?.unwrap())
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
    let adoption = Rc::new(ReadyView(store.clone()));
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
    let handler = PrimaryHandler::new("same-read".into(), Rc::new(SystemClock), None)
        .with_chat_services(BrowserChatServices {
            subscriptions: Rc::new(ChatSubscribeHandler {
                registry,
                reader,
                processing,
                feeds,
                resend_candidates: Rc::new(|_| Ok(vec![])),
            }),
            session_state: Rc::new(Unused),
            reload: Some(reload),
        });
    let fixture = Fixture::with_primary(
        true,
        "",
        1,
        Rc::new(JsonFileStore::default()),
        Rc::new(handler),
    )
    .await;
    let (mut client, driver) = buffered_pair(&fixture.sockets, first, second).await;
    let driver = tokio::task::spawn_local(driver);
    let mut replies = Vec::new();
    for _ in 0..count {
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
async fn buffered_subscribe_does_not_answer_before_reload_prepares() {
    LocalSet::new().run_until(async {
        let subscribe = json!({"type":"chat-subscribe","chatId":CHAT,"clientRequestId":"subscribe",
            "transcriptViewId":VIEW,"afterOrdinal":0});
        let replies = chat_replies(subscribe, reload(), 3).await;
        assert_eq!(replies[0]["type"], "chat-reload-progress");
        assert_eq!(replies[0]["phase"], "preparing");
        assert_eq!(replies[1]["type"], "chat-subscribed");
        assert_eq!(replies[1]["clientRequestId"], "subscribe");
        assert_eq!(replies[2]["code"], "HISTORY_LOAD_FAILED");
    }).await;
}

#[tokio::test]
async fn buffered_reload_can_be_cancelled_before_ready_adoption_fails() {
    LocalSet::new()
        .run_until(async {
            let cancel =
                json!({"type":"chat-reload-cancel","chatId":CHAT,"reloadRequestId":"reload"});
            let replies = chat_replies(reload(), cancel, 2).await;
            assert_eq!(replies[0]["type"], "chat-reload-progress");
            assert_eq!(replies[1]["code"], "REQUEST_CANCELLED");
        })
        .await;
}

#[tokio::test]
async fn buffered_reload_rejects_a_duplicate_before_ready_adoption_fails() {
    LocalSet::new()
        .run_until(async {
            let replies = chat_replies(reload(), reload(), 3).await;
            assert_eq!(replies[0]["type"], "chat-reload-progress");
            assert_eq!(replies[1]["code"], "REQUEST_VALIDATION_FAILED");
            assert_eq!(replies[2]["code"], "HISTORY_LOAD_FAILED");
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
    let handler = PrimaryHandler::new("same-read".into(), clock.clone(), None)
        .with_terminal_streams(TerminalStreams::new(controller, clock));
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
async fn buffered_detach_retires_pending_attach_before_service_dispatch() {
    LocalSet::new()
        .run_until(async {
            let (_root, fixture, service, terminal) = terminal_fixture().await;
            let detach =
                json!({"type":"terminal-detach","terminalId":terminal,"attachmentId":"browser"});
            let (client, driver) = buffered_pair(&fixture.sockets, attach(&terminal), detach).await;
            let mut driver = std::pin::pin!(driver);
            assert!(futures::poll!(driver.as_mut()).is_pending());
            fixture.sockets.tasks.close();
            tokio::time::timeout(Duration::from_secs(3), fixture.sockets.tasks.wait())
                .await
                .unwrap();
            assert!(
                service
                    .control_calls
                    .borrow()
                    .iter()
                    .all(|call| call[0] != "attach")
            );
            drop(client);
            driver.await;
            fixture.stop().await;
        })
        .await;
}

#[tokio::test]
async fn buffered_input_cannot_use_an_attachment_still_resolving() {
    LocalSet::new().run_until(async {
        let (_root, fixture, service, terminal) = terminal_fixture().await;
        let input = json!({"type":"terminal-input","terminalId":terminal,"attachmentId":"browser","data":"x"});
        let (mut client, driver) = buffered_pair(&fixture.sockets, attach(&terminal), input).await;
        let driver = tokio::task::spawn_local(driver);
        let rejected = reply(&mut client).await;
        assert_eq!(rejected["type"], "terminal-error");
        assert_eq!(rejected["code"], "terminal-not-attached");
        assert_eq!(reply(&mut client).await["type"], "terminal-attached");
        assert!(service.control_calls.borrow().iter().all(|call| call[0] != "input"));
        drop(client);
        driver.await.unwrap();
        fixture.stop().await;
    }).await;
}
