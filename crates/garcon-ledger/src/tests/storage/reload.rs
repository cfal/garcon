use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    time::Duration,
};

use crate::{
    adoption::{RegisteredTranscriptChat, TranscriptSessionCache},
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, LedgerUserInputDetail, RunOrigin,
        RunOutcome, TranscriptView, transcript_view_id,
    },
    errors::TranscriptSinkClosedError,
    producer_lease::ProducerLease,
    reload::{
        NativeHistoryIntegration, ReloadChatEntry, TranscriptReloadIntegrations,
        TranscriptReloadOptions, TranscriptReloadRegistry, TranscriptReloadService,
        TranscriptReloadServiceOptions,
    },
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions},
    sqlite_operations::LedgerResult,
    store::{
        InitializeViewInput, LedgerAdmissionError, LedgerKey, LedgerPin, TranscriptLedgerStore,
        TranscriptReadSignal,
    },
    view_reader::TranscriptViewAdoption,
};
use futures::{StreamExt, future::LocalBoxFuture, stream};
use garcon_base::{
    detached_failures::DetachedFailures,
    keyed_lock::{KeyedLock, LockAborted},
    log::create_logger,
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_types::{AssistantMessage, ChatMessage, UserMessage},
    error_codes::ErrorCode,
    preamble_prefix::create_preamble_prefix,
    preambles::PendingPreambleBoundary,
    transcript_seed::{NativeSeedPlacement, NativeSeedReceiptInput, create_native_seed_receipt},
    ws_events::{ChatReloadPhase, ChatReloadProgress},
};
use garcon_interface::{
    domain_error::as_domain_error,
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow,
    },
    producer::{AgentEstablishedSession, AgentProducerEvent},
    resources::AgentInstanceCallOptions,
    transcript::{AgentChatReference, AgentNativeSessionRef},
    versioned_settings::VersionedSettings,
};
use garcon_js::clock::ManualClock;
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

use super::clear::{AdoptExisting, Execution, snapshot, store};

mod pending_handoff;
mod reload_cases;

const CHAT: &str = "1795856400000000";
const SOURCE: &str = "11111111-1111-4111-8111-111111111111";
const REPLACEMENT: &str = "22222222-2222-4222-8222-222222222222";
const AT: &str = "2026-11-28T09:00:00.000Z";
const SESSION: &str = "synthetic-session";
const CARRIED: &str = "<carried-context>Synthetic earlier context</carried-context>\n";

fn preamble() -> garcon_contract::preamble_prefix::PreamblePrefixApplication {
    create_preamble_prefix(&["Synthetic private preamble \u{1f680}"])
        .unwrap()
        .unwrap()
}

fn boundary() -> PendingPreambleBoundary {
    PendingPreambleBoundary::NewChat {
        ownership_epoch: "owner-1".into(),
    }
}

fn session() -> AgentEstablishedSession {
    AgentEstablishedSession {
        agent_session_id: SESSION.into(),
        native_session: Some(AgentNativeSessionRef {
            owner_id: "shell".into(),
            schema_version: 1,
            value: json!({"nativeId": "synthetic"}).into(),
        }),
        native_seed_receipt: Some(
            create_native_seed_receipt(NativeSeedReceiptInput {
                agent_session_id: SESSION,
                placement: NativeSeedPlacement::UserPrefix,
                prefix: CARRIED,
                format: None,
            })
            .unwrap(),
        ),
    }
}

fn user(content: String) -> UserMessage {
    UserMessage {
        timestamp: AT.into(),
        content,
        images: None,
        metadata: None,
        presentation: None,
    }
}

fn assistant(content: &str) -> ChatMessage {
    ChatMessage::Assistant(AssistantMessage {
        timestamp: AT.into(),
        content: content.into(),
        questions: None,
    })
}

fn initial_rows() -> Vec<LedgerRowDraft> {
    let notice = |message: &str, detail: Value| LedgerRowData::Notice {
        message: message.into(),
        detail: LedgerNoticeDetail::Other(detail.into()),
    };
    vec![
        LedgerRowData::ProviderRow {
            message: assistant("Frozen answer"),
        },
        notice(
            "Synthetic quarantine",
            json!({"type": "carryover-migration-quarantine",
            "artifactId": "artifact-1", "errorCode": "CARRYOVER_PARSE_FAILED"}),
        ),
        LedgerRowData::Session { detail: session() },
        notice(
            "Preambles applied",
            json!({"type": "preamble-application", "preambles": [
                {"id": "3502b645-222b-49d2-ac39-1c91f9fb1174", "title": "Synthetic rules"}
            ]}),
        ),
        LedgerRowData::UserInput {
            detail: LedgerUserInputDetail {
                client_message_id: Some("input-1".into()),
                message: user("Old input".into()),
                attachments: vec![],
                steer: false,
                preamble_boundary: Some(boundary()),
                preamble_prefix_receipt: Some(preamble().receipt),
            },
        },
        LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            origin: RunOrigin::Provider,
            error: None,
        },
    ]
    .into_iter()
    .map(|data| LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data,
    })
    .collect()
}

struct Registry {
    pending: RefCell<Option<PendingPreambleBoundary>>,
    flushes: Cell<usize>,
    clears: Cell<usize>,
    next_flush: RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    hidden: Cell<bool>,
}

impl TranscriptReloadRegistry for Registry {
    fn get_chat(&self, id: &str) -> Option<ReloadChatEntry> {
        (id == CHAT && !self.hidden.get()).then(|| ReloadChatEntry {
            transcript: RegisteredTranscriptChat {
                agent_id: "shell".into(),
                executor_id: Some("synthetic-executor".into()),
                ownership_epoch: "owner-1".into(),
                project_path: "/synthetic".into(),
                model: "synthetic".into(),
                settings_by_agent: Default::default(),
                session: TranscriptSessionCache {
                    agent_session_id: Some("stale-registry-cache".into()),
                    ..Default::default()
                },
                carry_over_revision: "synthetic-revision".into(),
                legacy_carryover: false,
            },
            pending_preamble_boundary: self.pending.borrow().clone(),
        })
    }

    fn clear_pending_preamble_boundary(&self, id: &str) -> LedgerResult<Option<ReloadChatEntry>> {
        self.clears.set(self.clears.get() + 1);
        self.pending.take();
        Ok(self.get_chat(id))
    }

    fn flush(&self) -> LocalBoxFuture<'_, LedgerResult<()>> {
        self.flushes.set(self.flushes.get() + 1);
        let barrier = self.next_flush.take();
        Box::pin(async move {
            if let Some((entered, release)) = barrier {
                entered.send(()).unwrap();
                release.await?;
            }
            Ok(())
        })
    }
}

#[derive(Clone, Copy, Default)]
enum NativeFixture {
    #[default]
    Complete,
    MissingTurn,
    WrongPreamble,
    WrongCarriedContext,
}

#[derive(Default)]
struct History {
    mode: Cell<NativeFixture>,
    loads: Cell<usize>,
    requests: RefCell<Vec<AgentChatReference>>,
    chunks: Cell<Option<NativeChunks>>,
    before_load: Cell<Option<Box<dyn FnOnce()>>>,
    first_page_hold: Cell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

type NativeChunks = Vec<LedgerResult<Vec<AgentImportedTranscriptRow>>>;

impl AgentHistoryImport for History {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        if let Some(check) = self.before_load.take() {
            check();
        }
        self.loads.set(self.loads.get() + 1);
        self.requests.borrow_mut().push(request.chat.clone());
        if let Some(chunks) = self.chunks.take() {
            return Box::pin(stream::iter(chunks));
        }
        assert_eq!(request.chat.agent_session_id.as_deref(), Some(SESSION));
        assert_eq!(request.chat.native_session, session().native_session);
        assert_eq!(
            request.chat.native_seed_receipt,
            session().native_seed_receipt
        );
        assert_eq!(request.chat.carry_over_revision, "synthetic-revision");
        let first = match self.mode.get() {
            NativeFixture::Complete => format!("{CARRIED}{}Visible question", preamble().prefix),
            NativeFixture::MissingTurn => return Box::pin(stream::empty()),
            NativeFixture::WrongPreamble => {
                format!("{CARRIED}<garcon-preambles version=\"2\">\nVisible question")
            }
            NativeFixture::WrongCarriedContext => {
                "<carried-context>Unexpected context</carried-context>\n".into()
            }
        };
        let rows = stream::iter([
            Ok(vec![AgentImportedTranscriptRow {
                message: ChatMessage::User(user(first)),
                provider_meta: Some(json!({"event": 1}).into()),
            }]),
            Ok(vec![AgentImportedTranscriptRow {
                message: assistant("Visible answer"),
                provider_meta: Some(json!({"event": 2}).into()),
            }]),
        ]);
        if let Some((entered, release)) = self.first_page_hold.take() {
            Box::pin(
                stream::once(async move {
                    entered.send(()).unwrap();
                    release.await.unwrap();
                    rows
                })
                .flatten(),
            )
        } else {
            Box::pin(rows)
        }
    }
}

struct Integrations(Rc<History>);

impl TranscriptReloadIntegrations for Integrations {
    fn require(
        &self,
        agent: &str,
        executor: Option<&str>,
    ) -> LedgerResult<NativeHistoryIntegration> {
        assert_eq!((agent, executor), ("shell", Some("synthetic-executor")));
        Ok(NativeHistoryIntegration {
            agent_id: agent.into(),
            settings: Rc::new(VersionedSettings::new(
                AgentSettingsEnvelope {
                    owner_id: agent.into(),
                    schema_version: 1,
                    values: json!({}).into(),
                },
                vec![],
                None,
            )),
            native_history_import: Some(self.0.clone()),
        })
    }
}

struct ObservedAdoption {
    inner: AdoptExisting,
    ensured: Cell<usize>,
    settled: RefCell<Option<oneshot::Sender<()>>>,
}

impl TranscriptViewAdoption for ObservedAdoption {
    fn ensure<'a>(
        &'a self,
        key: &'a LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        self.ensured.set(self.ensured.get() + 1);
        Box::pin(async move {
            let view = self.inner.ensure(key, signal).await?;
            let settled = self.settled.borrow_mut().take();
            if let Some(settled) = settled {
                let _ = settled.send(());
            }
            Ok(view)
        })
    }
}

struct Fixture {
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    reload: Rc<TranscriptReloadService>,
    registry: Rc<Registry>,
    history: Rc<History>,
    execution: Rc<Execution>,
    adoption: Rc<ObservedAdoption>,
    transferring: Rc<Cell<bool>>,
    reopened: Rc<Cell<usize>>,
    reopened_lease: Rc<RefCell<Option<Rc<ProducerLease>>>>,
    pin: RefCell<Option<LedgerPin>>,
    mutation_lock: Rc<KeyedLock>,
}

impl Fixture {
    fn hold_next_flush(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, flushing) = oneshot::channel();
        let (release, hold) = oneshot::channel();
        self.registry.next_flush.replace(Some((entered, hold)));
        (flushing, release)
    }
}

async fn fixture(path: &Path, replacement: &str) -> Fixture {
    fixture_with_rows(store(path, replacement), &initial_rows(), 3).await
}

async fn managed_fixture(path: &Path, fail_reopen: bool) -> (Fixture, crate::store::LedgerKey) {
    let f =
        fixture_with_restore_fault(store(path, REPLACEMENT), &initial_rows(), 3, fail_reopen).await;
    f.pin.take();
    let key = f.store.capture_chat_key(CHAT).unwrap();
    (f, key)
}

async fn fixture_with_rows(
    store: Rc<TranscriptLedgerStore>,
    rows: &[LedgerRowDraft],
    content_start_ordinal: u64,
) -> Fixture {
    fixture_with_restore_fault(store, rows, content_start_ordinal, false).await
}

async fn fixture_with_restore_fault(
    store: Rc<TranscriptLedgerStore>,
    rows: &[LedgerRowDraft],
    content_start_ordinal: u64,
    fail_reopen: bool,
) -> Fixture {
    let pin = store.pin_chat_for_test(CHAT).await.unwrap();
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(SOURCE).unwrap()),
                content_start_ordinal,
                rows,
            },
        )
        .unwrap();
    let ledger = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        TranscriptLedgerServiceOptions::default(),
    ));
    let registry = Rc::new(Registry {
        pending: RefCell::new(Some(boundary())),
        flushes: Cell::new(0),
        clears: Cell::new(0),
        next_flush: RefCell::default(),
        hidden: Cell::new(false),
    });
    let history = Rc::new(History::default());
    let execution = Rc::new(Execution::default());
    let mutation_lock = Rc::new(KeyedLock::new());
    let transferring = Rc::new(Cell::new(false));
    let pending = transferring.clone();
    let adoption = Rc::new(ObservedAdoption {
        inner: AdoptExisting(store.clone()),
        ensured: Cell::new(0),
        settled: RefCell::new(None),
    });
    let reopened = Rc::new(Cell::new(0));
    let reopened_lease = Rc::new(RefCell::new(None));
    let count = reopened.clone();
    let reload = Rc::new(TranscriptReloadService::new(
        TranscriptReloadServiceOptions {
            ledger: ledger.clone(),
            adoption: adoption.clone(),
            registry: registry.clone(),
            ownership_transfer_pending: Rc::new(move |_| pending.get()),
            integrations: Rc::new(Integrations(history.clone())),
            execution: execution.clone(),
            reopen_producer: Rc::new({
                let ledger = ledger.clone();
                let reopened_lease = reopened_lease.clone();
                move |id| {
                    count.set(count.get() + 1);
                    if fail_reopen {
                        return Err("synthetic restoration failure".into());
                    }
                    reopened_lease.replace(Some(ledger.open_producer(id, "shell")?));
                    Ok(())
                }
            }),
            chat_mutation_lock: mutation_lock.clone(),
            detached_failures: Rc::new(DetachedFailures::new(Rc::new(create_logger(
                "reload:test",
            )))),
            clock: Some(Rc::new(ManualClock::new(1_795_856_400_000))),
        },
    ));
    Fixture {
        store,
        ledger,
        reload,
        registry,
        history,
        execution,
        adoption,
        transferring,
        reopened,
        reopened_lease,
        pin: RefCell::new(Some(pin)),
        mutation_lock,
    }
}

impl Fixture {
    async fn reload_with(&self, options: TranscriptReloadOptions) -> LedgerResult<TranscriptView> {
        self.pin.take();
        let result = self.reload.reload(CHAT, options).await;
        self.pin
            .replace(Some(self.store.pin_chat_for_test(CHAT).await.unwrap()));
        result
    }

    async fn current_view_id(&self) -> String {
        let _pin = self.store.pin_chat_for_test(CHAT).await.unwrap();
        self.store
            .current_view(CHAT)
            .unwrap()
            .unwrap()
            .view_id
            .to_string()
    }
}

#[tokio::test]
async fn reload_retains_an_unmatched_steered_receipt_until_native_history_catches_up() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(TranscriptLedgerStore::new_managed(
                root.path().to_str().unwrap(), Default::default(),
            ).unwrap());
            let application = preamble();
            let mut rows = initial_rows();
            let mut rows = rows.split_off(rows.len() - 4);
            let mut steer = rows[2].clone();
            let LedgerRowData::UserInput { detail } = &mut steer.data else {
                unreachable!()
            };
            detail.steer = true;
            detail.client_message_id = Some("steered-input".into());
            detail.message = user("Steered words".into());
            detail.preamble_boundary = Some(PendingPreambleBoundary::SelectionChange {
                ownership_epoch: "owner-1".into(),
                selection_revision: 1,
            });
            rows.splice(1..1, [rows[1].clone(), steer, rows[3].clone()]);
            let f = fixture_with_rows(store, &rows, 1).await;
            f.history.chunks.set(Some(vec![Ok(vec![AgentImportedTranscriptRow {
                message: ChatMessage::User(user(format!("{CARRIED}{}Old input", application.prefix))),
                provider_meta: None,
            }])]));
            f.reload_with(TranscriptReloadOptions::default()).await.unwrap();
            let first = f.store.current_rows(CHAT).unwrap();
            let retained = first.iter().find_map(|row| match &row.data {
                LedgerRowData::Session { .. } => row.provider_meta.as_ref(),
                _ => None,
            });
            assert_eq!(
                retained.unwrap()["garconPreambleHistory"].as_array().unwrap().len(),
                1
            );
            let mut fork = crate::preamble_history::PreambleHistoryCollector::default();
            for row in &first {
                fork.add_row(row).unwrap();
            }
            let input = first.iter()
                .find(|row| matches!(row.data, LedgerRowData::UserInput { .. }))
                .unwrap();
            let before_input = fork.finish_before(input.ordinal).unwrap();
            assert_eq!(before_input.len(), 1);
            assert!(!before_input[0].requires_native_occurrence);
            assert!(!first.iter().any(|row| matches!(&row.data,
                LedgerRowData::UserInput { detail } if detail.message.content.contains("Steered words"))));

            f.history.chunks.set(Some(vec![
                Ok(vec![AgentImportedTranscriptRow {
                    message: ChatMessage::User(user(format!("{CARRIED}{}Steered words", application.prefix))),
                    provider_meta: None,
                }]),
                Ok(vec![AgentImportedTranscriptRow {
                    message: ChatMessage::User(user(format!("{}Old input", application.prefix))),
                    provider_meta: None,
                }]),
            ]));
            f.reload_with(TranscriptReloadOptions::default()).await.unwrap();
            let second = f.store.current_rows(CHAT).unwrap();
            assert!(second.iter().all(|row| !matches!(&row.data,
                LedgerRowData::Session { .. } if row.provider_meta.is_some())));
            let input = second.iter().find_map(|row| match &row.data {
                LedgerRowData::UserInput { detail } => Some(detail),
                _ => None,
            });
            assert_eq!(input.unwrap().message.content, "Steered words");
            assert_eq!(
                second.iter().filter(|row| matches!(&row.data,
                    LedgerRowData::Notice { message, .. } if message == "Preambles applied")).count(),
                2
            );
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn managed_reload_restores_after_staged_and_postcommit_panics_and_cancellation() {
    use crate::reload::ReloadWorkPanic;
    use garcon_base::panic_containment::test_fault;

    LocalSet::new()
        .run_until(async {
            for (precommit, cancel, restore_fails) in [
                (true, false, false),
                (true, false, true),
                (false, false, false),
                (false, true, false),
            ] {
                let root = tempfile::tempdir().unwrap();
                let (f, key) = managed_fixture(root.path(), restore_fails).await;
                let fault = precommit.then(|| test_fault::arm_once("ledger.reload.staged"));
                let signal = CancellationToken::new();
                let progress_signal = signal.clone();
                let result = timeout(
                    Duration::from_secs(10),
                    f.reload.reload(
                        CHAT,
                        TranscriptReloadOptions {
                            signal,
                            on_progress: cancel.then(|| {
                                Rc::new(move |update: ChatReloadProgress| {
                                    if update.phase == ChatReloadPhase::Saving {
                                        progress_signal.cancel();
                                    }
                                    Ok(())
                                }) as _
                            }),
                            on_cutover: Some(Box::new(|_| panic!("synthetic cutover panic"))),
                        },
                    ),
                )
                .await
                .expect("reload waited on its own source pin")
                .unwrap_err();
                if cancel {
                    assert!(result.is::<LockAborted>(), "{result}");
                } else {
                    let panic = result.downcast_ref::<ReloadWorkPanic>().unwrap_or_else(|| {
                        panic!("expected the contained Reload panic, got {result:?}")
                    });
                    assert_eq!(
                        panic
                            .producer_restore_error
                            .as_ref()
                            .map(ToString::to_string)
                            .as_deref(),
                        restore_fails.then_some("synthetic restoration failure"),
                    );
                    let expected = if precommit {
                        "ledger.reload.staged"
                    } else {
                        "synthetic cutover panic"
                    };
                    assert!(
                        panic.report.message.contains(expected),
                        "{}",
                        panic.report.message
                    );
                }
                drop(fault);
                assert_eq!(f.reopened.get(), 1);
                assert_eq!(
                    f.reopened_lease
                        .borrow()
                        .as_ref()
                        .is_some_and(|lease| !lease.closed()),
                    !restore_fails,
                );
                assert_eq!(f.execution.released.get(), 1);
                let pin = f.store.probe_existing_pinned(&key).await.unwrap().unwrap();
                let view = f.store.current_view_for_pin(&key, &pin).unwrap().unwrap();
                assert_eq!(
                    view.view_id.as_str(),
                    if precommit || cancel {
                        SOURCE
                    } else {
                        REPLACEMENT
                    }
                );
                if precommit || cancel {
                    assert_eq!(f.store.retained_staging_count_for_test(CHAT), 0);
                }
                drop(pin);
                f.ledger.drain_managed_for_shutdown().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn managed_reload_never_restores_the_producer_on_a_same_id_successor() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (f, key) = managed_fixture(root.path(), false).await;
            let (entered, waiting) = oneshot::channel();
            let (release, held) = oneshot::channel();
            f.history.first_page_hold.set(Some((entered, held)));
            let reload = f.reload.reload(CHAT, TranscriptReloadOptions::default());
            let replace = async {
                waiting.await.unwrap();
                f.ledger.delete_managed_chat(&key).await.unwrap();
                let successor = f.store.register_chat_key(CHAT).unwrap();
                assert_ne!(successor, key);
                let pin = f.store.ensure_open_pinned(&successor).await.unwrap();
                f.store
                    .initialize_current_view(
                        CHAT,
                        InitializeViewInput {
                            view_id: Some(transcript_view_id(SOURCE).unwrap()),
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .unwrap();
                release.send(()).unwrap();
                (successor, pin)
            };
            let (result, (successor, pin)) = timeout(Duration::from_secs(10), async {
                tokio::join!(reload, replace)
            })
            .await
            .expect("reload kept its source pin across import");
            let error = result.expect_err("an old reload promoted on the successor");
            assert!(
                matches!(error.downcast_ref(), Some(LedgerAdmissionError::Retired)),
                "{error}"
            );
            assert_eq!(f.reopened.get(), 0);
            assert_eq!(
                f.store
                    .current_view_for_pin(&successor, &pin)
                    .unwrap()
                    .unwrap()
                    .view_id
                    .as_str(),
                SOURCE
            );
            assert!(f.store.current_rows(CHAT).unwrap().is_empty());
            drop(pin);
            f.ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l10_02_reload_preserves_the_frozen_prefix_and_matches_bun_bytes_in_both_directions() {
    LocalSet::new()
        .run_until(async {
            let expected: Value = garcon_js::json::from_str(
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/reload-oracle-write.json"
                ))
                .trim_end(),
            )
            .unwrap();
            let replacement = expected["replacement"]["viewId"].as_str().unwrap();
            let expected_snapshot = serde_json::to_string(&expected["snapshot"]).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), replacement).await;
            let progress = Rc::new(RefCell::new(Vec::<ChatReloadProgress>::new()));
            let log = progress.clone();
            let result = f
                .reload_with(TranscriptReloadOptions {
                    on_progress: Some(Rc::new(move |update| {
                        log.borrow_mut().push(update);
                        Ok(())
                    })),
                    ..Default::default()
                })
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                expected["replacement"]
            );
            assert_eq!(
                serde_json::to_value(progress.borrow().as_slice()).unwrap(),
                expected["progress"]
            );
            assert!(f.registry.pending.borrow().is_none());
            assert_eq!(
                (
                    f.registry.flushes.get(),
                    f.reopened.get(),
                    f.execution.released.get()
                ),
                (1, 1, 1)
            );
            assert_eq!(snapshot(&f.store).await, expected_snapshot);
            f.pin.take();
            f.ledger.drain_managed_for_shutdown().await.unwrap();
            assert_eq!(
                snapshot(&store(dir.path(), replacement)).await,
                expected_snapshot
            );
            assert!(!expected_snapshot.contains("Synthetic earlier context"));
            assert!(!expected_snapshot.contains("Synthetic private preamble"));
            assert!(expected_snapshot.contains("Visible question"));
        })
        .await;
}

#[tokio::test]
async fn reload_preserves_the_view_on_mismatched_envelopes_and_when_native_history_has_not_caught_up()
 {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            for (mode, code, status, retryable) in [
                (
                    NativeFixture::MissingTurn,
                    ErrorCode::HISTORY_LOAD_FAILED,
                    409,
                    true,
                ),
                (
                    NativeFixture::WrongPreamble,
                    ErrorCode::PREAMBLE_ENVELOPE_MISMATCH,
                    422,
                    false,
                ),
                (
                    NativeFixture::WrongCarriedContext,
                    ErrorCode::CONTEXT_ENVELOPE_MISMATCH,
                    422,
                    false,
                ),
            ] {
                f.history.mode.set(mode);
                let error = f
                    .reload_with(TranscriptReloadOptions::default())
                    .await
                    .unwrap_err();
                let error = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(
                    (error.code, error.status, error.retryable),
                    (code, status, retryable)
                );
                let head = f.store.high_watermark(CHAT).unwrap();
                assert_eq!((head.view_id.as_str(), head.ordinal), (SOURCE, 6));
            }
            f.history.mode.set(NativeFixture::Complete);
            assert_eq!(
                f.reload_with(TranscriptReloadOptions::default())
                    .await
                    .unwrap()
                    .view_id
                    .as_str(),
                REPLACEMENT
            );
            assert_eq!((f.reopened.get(), f.execution.released.get()), (4, 4));
        })
        .await;
}

#[tokio::test]
async fn tlv5_l07_02_reload_fences_the_old_sink_before_loading_native_history() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            let sink = f.ledger.open_producer(CHAT, "shell").unwrap().sink();
            let reject_stale = move || {
                assert!(
                    sink.publish(AgentProducerEvent::Session { session: session() })
                        .unwrap_err()
                        .is::<TranscriptSinkClosedError>()
                );
            };
            f.history
                .before_load
                .set(Some(Box::new(reject_stale.clone())));
            let result = f
                .reload_with(TranscriptReloadOptions::default())
                .await
                .unwrap();
            assert_eq!(f.history.loads.get(), 1);
            assert_eq!(result.view_id.as_str(), REPLACEMENT);
            reject_stale();
        })
        .await;
}

#[tokio::test]
async fn rejects_queued_work_before_closing_the_current_producer() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            let producer = f.ledger.open_producer(CHAT, "shell").unwrap();
            f.execution.pending.set(true);
            let error = f
                .reload_with(TranscriptReloadOptions::default())
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::CHAT_RUNNING
            );
            assert!(!producer.closed());
            assert_eq!(f.current_view_id().await.as_str(), SOURCE);
            assert_eq!(
                (
                    f.history.loads.get(),
                    f.reopened.get(),
                    f.execution.released.get()
                ),
                (0, 0, 1)
            );
        })
        .await;
}

#[tokio::test]
async fn stops_reading_native_history_when_cancelled_and_keeps_the_current_view() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            let signal = CancellationToken::new();
            let progress = Rc::new(RefCell::new(Vec::new()));
            let error = f
                .reload_with(TranscriptReloadOptions {
                    signal: signal.clone(),
                    on_progress: Some(Rc::new({
                        let progress = progress.clone();
                        move |update| {
                            if update.phase == ChatReloadPhase::Reading && update.rows == 1 {
                                signal.cancel();
                            }
                            progress.borrow_mut().push((update.phase, update.rows));
                            Ok(())
                        }
                    })),
                    on_cutover: Some(Box::new(|_| panic!("cancelled reload reached cutover"))),
                })
                .await
                .unwrap_err();
            assert!(error.is::<LockAborted>(), "{error}");
            assert_eq!(
                *progress.borrow(),
                [(ChatReloadPhase::Reading, 0), (ChatReloadPhase::Reading, 1)]
            );
            let head = f.store.high_watermark(CHAT).unwrap();
            assert_eq!((head.view_id.as_str(), head.ordinal), (SOURCE, 6));
            assert_eq!((f.reopened.get(), f.execution.released.get()), (1, 1));
        })
        .await;
}

#[tokio::test]
async fn flushes_an_already_cleared_boundary_state_before_native_cutover() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            f.registry.pending.take();
            let (flushing, release) = f.hold_next_flush();
            f.pin.take();
            let reloading = tokio::task::spawn_local({
                let reload = f.reload.clone();
                async move {
                    reload
                        .reload(CHAT, TranscriptReloadOptions::default())
                        .await
                }
            });
            timeout(Duration::from_secs(5), flushing)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(f.history.loads.get(), 0);
            assert_eq!(f.current_view_id().await.as_str(), SOURCE);
            release.send(()).unwrap();
            assert_eq!(
                reloading.await.unwrap().unwrap().view_id.as_str(),
                REPLACEMENT
            );
            assert_eq!((f.registry.flushes.get(), f.history.loads.get()), (1, 1));
        })
        .await;
}

#[tokio::test]
async fn tlv5_chat_row_04_reload_interleaving_core_unit_01_holds_the_shared_mutation_lock_through_reload_cleanup()
 {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let f = fixture(dir.path(), REPLACEMENT).await;
            let (flushing, allow_flush) = f.hold_next_flush();
            let (entered, releasing) = oneshot::channel();
            let (allow_release, hold) = oneshot::channel();
            f.execution.on_release.replace(Some(Box::new(move || {
                Box::pin(async move {
                    entered.send(()).unwrap();
                    hold.await?;
                    Ok(())
                })
            })));
            f.pin.take();
            let reloading = tokio::task::spawn_local({
                let reload = f.reload.clone();
                async move {
                    reload
                        .reload(CHAT, TranscriptReloadOptions::default())
                        .await
                }
            });
            timeout(Duration::from_secs(5), flushing)
                .await
                .unwrap()
                .unwrap();
            let key = format!("chat:{CHAT}");
            let competing = f.mutation_lock.run_exclusive(&key, || async {}, None);
            tokio::pin!(competing);
            assert!(futures::poll!(&mut competing).is_pending());
            allow_flush.send(()).unwrap();

            timeout(Duration::from_secs(5), releasing)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(f.current_view_id().await.as_str(), REPLACEMENT);
            assert!(futures::poll!(&mut competing).is_pending());
            allow_release.send(()).unwrap();

            reloading.await.unwrap().unwrap();
            competing.await.unwrap();
            assert_eq!(f.execution.released.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn reload_on_a_legacy_chat_waits_for_its_cutover_and_matches_a_native_reload() {
    use super::migration_races::{convert_to_legacy, gated_migration, legacy_path, settle_pending};
    LocalSet::new()
        .run_until(async {
            let native_root = tempfile::tempdir().unwrap();
            let native = fixture(native_root.path(), REPLACEMENT).await;
            native
                .reload_with(TranscriptReloadOptions::default())
                .await
                .unwrap();
            let expected = snapshot(&native.store).await;
            native.pin.take();
            native.ledger.drain_managed_for_shutdown().await.unwrap();

            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path(), REPLACEMENT).await;
            f.pin.take();
            convert_to_legacy(&f.store, CHAT).await;
            let legacy = legacy_path(&f.store, CHAT);
            let bytes = std::fs::read(&legacy).unwrap();
            let (migration, gate) = gated_migration(&f.store);
            let reload = {
                let reload = f.reload.clone();
                tokio::task::spawn_local(async move {
                    reload
                        .reload(CHAT, TranscriptReloadOptions::default())
                        .await
                })
            };
            gate.wait_reached().await;
            settle_pending(&[&|| reload.is_finished()]).await;
            assert_eq!(std::fs::read(&legacy).unwrap(), bytes);
            gate.release.notify_one();
            let view = timeout(Duration::from_secs(20), reload)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(view.view_id.as_str(), REPLACEMENT);
            assert!(!legacy.exists());
            assert_eq!(snapshot(&f.store).await, expected);
            migration.close().await;
            f.ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}
