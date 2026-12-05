use garcon_base::{
    log::{Logger, create_agent_logger, create_logger},
    subscription::Subscription,
};
use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::{
    chat_types::{AssistantMessage, parse_chat_message},
    cli_presentation::{CliBodyDisclosure, CliRowFormat},
};
use garcon_ledger::{
    contracts::{LedgerCliRowNoticeDetail, LedgerNoticeDetail, LedgerRowDraft, transcript_view_id},
    store::{InitializeViewInput, TranscriptLedgerStoreOptions},
};
use serde::Deserialize;
use std::path::Path;
use std::process::Command;
use tokio::{sync::Notify, task::LocalSet};

use super::*;
use crate::test_support::{WatchdogPhases, with_watchdog};

const AT: &str = "2030-01-01T12:00:00.000Z";
const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

struct Adoption {
    store: Rc<TranscriptLedgerStore>,
    gate: Notify,
    started: Notify,
    calls: RefCell<Vec<String>>,
    unavailable: Cell<bool>,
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
        tokio::select! {
            () = self.gate.notified() => {
                if self.unavailable.replace(false) {
                    return Err(NamedError {
                        name: "Error".into(),
                        message: "Executor unavailable".into(),
                        code: Some("EXECUTOR_UNAVAILABLE".into()),
                    }.into());
                }
                Ok(seed(&self.store, chat_id, &[message("syntheticmarker legacy")]))
            },
            () = signal.cancelled() => Err(NamedError { name: "AbortError".into(), message: "Aborted".into(), code: None }.into()),
        }
    }
}

struct Fixture {
    controller: Rc<TranscriptSearchController>,
    store: Rc<TranscriptLedgerStore>,
    registry: Rc<RefCell<Vec<String>>>,
    adoption: Rc<Adoption>,
    _workspace: tempfile::TempDir,
}

impl Fixture {
    fn new(ids: &[&str]) -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let activities = Rc::<ActivityTracker>::default();
        let store = Rc::new(
            TranscriptLedgerStore::new(
                workspace.path().join("ledgers").to_str().unwrap(),
                TranscriptLedgerStoreOptions {
                    activity_tracker: Some(activities.clone()),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            Default::default(),
        ));
        let logger = create_agent_logger("search");
        let registry = Rc::new(RefCell::new(
            ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
        ));
        let adoption = Rc::new(Adoption {
            store: store.clone(),
            gate: Notify::new(),
            started: Notify::new(),
            calls: RefCell::default(),
            unavailable: Cell::default(),
        });
        let controller = TranscriptSearchController::new(TranscriptSearchControllerDeps {
            list_chat_ids: Rc::new({
                let registry = registry.clone();
                move || registry.borrow().clone()
            }),
            has_chat: Rc::new({
                let registry = registry.clone();
                move |id| registry.borrow().iter().any(|item| item == id)
            }),
            store: store.clone(),
            ledger,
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
        });
        Self {
            controller,
            store,
            registry,
            adoption,
            _workspace: workspace,
        }
    }

    async fn search(
        &self,
        ids: &[&str],
        signal: Option<&CancellationToken>,
    ) -> ExecutorResult<ChatSearchResponse> {
        let ids = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        self.controller
            .search(TranscriptSearchOptions {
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

fn seed(store: &TranscriptLedgerStore, chat_id: &str, rows: &[LedgerRowDraft]) -> TranscriptView {
    store
        .initialize_current_view(
            chat_id,
            InitializeViewInput {
                view_id: Some(transcript_view_id(&format!("view-{chat_id}")).unwrap()),
                content_start_ordinal: 1,
                rows,
            },
        )
        .unwrap()
}

#[test]
fn does_not_index_preamble_application_notices_or_their_titles() {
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
    );
    let rows = searchable_rows(fixture.store.current_rows("first").unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ordinal, 2);
    assert_eq!(rows[0].row.body, "Synthetic visible answer");
}

#[tokio::test]
async fn tlv5_adopt_05_preserves_quarantine_in_frozen_history_but_not_context_search_or_preview() {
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
                    detail: LedgerNoticeDetail::Other(json!({"type": "ordinary-notice"}).into()),
                },
            },
            quarantine.clone(),
        ],
    );
    let rows = fixture.store.current_rows("first").unwrap();
    let frozen = frozen_conversation_drafts(&rows);
    assert_eq!(frozen.len(), 2);
    assert_eq!(frozen[0].data, rows[0].data);
    assert_eq!(frozen[1].data, quarantine.data);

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

    let edges = fixture.store.preview_edges("first", &view.view_id).unwrap();
    let preview = preview_messages(&edges).unwrap();
    assert_eq!(&preview.first, answer);
    assert_eq!(&preview.last, answer);

    let search = searchable_rows(rows);
    assert_eq!(search.len(), 1);
    assert_eq!(search[0].ordinal, 1);
    assert_eq!(search[0].row.body, "Synthetic visible answer");
}

#[test]
fn keeps_discovery_inter_agent_and_cli_audit_rows_out_of_search() {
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
    seed(&f.store, "first", &drafts);
    let searchable = searchable_rows(f.store.current_rows("first").unwrap());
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
}

#[tokio::test]
async fn startup_backfills_sequentially_without_query_side_adoption_and_only_indexes_current_views()
{
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&["first", "legacy"]);
                let first = seed(&f.store, "first", &[message("syntheticmarker first")]);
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
                let job = f.controller.resync_tail.borrow().clone().unwrap();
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

#[tokio::test]
async fn append_uses_the_committed_frontier_and_reopen_reuses_the_durable_index() {
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let f = Fixture::new(&["first"]);
                let initial = seed(&f.store, "first", &[message("syntheticmarker first")]);
                f.controller.start().await.unwrap();
                let resync = f.controller.resync_tail.borrow().clone().unwrap();
                resync.wait().await;
                for suffix in ["second", "third"] {
                    let rows = f
                        .store
                        .append(
                            "first",
                            &initial.view_id,
                            &[message(&format!("syntheticmarker {suffix}"))],
                        )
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
                    .chat_tails
                    .borrow()
                    .get("first")
                    .unwrap()
                    .clone();
                append.wait().await;
                let result = f.search(&["first"], None).await.unwrap();
                assert_eq!(result.results[0].matched_message_count, 3);
                assert_eq!(f.controller.admissions.borrow().indexed["first"].ordinal, 3);
                let indexed = f.controller.deps.service.chat_states().await.unwrap();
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
                reopened.start().await.unwrap();
                let resync = reopened.resync_tail.borrow().clone().unwrap();
                resync.wait().await;
                assert_eq!(reopened.deps.service.chat_states().await.unwrap(), indexed);
                reopened.close(CLOSE_TIMEOUT).await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

// What one append costs through the real workers: the ledger rows the controller
// replays and the rows the derived index gains.
#[derive(Debug, PartialEq, Eq)]
struct AppendWork {
    rows_read: u64,
    chunks: i64,
    fts: i64,
    indexed_through: u64,
}

// The original's counters for the same prefixes and appends, from its real
// controller, service and workers.
fn original_append_work(prefixes: [u64; 2], appended: usize, rounds: usize) -> Value {
    let output = Command::new("bun")
        .arg("crates/garcon-controller/tests/oracles/search-append-work.ts")
        .args(prefixes.map(|rows| rows.to_string()))
        .args([appended.to_string(), rounds.to_string()])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    garcon_js::json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
async fn sequential_appends_remain_linear_in_appended_rows() {
    const PREFIXES: [u64; 2] = [64, 8192];
    const APPENDED: u64 = 200;
    const ROUNDS: u64 = 12;

    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(120), async {
                let original = original_append_work(PREFIXES, APPENDED as usize, ROUNDS as usize);
                for (prefix_rows, run) in PREFIXES
                    .into_iter()
                    .zip(original["runs"].as_array().unwrap())
                {
                    let f = Fixture::new(&["linear"]);
                    let view = seed(
                        &f.store,
                        "linear",
                        &(1..=prefix_rows)
                            .map(|ordinal| message(&format!("Synthetic prefix {ordinal}")))
                            .collect::<Vec<_>>(),
                    );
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
                    let resync = f.controller.resync_tail.borrow().clone().unwrap();
                    resync.wait().await;
                    assert_eq!(f.store.replayed_rows(), prefix_rows, "prefix {prefix_rows}");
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
                            f.store.replayed_rows(),
                            count("search_chunks"),
                            count("search_chunks_fts"),
                        );
                        let rows = (0..APPENDED)
                            .map(|index| message(&format!("Synthetic suffix {round} {index}")))
                            .collect::<Vec<_>>();
                        let rows = f.store.append("linear", &view.view_id, &rows).unwrap();
                        f.controller.on_commit(&TranscriptCommitEvent::Rows {
                            chat_id: "linear".into(),
                            view_id: view.view_id.clone(),
                            rows,
                            queued_input: false,
                        });
                        let append = f.controller.chat_tails.borrow()["linear"].clone();
                        append.wait().await;
                        series.push(AppendWork {
                            rows_read: f.store.replayed_rows() - read,
                            chunks: count("search_chunks") - chunks,
                            fts: count("search_chunks_fts") - fts,
                            indexed_through: f.controller.admissions.borrow().indexed["linear"]
                                .ordinal,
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
                        let expected = &run["series"][round];
                        assert_eq!(
                            json!({
                                "rowsRead": work.rows_read,
                                "chunks": work.chunks,
                                "fts": work.fts,
                                "indexedThrough": work.indexed_through,
                            }),
                            json!({
                                "rowsRead": expected["rowsRead"],
                                "chunks": expected["chunks"],
                                "fts": expected["fts"],
                                "indexedThrough": expected["indexedThrough"],
                            }),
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
                    .chat_tails
                    .borrow()
                    .get(TARGET)
                    .cloned()
                    .unwrap();
                f.adoption.gate.notify_one();
                tail.wait().await;
                let result = f.search(&[TARGET], None).await.unwrap();
                assert_eq!(result.index.failed_chat_count, 0);
                assert_eq!(result.results[0].chat_id, TARGET);
                let key = f.store.capture_chat_key(TARGET).unwrap();
                f.controller.source_available(TARGET, &key).await;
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
    );
    phases.enter("seed second ledger (cold open and initial rows)");
    seed(&f.store, "second", &[message("syntheticmarker charlie")]);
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
            let tail = f.controller.resync_tail.borrow().clone().unwrap();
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
