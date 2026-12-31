use std::{
    cell::{Cell, RefCell},
    path::Path,
};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{json_file_store::JsonFileStore, reference_retention::ReferenceLease};
use garcon_chats::{
    agent_ownership_journal::{
        DecideHandoff, OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
    },
    agent_ownership_journal_format::{
        HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark,
    },
    registry_contracts::ChatRegistrySnapshot,
    store::{ChatRegistryOptions, NewChatRegistryEntry, RegistryWriteFailure, RegistryWriter},
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_id::parse_chat_id,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::UserMessage,
    preambles::{Preamble, normalize_preamble_definition_input},
};
use garcon_interface::domain_error::as_domain_error;
use garcon_interface::resources::ExecutorResult;
use garcon_js::ManualClock;
use garcon_ledger::{
    contracts::AppendInputRequest, input_submission::input_detail, store::InitializeViewInput,
};
use tokio::{
    sync::oneshot,
    task::{JoinHandle, LocalSet},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use super::*;

const CHAT: &str = "1783725900000200";
const AT: &str = "2026-09-05T00:00:00.000Z";
const A: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";
const B: &str = "80becfa6-c9c7-4b31-9190-fd23c0bedf9c";

struct Offline;

impl OwnershipAgentDirectory for Offline {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for Offline {
    async fn delete_chat(&self, _: &str) -> ExecutionOperationResult<()> {
        panic!("unexpected ownership cleanup")
    }
}

struct Adoption(Rc<TranscriptLedgerStore>);

impl TranscriptViewAdoption for Adoption {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        Box::pin(async {
            let pin = self
                .0
                .probe_existing_pinned(key)
                .await?
                .expect("initialized ledger");
            Ok(self
                .0
                .current_view_for_pin(key, &pin)?
                .expect("initialized view"))
        })
    }
}

#[derive(Default)]
struct Writer {
    uncertain: Cell<bool>,
    writes: Cell<usize>,
    hold: RefCell<Option<WriteGate>>,
}

struct WriteGate {
    committed: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

impl Writer {
    fn hold_next_write(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (committed, reached) = oneshot::channel();
        let (unblock, release) = oneshot::channel();
        self.hold.replace(Some(WriteGate { committed, release }));
        (reached, unblock)
    }
}

#[async_trait(?Send)]
impl RegistryWriter for Writer {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        self.writes.set(self.writes.get() + 1);
        JsonFileStore::default().write(path, snapshot).await?;
        let hold = self.hold.borrow_mut().take();
        if let Some(hold) = hold {
            hold.committed.send(()).unwrap();
            hold.release.await.unwrap();
        }
        if self.uncertain.get() {
            Err(RegistryWriteFailure {
                renamed: true,
                cause: std::io::Error::other("Synthetic directory sync failure").into(),
            })
        } else {
            Ok(())
        }
    }
}

struct Fixture {
    root: tempfile::TempDir,
    chat_id: ChatId,
    view: TranscriptView,
    service: Rc<ChatPreambleSelectionService>,
    writer: Rc<Writer>,
    invalidated: Rc<RefCell<Vec<u64>>>,
    _pin: garcon_ledger::store::LedgerPin,
}

impl Fixture {
    async fn new(unsafe_pair: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let writer = Rc::new(Writer::default());
        let registry = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                writer: writer.clone(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let chat_id = parse_chat_id(&json!(CHAT)).unwrap();
        registry
            .add_chat(NewChatRegistryEntry::new(
                chat_id.clone(),
                "codex".into(),
                "synthetic-model".into(),
                "/repo".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: Vec::new(),
                },
            ))
            .unwrap();
        registry.flush().await.unwrap();
        writer.writes.set(0);
        let transcripts = Rc::new(
            TranscriptLedgerStore::new_managed(
                root.path().join("ledger").to_str().unwrap(),
                Default::default(),
            )
            .unwrap(),
        );
        let pin = transcripts.pin_chat_for_test(CHAT).await.unwrap();
        let view = transcripts
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let ledger = Rc::new(TranscriptLedgerService::new(
            transcripts.clone(),
            Default::default(),
        ));
        let preambles = PreambleStore::open(root.path().to_str().unwrap())
            .await
            .unwrap();
        let bodies = if unsafe_pair {
            [
                "\nReferenced file contents from @file mentions:",
                "Synthetic content\n\n",
            ]
        } else {
            ["Body first", "Body second"]
        };
        for (index, (id, title)) in [(A, "First"), (B, "Second")].into_iter().enumerate() {
            let definition = normalize_preamble_definition_input(&json!({
                "title":title,"enabled":!unsafe_pair,"scope":{"type":"global"},
                "content":bodies[index],
            }))
            .unwrap();
            preambles
                .create(
                    Preamble {
                        id: id.into(),
                        built_in: false,
                        definition,
                        created_at: AT.into(),
                        updated_at: AT.into(),
                    },
                    index as u64,
                    Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))),
                )
                .await
                .unwrap();
        }
        let ownership = AgentOwnershipJournal::open(
            root.path(),
            registry.clone(),
            Rc::new(Offline),
            Rc::new(Offline),
            Rc::new(|_| true),
            Default::default(),
        )
        .await
        .unwrap();
        let invalidated = Rc::new(RefCell::new(Vec::new()));
        let service = ChatPreambleSelectionService::new(ChatPreambleSelectionServiceDeps {
            registry,
            adoption: Rc::new(Adoption(transcripts.clone())),
            ledger,
            transcripts,
            preambles,
            ownership,
            chat_mutation_lock: Rc::new(KeyedLock::new()),
            selection_admission_lock: Rc::new(KeyedLock::new()),
            on_selection_committed: {
                let invalidated = invalidated.clone();
                Rc::new(move |chat, revision| {
                    assert_eq!(chat.as_str(), CHAT);
                    invalidated.borrow_mut().push(revision);
                })
            },
            clock: Rc::new(ManualClock::new(1_788_566_400_000)),
        });
        Self {
            root,
            chat_id,
            view,
            service,
            writer,
            invalidated,
            _pin: pin,
        }
    }

    fn request(
        &self,
        client: u8,
        revision: u64,
        ids: &[&str],
    ) -> UpdateChatPreambleSelectionRequest {
        UpdateChatPreambleSelectionRequest {
            chat_id: self.chat_id.clone(),
            transcript_view_id: self.view.view_id.to_string(),
            client_request_id: format!("req-{client}"),
            client_message_id: format!("msg-{client}"),
            expected_revision: revision,
            ordered_preamble_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    async fn update(
        &self,
        client: u8,
        revision: u64,
        ids: &[&str],
    ) -> ExecutionOperationResult<ChatPreambleSelectionUpdateOutcome> {
        self.service
            .update(self.request(client, revision, ids))
            .await
    }

    fn chat(&self) -> ChatRegistryEntry {
        self.service.deps.registry.get_chat(CHAT).unwrap()
    }

    fn rows(&self) -> Vec<garcon_ledger::contracts::LedgerRow> {
        self.service.deps.transcripts.current_rows(CHAT).unwrap()
    }

    async fn target(&self) -> ExecutionOperationResult<ChatPreambleSelectionTargetResponse> {
        self.service
            .target(
                &self.chat_id,
                TranscriptReadSignal::new(&CancellationToken::new()),
            )
            .await
    }

    fn spawn_update(&self) -> tokio::task::JoinHandle<ChatPreambleSelectionUpdateOutcome> {
        let service = self.service.clone();
        let request = self.request(1, 0, &[A, B]);
        tokio::task::spawn_local(async move { service.update(request).await.unwrap() })
    }
}

fn domain_error<T>(result: ExecutionOperationResult<T>, code: ErrorCode, status: u16, retry: bool) {
    let error = result.err().expect("expected a domain error");
    let error = as_domain_error(error.as_ref()).expect("typed domain error");
    assert_eq!(
        (error.code, error.status, error.retryable),
        (code, status, retry)
    );
}

fn partial<T>(result: ExecutionOperationResult<T>) -> PreambleSelectionPartialErrorBody {
    let error = result.err().expect("expected a partial error");
    error
        .downcast::<ChatPreambleSelectionPartialError>()
        .expect("typed partial error")
        .0
}

#[tokio::test]
async fn returns_the_saved_selection_with_a_body_free_projection() {
    LocalSet::new().run_until(async {
        let f = Fixture::new(false).await;
        let initial = f.target().await.unwrap();
        assert!(initial.success);
        assert_eq!(initial.chat_id, CHAT);
        assert_eq!(initial.transcript_view_id, f.view.view_id.as_str());
        assert_eq!(json!(initial.selection), json!({"revision":0,"orderedPreambleIds":[]}));
        assert_eq!(json!(initial.projection), json!({"catalogRevision":2,"eligiblePreambles":[],"unavailable":[]}));
        f.update(1, 0, &[A]).await.unwrap();
        let saved = f.target().await.unwrap();
        assert_eq!(saved.selection.ordered_preamble_ids, [A]);
        assert_eq!(json!(saved.projection), json!({"catalogRevision":2,"eligiblePreambles":[{"id":A,"title":"First"}],"unavailable":[]}));
    }).await;
}

#[tokio::test]
async fn concurrent_additions_merge_and_retries_skip_the_view_check() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let view = f.view.view_id.as_str();
            let add =
                |id: &str, notice| f.service.add(&f.chat_id, view, vec![id.to_owned()], notice);
            tokio::try_join!(add(A, false), add(B, true)).unwrap();
            let saved = f.chat().preamble_selection;
            assert_eq!(saved.ordered_preamble_ids, [A, B]);
            assert_eq!(saved.revision, 2);
            f.service
                .add(&f.chat_id, "stale", vec![A.into()], true)
                .await
                .unwrap();
            assert_eq!(f.chat().preamble_selection, saved);
            assert_eq!(f.rows().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn saves_a_changed_selection_with_a_notice_boundary_and_invalidation() {
    LocalSet::new().run_until(async {
        let f = Fixture::new(false).await;
        let outcome = f.update(1, 0, &[A, B]).await.unwrap();
        assert_eq!(outcome.status, PreambleSelectionUpdateStatus::Updated);
        assert_eq!(outcome.mutation_revision, 1);
        assert_eq!(outcome.notice_ordinal, Some(1));
        assert_eq!(outcome.selection.ordered_preamble_ids, [A, B]);
        let projection = json!(outcome.projection);
        let chat = f.chat();
        assert_eq!(chat.preamble_selection, outcome.selection);
        assert_eq!(json!(chat.pending_preamble_boundary), json!({
            "kind":"selection-change","ownershipEpoch":chat.agent_ownership_epoch,"selectionRevision":1
        }));
        let rows = f.rows();
        assert_eq!(rows.len(), 1);
        let LedgerRowData::Notice { message, detail: LedgerNoticeDetail::PreambleSelectionChanged(detail), .. } = &rows[0].data else {
            panic!("expected a preamble selection notice");
        };
        assert_eq!(message, "Preambles updated");
        assert_eq!(detail.client_message_id, "msg-1");
        assert_eq!(detail.selection_revision, 1);
        assert_eq!(json!(detail.preambles), projection["eligiblePreambles"]);
        assert!(f.invalidated.borrow().is_empty());
    }).await;
}

#[tokio::test]
async fn uses_one_catalog_snapshot_for_changed_save_validation_notice_and_response() {
    LocalSet::new().run_until(async {
        let f = Fixture::new(false).await;
        let (committed, release) = f.writer.hold_next_write();
        let pending = f.spawn_update();
        tokio::time::timeout(std::time::Duration::from_secs(5), committed).await.unwrap().unwrap();
        let preambles = &f.service.deps.preambles;
        preambles.remove(A.into(), 2, Rc::new(|_, _| Ok(ReferenceLease::new(|| {})))).await.unwrap();
        assert_eq!(preambles.snapshot().revision, 3);
        assert!(f.rows().is_empty());
        release.send(()).unwrap();
        let outcome = pending.await.unwrap();
        let projection = json!(outcome.projection);
        assert_eq!(projection, json!({
            "catalogRevision":2,"eligiblePreambles":[{"id":A,"title":"First"},{"id":B,"title":"Second"}],"unavailable":[],
        }));
        let rows = f.rows();
        let LedgerRowData::Notice { detail: LedgerNoticeDetail::PreambleSelectionChanged(detail), .. } = &rows[0].data else {
            panic!("expected a preamble selection notice");
        };
        assert_eq!(json!(detail.preambles), projection["eligiblePreambles"]);
    }).await;
}

#[tokio::test]
async fn holds_admission_until_a_concurrent_save_completes_its_notice_attempt() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let (committed, release) = f.writer.hold_next_write();
            let pending = f.spawn_update();
            tokio::time::timeout(std::time::Duration::from_secs(5), committed)
                .await
                .unwrap()
                .unwrap();
            let admission = f.service.deps.selection_admission_lock.clone();
            let store = f.service.deps.transcripts.clone();
            let admitted = tokio::task::spawn_local(async move {
                admission
                    .run_exclusive(
                        &format!("chat:{CHAT}"),
                        || async {
                            assert_eq!(store.current_rows(CHAT).unwrap().len(), 1);
                        },
                        None,
                    )
                    .await
                    .unwrap();
            });
            tokio::task::yield_now().await;
            assert!(f.rows().is_empty());
            assert!(!admitted.is_finished());
            release.send(()).unwrap();
            assert_eq!(
                pending.await.unwrap().status,
                PreambleSelectionUpdateStatus::Updated
            );
            admitted.await.unwrap();
        })
        .await;
}

async fn hold(lock: Rc<KeyedLock>) -> (oneshot::Sender<()>, JoinHandle<()>) {
    let (entered, have_lock) = oneshot::channel();
    let (release, waiting) = oneshot::channel();
    let task = tokio::task::spawn_local(async move {
        lock.run_exclusive(
            &format!("chat:{CHAT}"),
            || async {
                entered.send(()).unwrap();
                waiting.await.unwrap();
            },
            None,
        )
        .await
        .unwrap();
    });
    timeout(std::time::Duration::from_secs(5), have_lock)
        .await
        .unwrap()
        .unwrap();
    (release, task)
}

#[tokio::test]
async fn serializes_save_behind_a_direct_admission_holding_the_selection_lock() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let (release, admission) = hold(f.service.deps.selection_admission_lock.clone()).await;
            let mut pending = f.spawn_update();
            assert!(
                timeout(std::time::Duration::from_millis(10), &mut pending)
                    .await
                    .is_err()
            );
            assert_eq!(f.writer.writes.get(), 0);
            release.send(()).unwrap();
            admission.await.unwrap();
            assert_eq!(
                pending.await.unwrap().status,
                PreambleSelectionUpdateStatus::Updated
            );
            assert_eq!(f.writer.writes.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn serializes_save_behind_any_holder_of_the_chat_mutation_lock() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let (release, mutation) = hold(f.service.deps.chat_mutation_lock.clone()).await;
            let mut pending = f.spawn_update();
            assert!(
                timeout(std::time::Duration::from_millis(10), &mut pending)
                    .await
                    .is_err()
            );
            assert_eq!(f.writer.writes.get(), 0);
            release.send(()).unwrap();
            mutation.await.unwrap();
            assert_eq!(
                pending.await.unwrap().status,
                PreambleSelectionUpdateStatus::Updated
            );
        })
        .await;
}

#[tokio::test]
async fn acquires_the_chat_mutation_lock_before_the_selection_admission_lock() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let (release_mutation, mutation) =
                hold(f.service.deps.chat_mutation_lock.clone()).await;
            let mut pending = f.spawn_update();
            assert!(
                timeout(std::time::Duration::from_millis(10), &mut pending)
                    .await
                    .is_err()
            );
            let (release_selection, selection) =
                hold(f.service.deps.selection_admission_lock.clone()).await;
            release_mutation.send(()).unwrap();
            mutation.await.unwrap();
            assert_eq!(f.writer.writes.get(), 0);
            release_selection.send(()).unwrap();
            selection.await.unwrap();
            assert_eq!(
                pending.await.unwrap().status,
                PreambleSelectionUpdateStatus::Updated
            );
        })
        .await;
}

#[tokio::test]
async fn selection_save_claims_the_chat_before_a_later_mutation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let (release, admission) = hold(f.service.deps.selection_admission_lock.clone()).await;
            let mut save = std::pin::pin!(f.update(1, 0, &[A, B]));
            assert!(futures::poll!(save.as_mut()).is_pending());

            let key = format!("chat:{CHAT}");
            let mut later = std::pin::pin!(f.service.deps.chat_mutation_lock.run_exclusive(
                &key,
                || async { f.rows().len() },
                None,
            ));
            assert!(
                futures::poll!(later.as_mut()).is_pending(),
                "later chat mutation overtook the selection save"
            );
            release.send(()).unwrap();
            admission.await.unwrap();
            assert_eq!(
                save.await.unwrap().status,
                PreambleSelectionUpdateStatus::Updated
            );
            assert_eq!(later.await.unwrap(), 1);
        })
        .await;
}

#[tokio::test]
async fn treats_an_unchanged_save_as_a_no_op_before_validation() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            f.update(1, 0, &[A, B]).await.unwrap();
            let outcome = f.update(2, 1, &[A, B]).await.unwrap();
            assert_eq!(outcome.status, PreambleSelectionUpdateStatus::Unchanged);
            assert_eq!(outcome.mutation_revision, 1);
            assert_eq!(outcome.notice_ordinal, None);
            assert_eq!(f.rows().len(), 1);
            assert_eq!(f.writer.writes.get(), 1);
            assert!(f.invalidated.borrow().is_empty());
            assert_eq!(
                json!(f.chat().pending_preamble_boundary)["selectionRevision"],
                1
            );
        })
        .await;
}

#[tokio::test]
async fn replays_the_original_operation_for_an_identical_completed_retry() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let first = f.update(1, 0, &[A, B]).await.unwrap();
            let retry = f.update(1, 0, &[A, B]).await.unwrap();
            assert_eq!(retry.status, PreambleSelectionUpdateStatus::Duplicate);
            assert_eq!(retry.mutation_revision, first.mutation_revision);
            assert_eq!(retry.notice_ordinal, first.notice_ordinal);
            assert_eq!(retry.selection, first.selection);
            assert_eq!(f.rows().len(), 1);
            assert_eq!(f.writer.writes.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn conflicts_when_the_same_identity_carries_a_changed_request() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            f.update(1, 0, &[A, B]).await.unwrap();
            domain_error(
                f.update(1, 1, &[A]).await,
                ErrorCode::IDEMPOTENCY_CONFLICT,
                409,
                false,
            );
            assert_eq!(f.rows().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn requires_the_current_transcript_view_before_deduplication() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            f.update(1, 0, &[A, B]).await.unwrap();
            let mut request = f.request(1, 0, &[A, B]);
            request.transcript_view_id = "00000000-0000-0000-0000-0000000000ff".into();
            domain_error(
                f.service.update(request).await,
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                409,
                false,
            );
            assert_eq!(f.rows().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn rejects_a_stale_expected_revision_refreshably() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            domain_error(
                f.update(1, 7, &[A, B]).await,
                ErrorCode::PREAMBLE_SELECTION_REVISION_CONFLICT,
                409,
                true,
            );
            assert_eq!(f.writer.writes.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn rejects_an_unsafe_composition_before_any_persistence() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(true).await;
            domain_error(
                f.update(1, 0, &[A, B]).await,
                ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
                422,
                false,
            );
            assert_eq!(f.writer.writes.get(), 0);
            assert!(f.rows().is_empty());
            assert_eq!(f.chat().preamble_selection.revision, 0);
        })
        .await;
}

#[tokio::test]
async fn rejects_while_an_ownership_transfer_is_pending() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            f.service
                .deps
                .ownership
                .decide_handoff(DecideHandoff {
                    operation_id: "00000000-0000-4000-8000-000000000001".into(),
                    client_request_id: "synthetic-handoff".into(),
                    submitted_target_hash: "a".repeat(64),
                    chat_id: CHAT.into(),
                    source: HandoffSource {
                        executor_id: OptionalNullable::ABSENT,
                        agent_id: "codex".into(),
                        agent_ownership_epoch: f.chat().agent_ownership_epoch,
                    },
                    target: ResolvedAgentHandoffTarget {
                        executor_id: OptionalNullable::ABSENT,
                        project_path: Some("/repo".into()),
                        agent_id: "claude".into(),
                        model: "synthetic-target".into(),
                        api_provider_id: None,
                        model_endpoint_id: None,
                        model_protocol: None,
                        permission_mode: PermissionMode::Default,
                        thinking_mode: ThinkingMode::None,
                        agent_settings: AgentSettingsEnvelope {
                            owner_id: "claude".into(),
                            schema_version: 1,
                            values: json!({}).into(),
                        },
                    },
                    target_agent_ownership_epoch: "synthetic-target-epoch".into(),
                    watermark: TranscriptWatermark {
                        view_id: f.view.view_id.to_string(),
                        ordinal: 0,
                    },
                })
                .await
                .unwrap();
            domain_error(
                f.update(1, 0, &[A, B]).await,
                ErrorCode::OWNERSHIP_TRANSFER_PENDING,
                409,
                true,
            );
            assert_eq!(f.writer.writes.get(), 0);
            assert!(f.rows().is_empty());
        })
        .await;
}

#[tokio::test]
async fn retains_an_unconsumed_lifecycle_boundary_and_replaces_a_ledger_proven_one() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let ownership_epoch = f.chat().agent_ownership_epoch;
            let fork = PendingPreambleBoundary::Fork {
                ownership_epoch: ownership_epoch.clone(),
            };
            f.service
                .deps
                .registry
                .update_chat_flushed(
                    CHAT,
                    ChatRegistryPatch {
                        pending_preamble_boundary: Some(Some(fork.clone())),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            f.update(1, 0, &[A, B]).await.unwrap();
            assert_eq!(f.chat().pending_preamble_boundary, Some(fork.clone()));
            let detail = input_detail(
                UserMessage {
                    timestamp: AT.into(),
                    content: "Consume boundary".into(),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                Vec::new(),
                Some("consume-1".into()),
                false,
            );
            f.service
                .deps
                .transcripts
                .append_input_and_compose(
                    CHAT,
                    AppendInputRequest {
                        view_id: &f.view.view_id,
                        at: AT,
                        detail: &detail,
                        excluded_ordinals: None,
                        preamble_boundary: Some(&fork),
                        preambles: &[],
                    },
                )
                .unwrap();
            f.update(2, 1, &[]).await.unwrap();
            assert_eq!(
                f.chat().pending_preamble_boundary,
                Some(PendingPreambleBoundary::SelectionChange {
                    ownership_epoch,
                    selection_revision: 2,
                })
            );
            let rows = f.rows();
            let LedgerRowData::Notice {
                detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
                ..
            } = &rows.last().unwrap().data
            else {
                panic!("expected a preamble selection notice");
            };
            assert_eq!(detail.selection_revision, 2);
            assert!(detail.preambles.is_empty());
        })
        .await;
}

#[tokio::test]
async fn reports_a_committed_selection_without_its_notice_as_a_typed_partial_failure() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let path = f
                .root
                .path()
                .join("ledger")
                .join(CHAT)
                .join("ledger-v4.sqlite");
            let db = rusqlite::Connection::open(path).unwrap();
            db.execute_batch(
                "CREATE TRIGGER fixture_refuse_notice BEFORE INSERT ON transcript_rows
            BEGIN SELECT RAISE(ABORT, 'synthetic notice failure'); END;",
            )
            .unwrap();
            drop(db);
            let refusal = partial(f.update(1, 0, &[A, B]).await);
            assert_eq!(
                refusal.error_code,
                PreambleSelectionPartialErrorCode::NoticeFailed
            );
            assert_eq!(
                refusal.selection_committed,
                PreambleSelectionCommittedState::Committed
            );
            assert_eq!(refusal.selection.unwrap().ordered_preamble_ids, [A, B]);
            assert_eq!(f.chat().preamble_selection.revision, 1);
            assert_eq!(f.writer.writes.get(), 1);
            assert_eq!(f.invalidated.borrow().as_slice(), [1]);
            assert!(f.rows().is_empty());
        })
        .await;
}

#[tokio::test]
async fn keeps_a_still_unknown_reconciliation_gated_with_a_typed_retryable_error() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            f.writer.uncertain.set(true);
            assert_eq!(
                partial(f.update(1, 0, &[A, B]).await).error_code,
                PreambleSelectionPartialErrorCode::SaveUnknown
            );
            for _ in 0..2 {
                let denial = partial(f.target().await);
                assert_eq!(
                    denial.error_code,
                    PreambleSelectionPartialErrorCode::SaveUnknown
                );
                assert_eq!(
                    denial.selection_committed,
                    PreambleSelectionCommittedState::Unknown
                );
                assert_eq!(denial.selection, None);
                assert_eq!(f.chat().preamble_selection.revision, 1);
            }
            f.writer.uncertain.set(false);
            assert_eq!(
                f.target().await.unwrap().selection.ordered_preamble_ids,
                [A, B]
            );
        })
        .await;
}

#[tokio::test]
async fn recovers_a_durability_unknown_commit_through_the_target_read_and_a_later_save() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            f.writer.uncertain.set(true);
            let first = partial(f.update(1, 0, &[A, B]).await);
            assert_eq!(
                first.error_code,
                PreambleSelectionPartialErrorCode::SaveUnknown
            );
            assert_eq!(
                first.selection_committed,
                PreambleSelectionCommittedState::Unknown
            );
            let disk = ChatRegistry::open(f.root.path()).await.unwrap();
            assert_eq!(
                disk.get_chat(CHAT).unwrap().preamble_selection,
                f.chat().preamble_selection
            );
            f.writer.uncertain.set(false);
            assert_eq!(
                partial(f.update(2, 1, &[A]).await).error_code,
                PreambleSelectionPartialErrorCode::SaveUnknown
            );
            assert_eq!(
                f.target().await.unwrap().selection,
                first.selection.unwrap()
            );
            let after = f.update(3, 1, &[A]).await.unwrap();
            assert_eq!(after.status, PreambleSelectionUpdateStatus::Updated);
            assert_eq!(after.selection.revision, 2);
            assert_eq!(after.selection.ordered_preamble_ids, [A]);
        })
        .await;
}

#[tokio::test]
async fn reports_an_unknown_durability_commit_without_reverting_memory() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            f.writer.uncertain.set(true);
            let outcome = partial(f.update(1, 0, &[A, B]).await);
            assert_eq!(
                outcome.error_code,
                PreambleSelectionPartialErrorCode::SaveUnknown
            );
            assert_eq!(
                outcome.selection_committed,
                PreambleSelectionCommittedState::Unknown
            );
            assert_eq!(f.chat().preamble_selection, outcome.selection.unwrap());
            assert_eq!(f.chat().preamble_selection.revision, 1);
            assert!(f.rows().is_empty());
            assert_eq!(f.invalidated.borrow().as_slice(), [1]);
        })
        .await;
}

#[test]
fn only_a_partial_selection_failure_resolves_to_its_body() {
    let body = PreambleSelectionPartialErrorBody {
        success: false,
        error_code: PreambleSelectionPartialErrorCode::SaveUnknown,
        message: "Synthetic save outcome unknown".to_owned(),
        retryable: false,
        selection_committed: PreambleSelectionCommittedState::Unknown,
        selection: None,
    };
    let partial = ChatPreambleSelectionPartialError(body.clone());
    assert_eq!(preamble_selection_partial(&partial), Some(&body));
    let unrelated = std::io::Error::other("Synthetic unrelated failure");
    assert_eq!(preamble_selection_partial(&unrelated), None);
}

#[tokio::test]
async fn saves_qualified_groups_with_canonical_notice_ids_and_rejects_invalid_changes() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new(false).await;
            let id = "fd16ec93-5395-4edc-9a57-7808203f73c7";
            let source = r#"preamble(name="Roles", groups={
    "default": {"guidance": "Owner"},
    "member": {"guidance": "Member"},
})"#;
            let definition = normalize_preamble_definition_input(&json!({
                "title":"Roles","enabled":false,"scope":{"type":"global"},"content":"",
                "script": source
            }))
            .unwrap();
            f.service
                .deps
                .preambles
                .create(
                    Preamble {
                        id: id.into(),
                        built_in: false,
                        definition,
                        created_at: AT.into(),
                        updated_at: AT.into(),
                    },
                    2,
                    Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))),
                )
                .await
                .unwrap();
            let member = format!("{id}:member");
            let outcome = f.update(1, 0, &[&member]).await.unwrap();
            assert_eq!(outcome.projection.eligible_preambles[0].id, member);
            f.service
                .add(&f.chat_id, f.view.view_id.as_str(), vec![id.into()], true)
                .await
                .unwrap();
            assert_eq!(f.chat().preamble_selection.ordered_preamble_ids, [member]);
            let rows = f.rows();
            let LedgerRowData::Notice {
                detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
                ..
            } = &rows[0].data
            else {
                panic!("expected a preamble selection notice");
            };
            assert_eq!(json!(detail.preambles), json!([{"id":id,"title":"Roles"}]));
            let writes = f.writer.writes.get();
            domain_error(
                f.update(2, 1, &[&format!("{id}:absent")]).await,
                ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
                422,
                false,
            );
            assert_eq!(f.writer.writes.get(), writes);
            assert_eq!(f.rows().len(), 1);
            assert_eq!(f.chat().preamble_selection, outcome.selection);
        })
        .await;
}
