use garcon_base::{
    log::{Logger, create_agent_logger, create_logger},
    panic_containment::test_fault,
    subscription::Subscription,
};
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    chat_search::ChatSearchRole,
    chat_types::{AssistantMessage, parse_chat_message},
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
};
use garcon_ledger::{
    contracts::{LedgerCliRowNoticeDetail, LedgerNoticeDetail, LedgerRowDraft, transcript_view_id},
    directories::V4_LEDGER_FILENAME,
    fault_points::BLOCK_BLOB_READ,
    store::{InitializeViewInput, TranscriptLedgerStoreOptions},
};
use garcon_test_doubles::RecordingLogger;
use serde::Deserialize;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
};
use tokio::{sync::Notify, task::LocalSet};

use super::frames::searchable_rows;
use super::*;
use crate::test_support::{WatchdogPhases, with_watchdog};

mod paging;

const AT: &str = "2030-01-01T12:00:00.000Z";
const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

impl TranscriptSearchController {
    pub(crate) async fn close(&self, timeout: std::time::Duration) -> ExecutorResult<()> {
        let drained = self.drain(timeout).await;
        let _ = self.release_index().await;
        drained
    }
}

pub(crate) struct Adoption {
    store: Rc<TranscriptLedgerStore>,
    pub(crate) gate: Notify,
    pub(crate) started: Notify,
    calls: RefCell<Vec<String>>,
    unavailable: Cell<bool>,
    pub(crate) ignores_abort: Cell<bool>,
    held_file: PathBuf,
    pub(crate) file_open: Cell<bool>,
}

#[async_trait(?Send)]
impl TranscriptSearchAdoption for Adoption {
    async fn ensure(
        &self,
        key: &LedgerKey,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptView> {
        let chat_id = key.chat_id();
        self.calls.borrow_mut().push(chat_id.into());
        self.started.notify_one();
        if self.ignores_abort.get() {
            let file = std::fs::File::create(&self.held_file).unwrap();
            self.file_open.set(true);
            self.gate.notified().await;
            drop(file);
            self.file_open.set(false);
            return Ok(seed(&self.store, chat_id, &[message("syntheticmarker legacy")]).await);
        }
        tokio::select! {
            () = self.gate.notified() => {
                if self.unavailable.replace(false) {
                    return Err(NamedError {
                        name: "Error".into(),
                        message: "Executor unavailable".into(),
                        code: Some("EXECUTOR_UNAVAILABLE".into()),
                    }.into());
                }
                Ok(seed(&self.store, chat_id, &[message("syntheticmarker legacy")]).await)
            },
            () = signal.cancelled() => Err(NamedError { name: "AbortError".into(), message: "Aborted".into(), code: None }.into()),
        }
    }
}

pub(crate) struct Fixture {
    pub(crate) controller: Rc<TranscriptSearchController>,
    pub(crate) store: Rc<TranscriptLedgerStore>,
    pub(crate) ledger: Rc<TranscriptLedgerService>,
    registry: Rc<RefCell<Vec<String>>>,
    pub(crate) adoption: Rc<Adoption>,
    _workspace: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn new(ids: &[&str]) -> Self {
        Self::with_workspace(tempfile::tempdir().unwrap(), ids)
    }

    pub(crate) fn within(directory: &Path, ids: &[&str]) -> Self {
        Self::with_workspace(tempfile::tempdir_in(directory).unwrap(), ids)
    }

    fn with_workspace(workspace: tempfile::TempDir, ids: &[&str]) -> Self {
        Self::with_logger(workspace, ids, create_agent_logger("search"))
    }

    fn with_logger(
        workspace: tempfile::TempDir,
        ids: &[&str],
        logger: Rc<dyn AgentLogger>,
    ) -> Self {
        Self::with_catalog(workspace, ids, logger, |_| {})
    }

    fn with_catalog(
        workspace: tempfile::TempDir,
        ids: &[&str],
        logger: Rc<dyn AgentLogger>,
        configure: impl FnOnce(&mut TranscriptSearchControllerDeps),
    ) -> Self {
        let activities = Rc::<ActivityTracker>::default();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(
                workspace.path().join("ledgers").to_str().unwrap(),
                TranscriptLedgerStoreOptions {
                    activity_tracker: Some(activities.clone()),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        for id in ids {
            store.register_chat_key(id).unwrap();
        }
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            Default::default(),
        ));
        let registry = Rc::new(RefCell::new(
            ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
        ));
        let adoption = Rc::new(Adoption {
            store: store.clone(),
            gate: Notify::new(),
            started: Notify::new(),
            calls: RefCell::default(),
            unavailable: Cell::default(),
            ignores_abort: Cell::default(),
            held_file: workspace.path().join("held-segment"),
            file_open: Cell::default(),
        });
        let mut deps = TranscriptSearchControllerDeps {
            list_chat_ids: Rc::new({
                let registry = registry.clone();
                move || registry.borrow().clone()
            }),
            has_chat: Rc::new({
                let registry = registry.clone();
                move |id| registry.borrow().iter().any(|item| item == id)
            }),
            store: store.clone(),
            ledger: ledger.clone(),
            adoption: adoption.clone(),
            service: TranscriptSearchService::new(
                garcon_search::transcript_search_service::TranscriptSearchServiceOptions {
                    workspace_directory: workspace.path().into(),
                    logger: logger.clone(),
                    reader_request_timeout: None,
                },
            ),
            logger,
            timeout: None,
            activities,
        };
        configure(&mut deps);
        let controller = TranscriptSearchController::new(deps);
        Self {
            controller,
            store,
            ledger,
            registry,
            adoption,
            _workspace: workspace,
        }
    }

    pub(crate) fn workspace(&self) -> &Path {
        self._workspace.path()
    }

    async fn search(
        &self,
        ids: &[&str],
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<ChatSearchResponse> {
        self.search_role(ids, signal, None).await
    }

    async fn search_role(
        &self,
        ids: &[&str],
        signal: Option<&CancellationToken>,
        role: Option<ChatSearchRole>,
    ) -> ExecutorResult<ChatSearchResponse> {
        let ids = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        self.controller
            .search(TranscriptSearchOptions {
                role,
                query: "syntheticmarker",
                text_tokens: None,
                allowed_chat_ids: &ids,
                sort: ChatSearchSort::Relevance,
                mode: None,
                offset: 0.0,
                limit: None,
                snippet_limit: None,
                signal,
            })
            .await
    }
}

#[tokio::test]
async fn a_transient_ledger_probe_logs_the_sqlite_code_without_fencing_search() {
    LocalSet::new()
        .run_until(async {
            let logger = Rc::new(RecordingLogger::default());
            let chat = "1111111111111123";
            let f = Fixture::with_logger(tempfile::tempdir().unwrap(), &[chat], logger.clone());
            seed(
                &f.store,
                chat,
                &vec![message("syntheticmarker"); garcon_ledger::blocks::BLOCK_MAX_ROWS],
            )
            .await;
            f.store.close_chat_for_test(chat).await.unwrap();
            let database = f
                .store
                .ledger_directory_for_test(chat)
                .join(V4_LEDGER_FILENAME);
            let mut fault = test_fault::fail(BLOCK_BLOB_READ, &database);
            f.controller.initialize(true).await.unwrap();
            tokio::time::timeout(CLOSE_TIMEOUT, fault.entered())
                .await
                .unwrap();
            let resync = f.controller.state.borrow().resync_tail.clone().unwrap();
            tokio::time::timeout(CLOSE_TIMEOUT, resync.wait())
                .await
                .unwrap();
            let warnings = logger.warnings();
            let codes: Vec<_> = warnings
                .iter()
                .filter(|(message, _)| message == "Transcript search indexing job failed")
                .filter_map(|(_, fields)| fields["code"].as_str())
                .collect();
            assert_eq!(codes, ["SQLITE_IOERR_READ"]);
            assert!(
                !f.controller
                    .state
                    .borrow()
                    .admissions
                    .fenced
                    .contains_key(chat)
            );
            f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            f.store.close_for_test().await.unwrap();
        })
        .await;
}

fn message(content: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::ProviderRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: content.into(),
                questions: None,
            }),
        },
    }
}

async fn seed(
    store: &Rc<TranscriptLedgerStore>,
    chat_id: &str,
    rows: &[LedgerRowDraft],
) -> TranscriptView {
    store
        .seed_view_for_test(
            chat_id,
            InitializeViewInput {
                view_id: Some(transcript_view_id(&format!("view-{chat_id}")).unwrap()),
                content_start_ordinal: 1,
                rows,
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn does_not_index_preamble_application_notices_or_their_titles() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let fixture = Fixture::new(&["first"]);
    seed(
        &fixture.store,
        "first",
        &[
            LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Preambles applied".into(),
                    detail: LedgerNoticeDetail::Other(json!({
                        "type":"preamble-application", "preambles":[{
                            "id":"3502b645-222b-49d2-ac39-1c91f9fb1174", "title":"Synthetic conventions"
                        }],
                    }).into()),
                },
            },
            message("Synthetic visible answer"),
        ],
    )
    .await;
    let rows = searchable_rows(fixture.store.with_pin_for_test("first", |pinned| pinned.current_rows("first")).await.unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ordinal, 2);
    assert_eq!(rows[0].row.body, "Synthetic visible answer");
})
        .await;
}

#[tokio::test]
async fn tlv5_adopt_05_preserves_quarantine_in_frozen_history_but_not_context_search_or_preview() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use garcon_ledger::projection::{frozen_conversation_drafts, preview_messages};

            let fixture = Fixture::new(&["first"]);
            let quarantine = LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Some earlier chat history could not be migrated.".into(),
                    detail: LedgerNoticeDetail::Other(
                        json!({
                            "type": "carryover-migration-quarantine",
                            "artifactId": "synthetic-artifact",
                            "errorCode": "CARRYOVER_PARSE_FAILED",
                        })
                        .into(),
                    ),
                },
            };
            let view = seed(
                &fixture.store,
                "first",
                &[
                    message("Synthetic visible answer"),
                    LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::Notice {
                            message: "Ordinary durable notice".into(),
                            detail: LedgerNoticeDetail::Other(
                                json!({"type": "ordinary-notice"}).into(),
                            ),
                        },
                    },
                    quarantine.clone(),
                ],
            )
            .await;
            let rows = fixture
                .store
                .with_pin_for_test("first", |pinned| pinned.current_rows("first"))
                .await
                .unwrap();
            let frozen = frozen_conversation_drafts(&rows, &view.view_id);
            assert_eq!(frozen.len(), 2);
            assert_eq!(frozen[0].data, rows[0].data);
            assert_eq!(frozen[1].data, quarantine.data);

            let _pin = fixture.store.pin_chat_for_test("first").await.unwrap();
            let context = fixture
                .controller
                .deps
                .ledger
                .carryover_messages("first", &Default::default(), None)
                .await
                .unwrap();
            let LedgerRowData::ProviderRow { message: answer } = &rows[0].data else {
                panic!("Expected a provider answer");
            };
            assert_eq!(context.as_slice(), std::slice::from_ref(answer));

            let edges = fixture
                .store
                .with_pin_for_test("first", |pinned| {
                    pinned.preview_edges("first", &view.view_id)
                })
                .await
                .unwrap();
            let preview = preview_messages(&edges).unwrap();
            assert_eq!(&preview.first, answer);
            assert_eq!(&preview.last, answer);

            let search = searchable_rows(rows);
            assert_eq!(search.len(), 1);
            assert_eq!(search[0].ordinal, 1);
            assert_eq!(search[0].row.body, "Synthetic visible answer");
        })
        .await;
}

#[tokio::test]
async fn keeps_discovery_inter_agent_and_cli_audit_rows_out_of_search() {
    tokio::task::LocalSet::new()
        .run_until(async {
    let f = Fixture::new(&["first"]);
    let mut drafts = vec![message("Synthetic repeated answer")];
    drafts.extend([
        json!({"type":"chat-id-request"}),
        json!({"type":"chat-id-disclosure"}),
        json!({"type":"chat-id-discovery-failure", "reason":"delivery-failed"}),
        json!({"type":"inter-agent-send-request", "recipients":["1111111111111112"], "hideSender":false, "body":"private"}),
        json!({"type":"inter-agent-message-outcome", "results":[{"chatId":"1111111111111112", "status":"delivered"}]}),
        json!({"type":"inter-agent-message-received", "fromChatId":"1111111111111112"}),
    ].map(|detail| LedgerRowDraft {
        at: AT.into(), provider_meta: None,
        data: LedgerRowData::Notice { message: "Synthetic audit row".into(), detail: LedgerNoticeDetail::Other(detail.into()) },
    }));
    drafts.extend([
        ("info", json!({"style":"info"})),
        ("notice", json!({"style":"notice"})),
        ("error", json!({"style":"error"})),
        ("custom", json!({"style":"custom", "customStyle":{"lightAccent":"#123456", "darkAccent":"#abcdef"}})),
    ].map(|(style, presentation)| LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic CLI row".into(),
            detail: LedgerNoticeDetail::CliRow(LedgerCliRowNoticeDetail {
                client_message_id: format!("synthetic-{style}"),
                presentation: presentation.into(),
                format: CliRowFormat::Plain,
                disclosure: CliBodyDisclosure::Expanded,
                title: Some("Synthetic CLI title".into()),
            }),
        },
    }));
    drafts.push(LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::ProviderRow {
            message: parse_chat_message(
                &json!({"type":"error", "timestamp":AT, "content":"Synthetic provider failure"}),
            )
            .unwrap()
            .unwrap(),
        },
    });
    drafts.push(message("Synthetic repeated answer"));
    seed(&f.store, "first", &drafts).await;
    let searchable = searchable_rows(f.store.with_pin_for_test("first", |pinned| pinned.current_rows("first")).await.unwrap());
    assert_eq!(
        searchable
            .iter()
            .map(|entry| (entry.ordinal, entry.row.body.as_str()))
            .collect::<Vec<_>>(),
        [
            (1, "Synthetic repeated answer"),
            (13, "Synthetic repeated answer")
        ]
    );
})
        .await;
}

#[tokio::test]
async fn startup_backfills_sequentially_without_query_side_adoption_and_only_indexes_current_views()
{
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&["first", "legacy"]);
                let first = seed(&f.store, "first", &[message("syntheticmarker first")]).await;
                f.controller.initialize(true).await.unwrap();
                f.adoption.started.notified().await;
                let before = f
                    .search(&["first", "legacy", "legacy"], None)
                    .await
                    .unwrap();
                assert_eq!(before.index.unindexed_chat_count, 1);
                assert_eq!(
                    before
                        .results
                        .iter()
                        .map(|result| result.chat_id.as_str())
                        .collect::<Vec<_>>(),
                    ["first"]
                );
                assert_eq!(f.adoption.calls.borrow().as_slice(), ["legacy"]);
                f.adoption.gate.notify_one();
                let job = f.controller.state.borrow().resync_tail.clone().unwrap();
                job.wait().await;
                let after = f.search(&["first", "legacy"], None).await.unwrap();
                assert_eq!(after.index.indexed_chat_count, 2);
                assert_eq!(after.index.unindexed_chat_count, 0);
                assert_eq!(after.results.len(), 2);
                assert!(
                    f.controller
                        .validate_result_view("first", first.view_id.as_str())
                        .unwrap()
                );
                assert!(
                    !f.controller
                        .validate_result_view("first", "stale-view")
                        .unwrap()
                );
                let signal = CancellationToken::new();
                signal.cancel();
                let aborted = f.search(&["first"], Some(&signal)).await.unwrap_err();
                assert_eq!(error_metadata(aborted.as_ref()).name, "AbortError");
                f.registry.borrow_mut().retain(|id| id != "first");
                f.controller.delete_chat("first");
                assert!(
                    !f.controller
                        .validate_result_view("first", first.view_id.as_str())
                        .unwrap()
                );
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

struct EmptyChatListSettings;

impl garcon_chats::chat_list_projector::ChatListSettings for EmptyChatListSettings {
    fn pinned_chat_ids(&self) -> Vec<String> {
        vec![]
    }

    fn normal_chat_ids(&self) -> Vec<String> {
        vec![]
    }

    fn archived_chat_ids(&self) -> Vec<String> {
        vec![]
    }

    fn chat_name(&self, _: &garcon_contract::chat_id::ChatId) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn search_http_keeps_healthy_hits_when_managed_ledger_views_are_unavailable() {
    use std::pin::pin;

    use futures::poll;
    use garcon_chats::{
        chat_list_projector::{ChatListProjector, ChatListProjectorDeps},
        metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
        store::{ChatRegistry, NewChatRegistryEntry},
    };
    use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
    use garcon_http::{
        http_route_types::{HttpRouteContext, RouteBody},
        listener::{HttpRequest, RequestBody},
        routes::chat_search_routes::{ChatSearchRouteDeps, create_chat_search_routes},
    };
    use garcon_ledger::store::LedgerAdmissionError;
    use url::Url;

    const HEALTHY: &str = "1000000000000001";
    const UNPROBED: &str = "1000000000000002";
    const RETIRED: &str = "1000000000000003";
    const UNKNOWN: &str = "1000000000000004";
    const CHATS: [&str; 4] = [HEALTHY, UNPROBED, RETIRED, UNKNOWN];
    const SEARCH: &str = "/api/v1/chats/search";

    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&CHATS);
                let registry = ChatRegistry::open(f._workspace.path()).await.unwrap();
                for chat in CHATS {
                    registry
                        .add_chat(NewChatRegistryEntry::new(
                            ChatId::parse_str(chat).unwrap(),
                            "shell".into(),
                            "fixture-model".into(),
                            "/fixture".into(),
                            ChatPreambleSelection {
                                revision: 0,
                                ordered_preamble_ids: vec![],
                            },
                        ))
                        .unwrap();
                    let key = f.store.register_chat_key(chat).unwrap();
                    f.store
                        .seed_current_view(
                            &key,
                            InitializeViewInput {
                                view_id: Some(transcript_view_id(&format!("view-{chat}")).unwrap()),
                                content_start_ordinal: 1,
                                rows: &[message("syntheticmarker")],
                            },
                        )
                        .await
                        .unwrap();
                }
                registry.flush().await.unwrap();
                let metadata = MetadataIndex::open(
                    registry.clone(),
                    Rc::new(LedgerMetadataSource::new(f.store.clone())),
                    Default::default(),
                )
                .await;
                let routes = create_chat_search_routes(Rc::new(ChatSearchRouteDeps {
                    search_index: Some(f.controller.clone()),
                    search_maintenance: None,
                    chat_list_projector: Rc::new(ChatListProjector::new(ChatListProjectorDeps {
                        registry: registry.clone(),
                        settings: Rc::new(EmptyChatListSettings),
                        metadata,
                        processing_phase: Rc::new(|_| None),
                        has_pending_user_action: Rc::new(|_| false),
                        can_reload_from_native_history: Rc::new(|_, _| false),
                    })),
                    registry,
                }));
                let search = async |chats: &[&str]| {
                    let url = Url::parse(&format!("http://localhost{SEARCH}")).unwrap();
                    let body = serde_json::to_string(
                        &json!({"query": "syntheticmarker", "chatIds": chats}),
                    )
                    .unwrap();
                    let mut request =
                        HttpRequest::new(RequestBody::new(body, CancellationToken::new()));
                    *request.method_mut() = "POST".parse().unwrap();
                    *request.uri_mut() = url.as_str().parse().unwrap();
                    request
                        .headers_mut()
                        .insert("content-type", "application/json".parse().unwrap());
                    let reply = routes[SEARCH][request.method()]
                        .handle(
                            request,
                            url,
                            HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
                        )
                        .await
                        .unwrap();
                    let RouteBody::Buffered(Some(body)) = reply.body() else {
                        panic!("expected JSON reply")
                    };
                    (
                        reply.status().as_u16(),
                        garcon_js::json::from_slice::<Value>(body).unwrap(),
                    )
                };
                f.controller.start().await.unwrap();
                let resync = f.controller.state.borrow().resync_tail.clone().unwrap();
                resync.wait().await;
                let (status, control) = search(&CHATS).await;
                assert_eq!(status, 200, "{control}");
                assert_eq!(
                    control["results"].as_array().unwrap().len(),
                    CHATS.len(),
                    "{control}"
                );
                let healthy_hit = control["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|hit| hit["chatId"] == HEALTHY)
                    .unwrap()
                    .clone();

                f.controller.deps.ledger.reset_managed().await.unwrap();
                let healthy = f.store.capture_chat_key(HEALTHY).unwrap();
                drop(
                    f.store
                        .probe_existing_pinned(&healthy)
                        .await
                        .unwrap()
                        .unwrap(),
                );
                let unknown = f.store.capture_chat_key(UNKNOWN).unwrap();
                f.store.delete_chat(&unknown).await.unwrap();
                let retired = f.store.capture_chat_key(RETIRED).unwrap();
                let pin = f
                    .store
                    .probe_existing_pinned(&retired)
                    .await
                    .unwrap()
                    .unwrap();
                let mut delete = pin!(f.store.delete_chat(&retired));
                assert!(poll!(delete.as_mut()).is_pending());
                for (chat, expected) in [
                    (UNPROBED, LedgerAdmissionError::Unprobed),
                    (RETIRED, LedgerAdmissionError::Retired),
                    (UNKNOWN, LedgerAdmissionError::UnknownChat),
                ] {
                    assert!(matches!(
                        f.store.existing_current_view(chat),
                        Err(CurrentViewError::Admission(refused)) if refused == expected
                    ));
                }
                let unprobed = search(&[HEALTHY, UNPROBED]).await;
                let retired = search(&[HEALTHY, RETIRED]).await;
                let unknown = search(&[HEALTHY, UNKNOWN]).await;
                let mixed = search(&CHATS).await;
                drop(pin);
                delete.await.unwrap();
                f.controller
                    .deps
                    .ledger
                    .drain_managed_for_shutdown()
                    .await
                    .unwrap();
                let (closed_status, closed) = search(&[HEALTHY]).await;
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();

                assert_eq!(closed_status, 503, "{closed}");
                assert_eq!(closed["errorCode"], "SEARCH_INDEX_UNAVAILABLE");
                let results = [unprobed, retired, unknown, mixed];
                assert_eq!(
                    results.each_ref().map(|(status, _)| *status),
                    [200; 4],
                    "{results:?}"
                );
                for ((_, body), removed) in results.into_iter().zip([1, 1, 1, 3]) {
                    assert_eq!(body["results"], json!([healthy_hit]), "{body}");
                    assert_eq!(body["removedStaleResultCount"], removed, "{body}");
                }
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_fenced_ledger_invalidates_its_stored_result_view() {
    const CHAT: &str = "fenced";

    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&[CHAT]);
                let view = seed(&f.store, CHAT, &[message("syntheticmarker fenced")]).await;
                f.controller.start().await.unwrap();
                let resync = f.controller.state.borrow().resync_tail.clone().unwrap();
                resync.wait().await;
                assert!(
                    f.controller
                        .validate_result_view(CHAT, view.view_id.as_str())
                        .unwrap()
                );

                let key = f.store.capture_chat_key(CHAT).unwrap();
                let pin = f.store.ensure_open_pinned(&key).await.unwrap();
                let statement = f.store.hold_writer_statement_for_test(CHAT).unwrap();
                drop(pin);
                assert!(f.store.close_chat_for_test(CHAT).await.is_err());
                assert!(matches!(
                    f.store.existing_current_view(CHAT),
                    Err(CurrentViewError::Fenced { .. })
                ));
                assert!(
                    !f.controller
                        .validate_result_view(CHAT, view.view_id.as_str())
                        .unwrap()
                );

                drop(statement);
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
                f.store.close_chat_for_test(CHAT).await.unwrap();
                f.store.close_for_test().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn appends_are_searchable_after_resync_and_reopen_keeps_the_author_fallback() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let mut f = Fixture::new(&["first"]);
                let first = LedgerRowDraft {
                    at: AT.into(),
                    provider_meta: None,
                    data: LedgerRowData::ProviderRow {
                        message: parse_chat_message(&json!({
                            "type": "user-message",
                            "timestamp": AT,
                            "content": "syntheticmarker first",
                        }))
                        .unwrap()
                        .unwrap(),
                    },
                };
                let initial = seed(&f.store, "first", &[first]).await;
                f.controller.start().await.unwrap();
                let resync = f.controller.state.borrow().resync_tail.clone().unwrap();
                resync.wait().await;
                for suffix in ["second", "third"] {
                    let rows = f
                        .store
                        .with_pin_for_test("first", |pinned| {
                            pinned.append(
                                "first",
                                &initial.view_id,
                                &[message(&format!("syntheticmarker {suffix}"))],
                            )
                        })
                        .await
                        .unwrap();
                    f.controller.on_commit(&TranscriptCommitEvent::Rows {
                        chat_id: "first".into(),
                        view_id: initial.view_id.clone(),
                        rows,
                        queued_input: false,
                    });
                }
                let append = f
                    .controller
                    .state
                    .borrow()
                    .chat_tails
                    .get("first")
                    .unwrap()
                    .clone();
                append.wait().await;
                let result = f.search(&["first"], None).await.unwrap();
                assert_eq!(result.results[0].matched_message_count, 3);
                assert_eq!(
                    f.controller.state.borrow().admissions.indexed["first"].ordinal,
                    3
                );
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
                let disabled = f.search(&["first"], None).await.unwrap_err();
                assert_eq!(
                    disabled.downcast_ref::<DomainError>().unwrap().code,
                    ErrorCode::SEARCH_INDEX_UNAVAILABLE
                );
                let reopened = TranscriptSearchController::new(TranscriptSearchControllerDeps {
                    list_chat_ids: Rc::new(|| vec!["first".into()]),
                    has_chat: Rc::new(|id| id == "first"),
                    store: f.store.clone(),
                    ledger: f.controller.deps.ledger.clone(),
                    adoption: f.adoption.clone(),
                    logger: f.controller.deps.logger.clone(),
                    service: TranscriptSearchService::new(
                        garcon_search::transcript_search_service::TranscriptSearchServiceOptions {
                            workspace_directory: f._workspace.path().into(),
                            logger: f.controller.deps.logger.clone(),
                            reader_request_timeout: None,
                        },
                    ),
                    timeout: None,
                    activities: f.controller.deps.activities.clone(),
                });
                let path = f.workspace().join("transcript-search/index.sqlite");
                rusqlite::Connection::open(&path)
                    .unwrap()
                    .execute_batch("DROP INDEX IF EXISTS search_chunks_role")
                    .unwrap();
                f.controller = reopened;
                f.controller.start().await.unwrap();
                let resync = f.controller.state.borrow().resync_tail.clone().unwrap();
                tokio::time::timeout(CLOSE_TIMEOUT, resync.wait())
                    .await
                    .unwrap();
                let rows = f
                    .store
                    .with_pin_for_test("first", |pinned| {
                        pinned.append(
                            "first",
                            &initial.view_id,
                            &[message("syntheticmarker fourth")],
                        )
                    })
                    .await
                    .unwrap();
                f.controller.on_commit(&TranscriptCommitEvent::Rows {
                    chat_id: "first".into(),
                    view_id: initial.view_id.clone(),
                    rows,
                    queued_input: false,
                });
                let append = f
                    .controller
                    .state
                    .borrow()
                    .chat_tails
                    .get("first")
                    .unwrap()
                    .clone();
                append.wait().await;
                let indexed = f.controller.deps.service.chat_states().await.unwrap();
                for (role, count) in [(ChatSearchRole::User, 1), (ChatSearchRole::Assistant, 3)] {
                    let result = f.search_role(&["first"], None, Some(role)).await.unwrap();
                    assert_eq!(result.results[0].matched_message_count, count);
                }
                {
                    let admissions = &mut f.controller.state.borrow_mut().admissions;
                    admissions.indexed.remove("first");
                    admissions.snapshots.remove("first");
                }
                f.controller.catalog_may_have_changed("first");
                while !f
                    .controller
                    .state
                    .borrow()
                    .admissions
                    .snapshots
                    .contains_key("first")
                {
                    tokio::task::yield_now().await;
                }
                f.controller.delete_chat("removed");
                tokio::task::yield_now().await;
                assert_eq!(f.controller.state.borrow().chat_tails.len(), 2);
                f.controller.drain(CLOSE_TIMEOUT).await.unwrap();
                assert_eq!(
                    f.controller.deps.service.chat_states().await.unwrap(),
                    indexed
                );
                f.controller.release_index().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[derive(Debug, PartialEq, Eq)]
struct AppendWork {
    rows_read: u64,
    chunks: i64,
    fts: i64,
    indexed_through: u64,
}

#[tokio::test]
async fn sequential_appends_remain_linear_in_appended_rows() {
    const PREFIXES: [u64; 2] = [64, 8192];
    const APPENDED: u64 = 200;
    const ROUNDS: u64 = 12;

    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(120), async {
                for prefix_rows in PREFIXES {
                    let f = Fixture::new(&["linear"]);
                    let recorder =
                        garcon_ledger::storage_gate::Recorder::install(f._workspace.path());
                    let view = seed(
                        &f.store,
                        "linear",
                        &(1..=prefix_rows)
                            .map(|ordinal| message(&format!("Synthetic prefix {ordinal}")))
                            .collect::<Vec<_>>(),
                    )
                    .await;
                    f.controller.start().await.unwrap();
                    let index = rusqlite::Connection::open_with_flags(
                        f._workspace
                            .path()
                            .join("transcript-search")
                            .join("index.sqlite"),
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )
                    .unwrap();
                    let count = |table: &str| {
                        index
                            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                                row.get::<_, i64>(0)
                            })
                            .unwrap()
                    };
                    let resync = f.controller.state.borrow().resync_tail.clone().unwrap();
                    resync.wait().await;
                    assert_eq!(
                        recorder.replayed_rows(),
                        prefix_rows,
                        "prefix {prefix_rows}"
                    );
                    assert_eq!(
                        count("search_chunks"),
                        prefix_rows as i64,
                        "prefix {prefix_rows}"
                    );
                    assert_eq!(
                        count("search_chunks_fts"),
                        prefix_rows as i64,
                        "prefix {prefix_rows}"
                    );

                    let mut series = Vec::new();
                    for round in 0..ROUNDS {
                        let (read, chunks, fts) = (
                            recorder.replayed_rows(),
                            count("search_chunks"),
                            count("search_chunks_fts"),
                        );
                        let rows = (0..APPENDED)
                            .map(|index| message(&format!("Synthetic suffix {round} {index}")))
                            .collect::<Vec<_>>();
                        let rows = f
                            .store
                            .with_pin_for_test("linear", |pinned| {
                                pinned.append("linear", &view.view_id, &rows)
                            })
                            .await
                            .unwrap();
                        f.controller.on_commit(&TranscriptCommitEvent::Rows {
                            chat_id: "linear".into(),
                            view_id: view.view_id.clone(),
                            rows,
                            queued_input: false,
                        });
                        let append = f.controller.state.borrow().chat_tails["linear"].clone();
                        append.wait().await;
                        series.push(AppendWork {
                            rows_read: recorder.replayed_rows() - read,
                            chunks: count("search_chunks") - chunks,
                            fts: count("search_chunks_fts") - fts,
                            indexed_through:
                                f.controller.state.borrow().admissions.indexed["linear"].ordinal,
                        });
                    }
                    f.controller.close(CLOSE_TIMEOUT).await.unwrap();

                    for (round, work) in series.iter().enumerate() {
                        assert_eq!(
                            work,
                            &AppendWork {
                                rows_read: APPENDED,
                                chunks: APPENDED as i64,
                                fts: APPENDED as i64,
                                indexed_through: prefix_rows + (round as u64 + 1) * APPENDED,
                            },
                            "prefix {prefix_rows}, append {round}"
                        );
                    }
                }
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn disabling_cancels_an_adoption_and_cleans_up_the_derived_index() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&["legacy"]);
                f.controller.initialize(true).await.unwrap();
                f.adoption.started.notified().await;
                f.controller.disable_and_delete().await.unwrap();
                assert!(f.store.existing_current_view("legacy").unwrap().is_none());
                assert!(!f._workspace.path().join("transcript-search").exists());
                let error = f.search(&[], None).await.unwrap_err();
                assert_eq!(
                    error.downcast_ref::<DomainError>().unwrap().code,
                    ErrorCode::TRANSCRIPT_SEARCH_DISABLED
                );
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn disabling_prevents_fresh_adoption_before_probing() {
    disable_parked_adoption(false).await;
}

#[tokio::test]
async fn disabling_prevents_fresh_adoption_after_probing() {
    disable_parked_adoption(true).await;
}

async fn disable_parked_adoption(after_probe: bool) {
    use std::pin::pin;

    use futures::poll;

    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&["legacy"]);
                let pacer = &f.controller.ingest_pacer.debt_ms;
                let held = pacer.lock().await;
                let resync = Rc::new(Notify::new());
                let _listener = f.controller.on_status_changed(Rc::new({
                    let resync = resync.clone();
                    move |status| {
                        if status.resync.is_some() {
                            resync.notify_one();
                        }
                    }
                }));
                f.controller.initialize(true).await.unwrap();
                resync.notified().await;
                let tail = f.controller.state.borrow().resync_tail.clone().unwrap();
                let held = if after_probe {
                    let mut next = pin!(pacer.lock());
                    assert!(poll!(next.as_mut()).is_pending());
                    drop(held);
                    let held = next.await;
                    while !f
                        .controller
                        .state
                        .borrow()
                        .admissions
                        .adopting
                        .contains("legacy")
                    {
                        tokio::task::yield_now().await;
                    }
                    held
                } else {
                    assert!(f.controller.state.borrow().admissions.adopting.is_empty());
                    held
                };
                let mut disable = pin!(f.controller.disable_and_delete());
                assert!(poll!(disable.as_mut()).is_pending());
                if !after_probe {
                    f.adoption.unavailable.set(true);
                    f.adoption.gate.notify_one();
                }
                drop(held);
                tail.wait().await;
                let calls = f.adoption.calls.borrow().clone();
                let (adopting, failures) = {
                    let admissions = &f.controller.state.borrow().admissions;
                    (admissions.adopting.len(), admissions.adoption_failed.len())
                };
                let states = f.controller.deps.service.chat_states().await.unwrap();
                disable.await.unwrap();
                assert!(calls.is_empty(), "fresh adoption calls: {calls:?}");
                assert_eq!(adopting, 0);
                assert_eq!(failures, 0);
                assert!(states.is_empty(), "{states:?}");
                assert!(f.store.existing_current_view("legacy").unwrap().is_none());
                assert!(!f._workspace.path().join("transcript-search").exists());
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[derive(Default)]
struct CloseOnWorkerAdmission(RefCell<Option<Box<dyn FnOnce()>>>);

impl AgentLogger for CloseOnWorkerAdmission {
    fn debug(&self, _: &str, _: Option<&indexmap::IndexMap<String, Opaque>>) {}

    fn info(&self, message: &str, _: Option<&indexmap::IndexMap<String, Opaque>>) {
        if message == "Transcript search enabled" {
            let close = self.0.take();
            if let Some(close) = close {
                close();
            }
        }
    }

    fn warn(&self, _: &str, _: Option<&indexmap::IndexMap<String, Opaque>>) {}

    fn error(&self, _: &str, _: Option<&indexmap::IndexMap<String, Opaque>>) {}
}

#[tokio::test]
async fn closing_during_opening_rejects_late_worker_admission() {
    use garcon_base::event_loop::spawn_started;
    use garcon_contract::chat_search::TranscriptSearchPhase;

    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let logger = Rc::new(CloseOnWorkerAdmission::default());
                let f = Fixture::with_logger(tempfile::tempdir().unwrap(), &[], logger.clone());
                let opening = Rc::new(Cell::new(false));
                let _listener = f.controller.on_status_changed(Rc::new({
                    let opening = opening.clone();
                    move |status| {
                        if status.phase == TranscriptSearchPhase::Opening {
                            opening.set(true);
                        }
                    }
                }));
                let (closed, wait_closed) = tokio::sync::oneshot::channel();
                logger.0.replace(Some(Box::new({
                    let controller = Rc::downgrade(&f.controller);
                    move || {
                        assert!(opening.get());
                        let controller = controller.upgrade().unwrap();
                        assert!(!controller.enabled());
                        let close = spawn_started(async move {
                            controller.drain(CLOSE_TIMEOUT).await.unwrap();
                            controller.release_index().await.unwrap();
                        });
                        assert!(closed.send(close).is_ok());
                    }
                })));
                let admitted = f.controller.start().await;
                wait_closed.await.unwrap().await.unwrap();
                let has_resync = f.controller.state.borrow().resync_tail.is_some();
                let error = f.search(&[], None).await.unwrap_err();
                let error = error.downcast_ref::<DomainError>().unwrap();
                assert_eq!(
                    (error.status, error.code),
                    (503, ErrorCode::SEARCH_INDEX_UNAVAILABLE)
                );
                assert!(!f.controller.enabled());

                let database = f._workspace.path().join("transcript-search/index.sqlite");
                assert!(database.is_file());
                let service = TranscriptSearchService::new(
                    garcon_search::transcript_search_service::TranscriptSearchServiceOptions {
                        workspace_directory: f._workspace.path().into(),
                        logger,
                        reader_request_timeout: None,
                    },
                );
                service.enable(&CancellationToken::new()).await.unwrap();
                assert!(service.chat_states().await.unwrap().is_empty());
                service.close().await.unwrap();

                assert!(!has_resync, "late admission queued a resync after close");
                assert!(admitted.is_err(), "opening reported success after close");
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn readiness_retries_failed_adoption_after_the_outstanding_attempt_settles() {
    use garcon_base::listener_set::ListenerSet;
    use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
    use garcon_contract::{chat_id::ChatId, preambles::ChatPreambleSelection};
    use garcon_interface::execution_runtime::ExecutorAvailability;
    use garcon_js::optional_nullable::OptionalNullable;

    use super::super::startup::observe_search_source_availability;

    const TARGET: &str = "1000000000000001";
    const LOCAL: &str = "1000000000000002";
    const OTHER: &str = "1000000000000003";
    const WORKER: &str = "22222222-2222-4222-8222-222222222222";
    const OTHER_WORKER: &str = "33333333-3333-4333-8333-333333333333";

    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let workspace = tempfile::tempdir().unwrap();
                let registry = ChatRegistry::open(workspace.path()).await.unwrap();
                for (chat, executor) in [
                    (TARGET, Some(WORKER)),
                    (LOCAL, None),
                    (OTHER, Some(OTHER_WORKER)),
                ] {
                    let mut entry = NewChatRegistryEntry::new(
                        ChatId::parse_str(chat).unwrap(),
                        "shell".into(),
                        "fixture-model".into(),
                        "/fixture".into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: vec![],
                        },
                    );
                    if let Some(executor) = executor {
                        entry.entry.executor_id = OptionalNullable::some(executor.into());
                    }
                    registry.add_chat(entry).unwrap();
                }
                registry.flush().await.unwrap();
                let f = Fixture::new(&[TARGET]);
                let availability = ListenerSet::default();
                let off =
                    observe_search_source_availability(&registry, &f.controller, |listener| {
                        availability.subscribe(listener)
                    });
                let publish = |state| {
                    for listener in availability.iter_live() {
                        listener(WORKER, state);
                    }
                };
                f.adoption.unavailable.set(true);
                f.controller.initialize(true).await.unwrap();
                f.adoption.started.notified().await;
                let pending = f.controller.tasks.len();
                publish(ExecutorAvailability::Offline);
                publish(ExecutorAvailability::Reconnecting);
                assert_eq!(f.controller.tasks.len(), pending);
                publish(ExecutorAvailability::Ready);
                assert_eq!(
                    f.controller.tasks.len(),
                    pending + 1,
                    "only the ready worker's chat wakes"
                );
                drop(off);
                publish(ExecutorAvailability::Ready);
                assert_eq!(f.controller.tasks.len(), pending + 1);
                f.adoption.gate.notify_one();
                f.adoption.started.notified().await;
                let during = f.search(&[TARGET], None).await.unwrap();
                assert_eq!(during.index.indexed_chat_count, 0);
                assert_eq!(during.index.unindexed_chat_count, 1);
                assert_eq!(f.adoption.calls.borrow().as_slice(), [TARGET, TARGET]);
                let tail = f
                    .controller
                    .state
                    .borrow()
                    .chat_tails
                    .get(TARGET)
                    .cloned()
                    .unwrap();
                f.adoption.gate.notify_one();
                tail.wait().await;
                let result = f.search(&[TARGET], None).await.unwrap();
                assert_eq!(result.index.failed_chat_count, 0);
                assert_eq!(result.results[0].chat_id, TARGET);
                f.controller
                    .source_available(TARGET, &f.store.capture_chat_key(TARGET).unwrap())
                    .await;
                assert_eq!(f.adoption.calls.borrow().len(), 2);
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchCase {
    query: String,
    allowed_chat_ids: Vec<String>,
    sort: ChatSearchSort,
    mode: Option<ChatSearchResultMode>,
    text_tokens: Option<Vec<String>>,
    offset: f64,
    limit: Option<f64>,
    snippet_limit: Option<f64>,
}

async fn search_catalog(case: SearchCase, state: &str, phases: &mut WatchdogPhases) -> Value {
    let f = Fixture::new(&["first", "second"]);
    let logger = create_logger("search:test");
    let _stalls = Subscription::new(f.controller.deps.activities.monitor_event_loop_stalls(
        move |stall| {
            logger.warn(&format!(
                "Event loop stalled, stallMs: {}, heapUsedMb: {}, activities: {:?}",
                stall.stall_ms, stall.heap_used_mb, stall.activities,
            ));
        },
        Default::default(),
    ));
    phases.enter("seed first ledger (cold open and initial rows)");
    seed(
        &f.store,
        "first",
        &[
            message("syntheticmarker alpha"),
            message("syntheticmarker bravo"),
            message("unrelated text"),
        ],
    )
    .await;
    phases.enter("seed second ledger (cold open and initial rows)");
    seed(&f.store, "second", &[message("syntheticmarker charlie")]).await;
    let signal = CancellationToken::new();
    match state {
        "closed" => {
            phases.enter("close before query");
            f.controller.close(CLOSE_TIMEOUT).await.unwrap();
        }
        "disabled" => (),
        "ready" | "aborted" => {
            phases.enter("start search controller");
            f.controller.start().await.unwrap();
            phases.enter("wait for initial search resync");
            let tail = f.controller.state.borrow().resync_tail.clone().unwrap();
            tail.wait().await;
            if state == "aborted" {
                signal.cancel();
            }
        }
        other => panic!("unknown search fixture state: {other}"),
    }
    phases.enter("search query");
    let result = f
        .controller
        .search(TranscriptSearchOptions {
            role: None,
            query: &case.query,
            text_tokens: case.text_tokens.as_deref(),
            allowed_chat_ids: &case.allowed_chat_ids,
            sort: case.sort,
            mode: case.mode,
            offset: case.offset,
            limit: case.limit,
            snippet_limit: case.snippet_limit,
            signal: (state == "aborted").then_some(&signal),
        })
        .await;
    phases.enter("close search controller");
    f.controller.close(CLOSE_TIMEOUT).await.unwrap();
    match result {
        Ok(result) => garcon_js::json::from_str(&serde_json::to_string(&result).unwrap()).unwrap(),
        Err(error) => {
            if let Some(error) = error.downcast_ref::<DomainError>() {
                json!({"code": error.code.as_str(), "message": error.message, "status": error.status, "retryable": error.retryable})
            } else {
                assert_eq!(error_metadata(error.as_ref()).name, "AbortError");
                json!({"aborted": true})
            }
        }
    }
}

#[test]
fn controller_queries_match_the_original() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/search-controller");
    let mut index = 0;
    replay(cases, |function, args| {
        if function != "searchCatalog" {
            return Err(CaseError::unhandled(function));
        }
        let input = unknown(function, args.first())?;
        let case = serde_json::from_value(input.into_owned())
            .map_err(|error| CaseError::undeliverable(error.to_string()))?;
        let state = args.get(1).and_then(Value::as_str).unwrap_or("ready");
        let label = format!("{function} replay case {index} ({state})");
        index += 1;
        eprintln!("Starting {label}");
        Ok(LocalSet::new().block_on(
            &runtime,
            with_watchdog(
                &label,
                Duration::from_secs(15),
                "create search fixture",
                async |phases| search_catalog(case, state, phases).await,
            ),
        ))
    });
}

#[tokio::test]
async fn status_listeners_may_query_and_resubscribe_while_a_status_is_announced() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&[]);
                let weak = Rc::downgrade(&f.controller);
                let own_seen = Rc::new(RefCell::new(Vec::new()));
                let sibling_seen = Rc::new(RefCell::new(Vec::new()));
                let added_seen = Rc::new(RefCell::new(Vec::new()));
                let acted = Rc::new(Notify::new());
                let added = Rc::new(RefCell::new(None::<Subscription>));
                let own = Rc::new(RefCell::new(None));
                own.replace(Some(f.controller.on_status_changed(Rc::new({
                    let (own_seen, added_seen) = (own_seen.clone(), added_seen.clone());
                    let (acted, added, own) = (acted.clone(), added.clone(), own.clone());
                    move |status: &TranscriptSearchStatusV1| {
                        let controller = weak.upgrade().unwrap();
                        controller.query_stats();
                        own_seen
                            .borrow_mut()
                            .push((status.phase, controller.status() == *status));
                        if !controller.enabled() {
                            return;
                        }
                        controller.delete_chat("1700000000000000");
                        added.replace(Some(controller.on_status_changed(Rc::new({
                            let added_seen = added_seen.clone();
                            move |status: &TranscriptSearchStatusV1| {
                                added_seen.borrow_mut().push(status.phase);
                            }
                        }))));
                        drop(own.borrow_mut().take());
                        acted.notify_one();
                    }
                }))));
                let _sibling = f.controller.on_status_changed(Rc::new({
                    let sibling_seen = sibling_seen.clone();
                    move |status: &TranscriptSearchStatusV1| {
                        sibling_seen.borrow_mut().push(status.phase);
                    }
                }));

                f.controller.initialize(true).await.unwrap();
                acted.notified().await;
                f.controller.disable_and_delete().await.unwrap();

                let own_seen = own_seen.borrow().clone();
                assert!(own_seen.iter().all(|(_, current)| *current), "{own_seen:?}");
                let own_phases: Vec<_> = own_seen.iter().map(|(phase, _)| *phase).collect();
                let added_seen = added_seen.borrow().clone();
                assert!(added_seen.len() >= 2, "{added_seen:?}");
                assert_eq!(added_seen.first(), own_phases.last());
                let mut expected = own_phases.clone();
                expected.extend_from_slice(&added_seen[1..]);
                assert_eq!(*sibling_seen.borrow(), expected);
                added.borrow_mut().take();
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn close_reports_success_only_after_a_failed_teardown_released_the_index_writer() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&[]);
                f.controller.initialize(true).await.unwrap();
                assert!(f.controller.deps.service.chat_states().await.is_ok());
                let _fault = garcon_base::panic_containment::test_fault::arm_once("search.close");
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
                assert!(f.controller.index_released());
                assert!(f.controller.deps.service.chat_states().await.is_err());
                f.controller.close(CLOSE_TIMEOUT).await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_release_that_cannot_finish_fails_and_a_later_release_completes_it() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&[]);
                f.controller.initialize(true).await.unwrap();
                {
                    let _fault = garcon_base::panic_containment::test_fault::arm_times(
                        "search.close",
                        usize::MAX,
                    );
                    f.controller.close(CLOSE_TIMEOUT).await.unwrap();
                    assert!(!f.controller.index_released());
                    assert!(f.controller.deps.service.chat_states().await.is_ok());
                    assert!(matches!(
                        f.controller.deps.service.scan_chat_states().await,
                        Err(SearchServiceError::Unavailable)
                    ));
                    assert!(f.controller.release_index().await.is_err());
                    assert!(!f.controller.index_released());
                }
                assert!(f.controller.initialize(true).await.is_err());
                f.controller.release_index().await.unwrap();
                assert!(f.controller.index_released());
                assert!(f.controller.deps.service.chat_states().await.is_err());
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_drain_timeout_is_reported_when_retirement_must_finish_the_teardown() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&["legacy"]);
                f.adoption.ignores_abort.set(true);
                f.controller.initialize(true).await.unwrap();
                f.adoption.started.notified().await;
                {
                    let _fault =
                        garcon_base::panic_containment::test_fault::arm_times("search.close", 2);
                    let error = f
                        .controller
                        .close(Duration::from_millis(200))
                        .await
                        .unwrap_err();
                    assert_eq!(
                        error.to_string(),
                        "server: transcript search drain timed out"
                    );
                    assert!(!f.controller.index_released());
                    f.controller.release_index().await.unwrap();
                }
                assert!(f.controller.index_released());
                assert!(f.controller.deps.service.chat_states().await.is_err());
                f.adoption.gate.notify_one();
                f.controller.tasks.wait().await;
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn unsubscribe_can_reenter_a_sealed_search_controller() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(&[]);
            let called = Rc::new(Cell::new(false));
            let observed = called.clone();
            let weak = Rc::downgrade(&f.controller);
            let subscription = Subscription::new(move || {
                let controller = weak.upgrade().unwrap();
                assert!(
                    controller.state.try_borrow_mut().is_ok(),
                    "unsubscribe retained the search state borrow"
                );
                assert!(matches!(
                    controller.state.borrow().admission,
                    Admission::Closed { .. }
                ));
                controller.seal();
                observed.set(true);
            });
            let previous = f
                .controller
                .state
                .borrow_mut()
                .unsubscribe
                .replace(subscription);
            drop(previous);
            f.controller.drain(CLOSE_TIMEOUT).await.unwrap();
            assert!(called.get());
            f.controller.release_index().await.unwrap();
            f.controller.seal();
            assert!(matches!(
                f.controller.state.borrow().admission,
                Admission::Closed {
                    jobs_drained: true,
                    index_released: true
                }
            ));
        })
        .await;
}
