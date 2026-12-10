use std::{
    cell::{Cell, RefCell},
    future::poll_fn,
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::{
    adoption::{
        HISTORY_NOT_IMPORTED_NOTICE, LAST_RELEASE_IMPORTING_CARRYOVER, RegisteredTranscriptChat,
        TranscriptAdoptionOptions, TranscriptAdoptionRegistry, TranscriptAdoptionService,
        TranscriptSessionCache,
    },
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData, TranscriptView, transcript_view_id},
    errors::{LedgerError, safe_fence_diagnostic},
    imported_drafts::{ImportedRow, imported_drafts},
    sqlite_operations::LedgerResult,
    store::{TranscriptLedgerStore, TranscriptLedgerStoreOptions, TranscriptReadSignal},
    view_reader::{
        TranscriptHistoryUnavailableError, TranscriptViewAdoption, TranscriptViewReader,
    },
};
use garcon_base::{
    domain_error::as_domain_error, errors::error_metadata, event_loop::EventLoopSteps,
};
use garcon_contract::{
    chat_types::{ChatMessage, parse_chat_message},
    chat_view::{CARRYOVER_NOT_IMPORTED, ChatHistoryState},
    error_codes::ErrorCode,
};
use garcon_interface::host::AgentLogger;
use garcon_js::{clock::ManualClock, json::Opaque};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1795856400000000";
const VIEW: &str = "adoption-view";
const AT: &str = "2026-11-28T09:00:00.000Z";

fn message(input: Value) -> ChatMessage {
    parse_chat_message(&input).unwrap().unwrap()
}

#[tokio::test]
async fn converts_a_long_history_in_bounded_steps_and_still_parses_its_garcon_elements() {
    LocalSet::new()
        .run_until(async {
    const HISTORY_ROWS: usize = 4_096;
    let consumed = Rc::new(Cell::new(0));
    let clock = consumed.clone();
    let mut steps =
        EventLoopSteps::with_clock("test:legacy-import", move || clock.get() as f64 * 2.0);
    let rows = (0..=HISTORY_ROWS).map(|i| {
        consumed.set(i + 1);
        let (kind, content) = if i == HISTORY_ROWS {
            ("assistant-message", "<garcon-get-chat-id />".into())
        } else if i % 2 == 0 {
            (
                "user-message",
                format!("<garcon-message from=\"1\">Request {i}</garcon-message> Synthetic text."),
            )
        } else {
            (
                "assistant-message",
                format!("Reply {i}. <garcon-note>x</garcon-note> Synthetic text."),
            )
        };
        ImportedRow {
            message: message(json!({"type":kind, "timestamp":AT, "content":content})),
            provider_meta: None,
            preamble_application: None,
        }
    });
    let now = || Ok(AT.into());
    let mut conversion = std::pin::pin!(imported_drafts(rows, &now, &mut steps, None));
    let drafts = poll_fn(|cx| {
        let before = consumed.get();
        let result = conversion.as_mut().poll(cx);
        assert!(
            consumed.get() - before <= 5,
            "import exceeded one 10 ms step"
        );
        result
    })
    .await
    .unwrap();
    assert_eq!(drafts.len(), HISTORY_ROWS + 1);
    for (i, row) in drafts[..HISTORY_ROWS].iter().enumerate() {
        assert_eq!(row.at, AT);
        if i % 2 == 0 {
            assert!(matches!(&row.data, LedgerRowData::UserInput { detail }
                if detail.message.content == format!("<garcon-message from=\"1\">Request {i}</garcon-message> Synthetic text.")));
        } else {
            assert!(
                matches!(&row.data, LedgerRowData::ProviderRow { message: ChatMessage::Assistant(reply) }
                if reply.content == format!("Reply {i}. <garcon-note>x</garcon-note> Synthetic text."))
            );
        }
    }
    assert!(matches!(&drafts[HISTORY_ROWS].data,
        LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. } if detail["type"] == "chat-id-request"));
})
        .await;
}

#[derive(Default)]
struct AdoptionWarnings(RefCell<Vec<Value>>);

impl AgentLogger for AdoptionWarnings {
    fn debug(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn info(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}
    fn error(&self, _: &str, _: Option<&IndexMap<String, Opaque>>) {}

    fn warn(&self, message: &str, fields: Option<&IndexMap<String, Opaque>>) {
        self.0.borrow_mut().push(json!([message, fields]));
    }
}

struct Registry {
    entry: RefCell<RegisteredTranscriptChat>,
    repairs: Cell<u32>,
    removed: Cell<bool>,
    fail_repair: Cell<bool>,
    reassign_once_seeding: RefCell<Option<PathBuf>>,
}

impl TranscriptAdoptionRegistry for Registry {
    fn get_chat(&self, chat_id: &str) -> Option<RegisteredTranscriptChat> {
        if chat_id == CHAT
            && self
                .reassign_once_seeding
                .borrow()
                .as_ref()
                .is_some_and(|ledger| ledger.exists())
        {
            self.reassign_once_seeding.replace(None);
            self.entry.borrow_mut().ownership_epoch = "owner-2".into();
        }
        (matches!(chat_id, CHAT | "unrelated") && !(chat_id == CHAT && self.removed.get()))
            .then(|| self.entry.borrow().clone())
    }

    fn update_session_cache(&self, _: &str, cache: TranscriptSessionCache) -> LedgerResult<()> {
        if self.fail_repair.get() {
            return Err("synthetic cache failure".into());
        }
        self.entry.borrow_mut().session = cache;
        self.repairs.set(self.repairs.get() + 1);
        Ok(())
    }
}

struct Fixture {
    store: Rc<TranscriptLedgerStore>,
    registry: Rc<Registry>,
    adoption: TranscriptAdoptionService,
    adopted: Rc<Cell<u32>>,
}

impl Fixture {
    async fn ensure(
        &self,
        chat_id: &str,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<TranscriptView> {
        let key = self.store.register_chat_key(chat_id)?;
        let adoption: &dyn TranscriptViewAdoption = &self.adoption;
        adoption.ensure(&key, signal).await
    }

    async fn has_view(&self, chat_id: &str) -> bool {
        let key = self.store.register_chat_key(chat_id).unwrap();
        let Some(pin) = self.store.probe_existing_pinned(&key).await.unwrap() else {
            return false;
        };
        self.store
            .current_view_for_pin(&key, &pin)
            .unwrap()
            .is_some()
    }

    async fn rows(&self, chat_id: &str) -> Vec<LedgerRow> {
        let _pin = self.store.pin_chat_for_test(chat_id).await.unwrap();
        self.store.current_rows(chat_id).unwrap()
    }
}

fn fixture(root: &Path) -> Fixture {
    fixture_with(root, |_, _| {})
}

fn fixture_with(
    root: &Path,
    configure: impl FnOnce(&Rc<Registry>, &mut TranscriptAdoptionOptions),
) -> Fixture {
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                create_view_id: Some(Rc::new(|| transcript_view_id(VIEW).unwrap())),
                now: Some(Rc::new(|| Ok(AT.into()))),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let registry = Rc::new(Registry {
        entry: RefCell::new(RegisteredTranscriptChat {
            agent_id: "synthetic".into(),
            executor_id: Some("executor-one".into()),
            ownership_epoch: "owner-1".into(),
            project_path: root.to_string_lossy().into_owned(),
            model: "modelB".into(),
            settings_by_agent: Default::default(),
            session: TranscriptSessionCache {
                agent_session_id: Some("session-one".into()),
                ..Default::default()
            },
            carry_over_revision: "carry-v1:0".into(),
            legacy_carryover: false,
        }),
        repairs: Cell::default(),
        removed: Cell::default(),
        fail_repair: Cell::default(),
        reassign_once_seeding: RefCell::default(),
    });
    let adopted = Rc::new(Cell::new(0));
    let mut options = TranscriptAdoptionOptions {
        store: store.clone(),
        registry: registry.clone(),
        on_adopted: Some(Rc::new({
            let adopted = adopted.clone();
            move |_| {
                adopted.set(adopted.get() + 1);
                Ok(())
            }
        })),
        logger: None,
        clock: Some(Rc::new(ManualClock::new(1_795_856_400_000))),
    };
    configure(&registry, &mut options);
    let store = options.store.clone();
    let adoption = TranscriptAdoptionService::new(options);
    Fixture {
        store,
        registry,
        adoption,
        adopted,
    }
}

#[tokio::test]
async fn managed_adoption_notifies_then_repairs_even_when_the_request_is_cancelled_at_promotion() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let cancellation = CancellationToken::new();
            let f = fixture_with(root.path(), |registry, options| {
                options.store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let registry = registry.clone();
                let store = options.store.clone();
                let cancellation = cancellation.clone();
                let notify = options.on_adopted.take().unwrap();
                options.on_adopted = Some(Rc::new(move |chat| {
                    assert!(
                        store.existing_current_view(chat)?.is_some(),
                        "promotion must precede notification"
                    );
                    assert_eq!(registry.repairs.get(), 0);
                    registry.entry.borrow_mut().session.agent_session_id =
                        Some("stale-cache".into());
                    cancellation.cancel();
                    notify(chat)
                }));
            });
            let key = f.store.register_chat_key(CHAT).unwrap();
            let adoption: &dyn TranscriptViewAdoption = &f.adoption;
            let view = adoption
                .ensure(&key, Some(TranscriptReadSignal::new(&cancellation)))
                .await
                .unwrap();
            assert!(cancellation.is_cancelled());
            assert_eq!(f.adopted.get(), 1);
            assert_eq!(f.registry.repairs.get(), 1);
            assert_eq!(
                f.registry
                    .entry
                    .borrow()
                    .session
                    .agent_session_id
                    .as_deref(),
                Some("session-one")
            );
            assert_eq!(adoption.ensure(&key, None).await.unwrap(), view);
            assert_eq!(f.adopted.get(), 1);
            assert_eq!(f.registry.repairs.get(), 1);
            crate::service::TranscriptLedgerService::new(f.store.clone(), Default::default())
                .drain_managed_for_shutdown()
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn seeds_an_unimported_chat_with_its_session_and_a_reload_notice() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            f.registry.entry.borrow_mut().session.native_session =
                Some(garcon_interface::transcript::AgentNativeSessionRef {
                    owner_id: "synthetic".into(),
                    schema_version: 1,
                    value: json!({"path": "/synthetic/history.jsonl"}).into(),
                });
            let (first, second) = tokio::join!(f.ensure(CHAT, None), f.ensure(CHAT, None));
            let view = first.unwrap();
            assert_eq!(second.unwrap(), view);
            assert_eq!(view.content_start_ordinal, 1);
            assert_eq!(f.adopted.get(), 1);
            let rows = f.rows(CHAT).await;
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].ordinal, 1);
            let LedgerRowData::Session { detail } = &rows[0].data else {
                panic!("expected the session row first: {rows:?}");
            };
            assert_eq!(detail.agent_session_id, "session-one");
            assert_eq!(
                detail
                    .native_session
                    .as_ref()
                    .map(|native| &native.owner_id),
                Some(&"synthetic".to_owned())
            );
            assert!(matches!(&rows[1].data,
                LedgerRowData::Notice { message, detail: LedgerNoticeDetail::Other(detail) }
                    if message == HISTORY_NOT_IMPORTED_NOTICE
                        && detail.as_value() == &json!({"type": "history-not-imported"})));
            f.store.close_for_test().await.unwrap();

            let reopened = fixture(root.path());
            reopened
                .registry
                .entry
                .borrow_mut()
                .session
                .agent_session_id = Some("old-cache".into());
            assert_eq!(reopened.ensure(CHAT, None).await.unwrap(), view);
            assert_eq!(reopened.adopted.get(), 0);
            assert_eq!(reopened.registry.repairs.get(), 1);
            assert_eq!(
                reopened
                    .registry
                    .entry
                    .borrow()
                    .session
                    .agent_session_id
                    .as_deref(),
                Some("session-one")
            );
            assert_eq!(reopened.rows(CHAT).await, rows);
        })
        .await;
}

#[tokio::test]
async fn seeds_a_chat_without_a_session_empty() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            f.registry.entry.borrow_mut().session = TranscriptSessionCache::default();
            let view = f.ensure(CHAT, None).await.unwrap();
            assert_eq!(view.content_start_ordinal, 1);
            assert!(f.rows(CHAT).await.is_empty());
            assert_eq!(f.adopted.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn refuses_legacy_carryover_without_creating_a_ledger() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            f.registry.entry.borrow_mut().legacy_carryover = true;
            let error = f.ensure(CHAT, None).await.unwrap_err();
            let unavailable = error
                .downcast_ref::<TranscriptHistoryUnavailableError>()
                .unwrap();
            let message = format!(
                "This chat has earlier history that this release cannot import. Open it once with Garcon {LAST_RELEASE_IMPORTING_CARRYOVER} to import it."
            );
            assert_eq!(
                unavailable.history_state,
                ChatHistoryState::Degraded {
                    error_code: CARRYOVER_NOT_IMPORTED.into(),
                    retryable: false,
                    message: Some(message.clone()),
                }
            );
            let domain = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.code, ErrorCode::TRANSCRIPT_UNAVAILABLE);
            assert_eq!(domain.status, 422);
            assert!(!domain.retryable);
            assert_eq!(error.to_string(), message);
            assert!(!f.has_view(CHAT).await);
            assert_eq!(f.adopted.get(), 0);
            assert!(f.ensure(CHAT, None).await.is_err());

            f.registry.entry.borrow_mut().legacy_carryover = false;
            assert_eq!(f.ensure(CHAT, None).await.unwrap().content_start_ordinal, 1);
            assert_eq!(f.adopted.get(), 1);
        })
        .await;
}

#[cfg(feature = "test-support")]
async fn until_held(
    adoption: &mut (impl std::future::Future<Output = LedgerResult<TranscriptView>> + Unpin),
    hold: &mut crate::storage_gate::StorageIoHold,
) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::select! {
            biased;
            result = adoption => panic!("adoption settled before its storage hold: {result:?}"),
            entered = hold.entered() => { entered.unwrap(); }
        }
    })
    .await
    .unwrap();
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn managed_adoption_held_in_seeding_cannot_seed_notify_or_repair_a_same_id_successor() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            let old = f.store.register_chat_key(CHAT).unwrap();
            let mut hold = f.store.hold_next_cold_open_for_test(CHAT).unwrap();
            let adoption: &dyn TranscriptViewAdoption = &f.adoption;
            let mut seeding = Box::pin(adoption.ensure(&old, None));
            until_held(&mut seeding, &mut hold).await;
            let mut delete = Box::pin(f.store.delete_chat(&old));
            assert!(futures::poll!(delete.as_mut()).is_pending());
            hold.release();
            delete.await.unwrap();
            let successor = f.store.register_chat_key(CHAT).unwrap();
            let view = f
                .store
                .seed_current_view(
                    &successor,
                    crate::store::InitializeViewInput {
                        view_id: Some(transcript_view_id("same-id-successor").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            assert!(matches!(
                seeding.await.unwrap_err().downcast_ref(),
                Some(crate::store::LedgerAdmissionError::Retired)
            ));
            assert_eq!(f.adopted.get(), 0);
            assert_eq!(f.registry.repairs.get(), 0);
            assert_eq!(f.store.existing_current_view(CHAT).unwrap(), Some(view));
            crate::service::TranscriptLedgerService::new(f.store.clone(), Default::default())
                .drain_managed_for_shutdown()
                .await
                .unwrap();
        })
        .await;
}

#[cfg(feature = "test-support")]
fn deleted_underneath(error: &(dyn std::error::Error + 'static)) -> bool {
    matches!(
        error.downcast_ref(),
        Some(crate::store::LedgerAdmissionError::Retired)
    ) || error.to_string() == format!("Chat ownership changed while adopting {CHAT}")
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn does_not_recreate_a_deleted_ledger_when_a_queued_adoption_acquires_the_lock() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            let mut hold = f.store.hold_next_cold_open_for_test(CHAT).unwrap();
            let mut first = Box::pin(f.ensure(CHAT, None));
            until_held(&mut first, &mut hold).await;
            let mut queued = Box::pin(f.ensure(CHAT, None));
            assert!(futures::poll!(queued.as_mut()).is_pending());

            f.registry.removed.set(true);
            let (deleted, (first, queued)) =
                tokio::join!(f.store.delete_chat_for_test(CHAT), async {
                    hold.release();
                    (first.await, queued.await)
                });
            deleted.unwrap();
            assert!(deleted_underneath(first.unwrap_err().as_ref()));
            assert!(deleted_underneath(queued.unwrap_err().as_ref()));
            assert_eq!(f.adopted.get(), 0);
            assert!(!root.path().join(CHAT).exists());
        })
        .await;
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn does_not_recreate_a_ledger_deleted_just_after_the_final_ownership_check() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            let ledgers =
                crate::directories::ensure_ledger_root_directory(root.path().to_str().unwrap())
                    .unwrap();
            let mut hold = crate::storage_gate::hold_io_for_test(
                crate::storage_gate::IoKind::BulkStage,
                Path::new(&ledgers).join(CHAT).join("ledger.sqlite"),
            )
            .unwrap();
            let mut seeding = Box::pin(f.ensure(CHAT, None));
            until_held(&mut seeding, &mut hold).await;
            assert!(f.store.existing_current_view(CHAT).unwrap().is_none());

            f.registry.removed.set(true);
            let (deleted, error) = tokio::join!(f.store.delete_chat_for_test(CHAT), async {
                hold.release();
                seeding.await
            });
            deleted.unwrap();
            assert!(deleted_underneath(error.unwrap_err().as_ref()));
            assert!(!root.path().join(CHAT).exists());
            assert_eq!(f.adopted.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn genesis_rechecks_ownership_before_creating_a_view() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            f.registry
                .reassign_once_seeding
                .replace(Some(root.path().join(CHAT).join("ledger.sqlite")));
            let error = f.ensure(CHAT, None).await.unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("Chat ownership changed while adopting {CHAT}")
            );
            assert!(f.registry.reassign_once_seeding.borrow().is_none());
            assert!(!f.has_view(CHAT).await);
            assert_eq!(f.adopted.get(), 0);
            assert!(f.ensure(CHAT, None).await.is_ok());
        })
        .await;
}

#[tokio::test]
async fn runs_lazy_adoption_only_once_under_concurrent_first_opens() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path(), false);
            let (release, gate) = oneshot::channel();
            f.frozen.hold_next.replace(Some(gate));
            let mut first = std::pin::pin!(f.ensure(CHAT, None));
            while f.frozen.calls.get() == 0 {
                assert!(futures::poll!(first.as_mut()).is_pending());
                tokio::task::yield_now().await;
            }
            let mut second = std::pin::pin!(f.ensure(CHAT, None));
            assert!(futures::poll!(second.as_mut()).is_pending());
            assert_eq!(f.frozen.calls.get(), 1);
            assert_eq!(f.integrations.history.calls.get(), 0);
            assert!(f.store.existing_current_view(CHAT).unwrap().is_none());
            release.send(()).unwrap();

            let adopted = first.await.unwrap();
            assert_eq!(second.await.unwrap(), adopted);
            assert_eq!(f.ensure(CHAT, None).await.unwrap(), adopted);
            assert_eq!(f.frozen.calls.get(), 1);
            assert_eq!(f.integrations.history.calls.get(), 1);
            assert_eq!(f.adopted.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn does_not_recreate_a_deleted_ledger_when_a_queued_adoption_acquires_the_lock() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path(), false);
            let (release, gate) = oneshot::channel();
            f.frozen.hold_next.replace(Some(gate));
            let mut first = std::pin::pin!(f.ensure(CHAT, None));
            while f.frozen.calls.get() == 0 {
                assert!(futures::poll!(first.as_mut()).is_pending());
                tokio::task::yield_now().await;
            }
            let mut queued = std::pin::pin!(f.ensure(CHAT, None));
            assert!(futures::poll!(queued.as_mut()).is_pending());
            assert_eq!(f.frozen.calls.get(), 1);

            f.registry.removed.set(true);
            f.store.delete_chat_for_test(CHAT).await.unwrap();
            release.send(()).unwrap();
            assert_eq!(
                first.await.unwrap_err().to_string(),
                format!("Chat ownership changed while adopting {CHAT}")
            );
            assert_eq!(
                queued.await.unwrap_err().to_string(),
                format!("Chat ownership changed while adopting {CHAT}")
            );
            assert_eq!(f.frozen.calls.get(), 1);
            assert_eq!(f.adopted.get(), 0);
            assert!(!root.path().join(CHAT).exists());
        })
        .await;
}

#[tokio::test]
async fn does_not_recreate_a_ledger_deleted_just_after_the_final_ownership_check() {
    LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let f = fixture(root.path(), false);
    f.frozen.extra_rows.set(501);
    let mut adoption = std::pin::pin!(f.ensure(CHAT, None));
    poll_fn(|context| {
        assert!(adoption.as_mut().poll(context).is_pending());
        let path = root.path().join(CHAT).join("ledger-v4.sqlite");
        if !path.exists() {
            return Poll::Pending;
        }
        let db = rusqlite::Connection::open(path).unwrap();
        let staged: i64 = db.query_row(
            "SELECT (SELECT count(*) FROM transcript_rows r
                     JOIN transcript_views v ON v.view_seq = (r.id >> 32) WHERE v.status = 'staging')
              + (SELECT coalesce(sum(b.end_ordinal - (b.id & 4294967295) + 1), 0) FROM transcript_blocks b
                 JOIN transcript_views v ON v.view_seq = (b.id >> 32) WHERE v.status = 'staging')",
            [], |row| row.get(0)).unwrap();
        if staged == 0 {
            return Poll::Pending;
        }
        assert!(f.registry.lookups.get() >= 3);
        assert_eq!(staged, 500);
        assert!(f.store.existing_current_view(CHAT).unwrap().is_none());
        Poll::Ready(())
    }).await;

    f.registry.removed.set(true);
    let (deleted, error) = tokio::join!(f.store.delete_chat_for_test(CHAT), adoption);
    deleted.unwrap();
    let error = error.unwrap_err();
    assert!(!root.path().join(CHAT).exists());
    assert_eq!(
        error.to_string(),
        format!("Chat ownership changed while adopting {CHAT}")
    );
    assert_eq!(f.adopted.get(), 0);
})
        .await;
}

#[tokio::test]
async fn rejects_an_unregistered_chat_without_materializing_its_ledger() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            assert_eq!(
                f.ensure("missing", None).await.unwrap_err().to_string(),
                "Cannot adopt transcript for unknown chat missing"
            );
            assert!(!root.path().join("missing").exists());
            assert_eq!(f.adopted.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn tlv5_l11_02_corrupt_open_never_seeds_or_rewrites_the_file() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path());
            let directory = root.path().join(CHAT);
            std::fs::create_dir(&directory).unwrap();
            let path = directory.join("ledger-v4.sqlite");
            let corrupt = b"not a SQLite database";
            std::fs::write(&path, corrupt).unwrap();

            let error = f.ensure(CHAT, None).await.unwrap_err();
            assert!(error.is::<LedgerError>());
            assert_eq!(
                safe_fence_diagnostic(error.as_ref()).cause_code,
                "SQLITE_NOTADB"
            );
            let reader = TranscriptViewReader::new(f.store.clone(), Rc::new(f.adoption));
            let error = reader
                .page(CHAT, garcon_js::Number(1.0), None, None, None)
                .await
                .unwrap_err();
            assert!(error.is::<TranscriptHistoryUnavailableError>());
            assert_eq!(f.adopted.get(), 0);
            assert_eq!(std::fs::read(path).unwrap(), corrupt);
        })
        .await;
}

#[tokio::test]
async fn does_not_announce_failed_or_aborted_adoption() {
    LocalSet::new()
        .run_until(async {
            for aborted in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let f = fixture(root.path());
                let signal = CancellationToken::new();
                if aborted {
                    signal.cancel();
                } else {
                    f.registry.entry.borrow_mut().legacy_carryover = true;
                }
                let error = f
                    .ensure(CHAT, Some(crate::store::TranscriptReadSignal::new(&signal)))
                    .await
                    .unwrap_err();
                let metadata = error_metadata(error.as_ref());
                if aborted {
                    assert_eq!(metadata.name, "AbortError");
                } else {
                    assert_eq!(metadata.code, Some("TRANSCRIPT_UNAVAILABLE"));
                }
                assert_eq!(f.adopted.get(), 0);
                assert!(!f.has_view(CHAT).await);
            }
        })
        .await;
}

#[tokio::test]
async fn contains_adoption_notification_failures_after_the_view_is_durable() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let warnings = Rc::new(AdoptionWarnings::default());
            let f = fixture_with(root.path(), |_, options| {
                let store = options.store.clone();
                let original = options.on_adopted.take().unwrap();
                options.on_adopted = Some(Rc::new(move |id| {
                    assert_eq!(
                        store.existing_current_view(id)?.unwrap().view_id.as_str(),
                        VIEW
                    );
                    original(id)?;
                    Err("synthetic private callback error".into())
                }));
                options.logger = Some(warnings.clone());
            });

            let adopted = f.ensure(CHAT, None).await.unwrap();
            assert_eq!(
                f.store.existing_current_view(CHAT).unwrap(),
                Some(adopted.clone())
            );
            assert_eq!(f.adopted.get(), 1);
            assert_eq!(f.ensure(CHAT, None).await.unwrap(), adopted);
            assert_eq!(f.adopted.get(), 1);
            assert_eq!(
                &*warnings.0.borrow(),
                &[json!([
                    "Transcript adoption notification failed.",
                    {"code":"TRANSCRIPT_ADOPTION_NOTIFICATION_FAILED"}
                ])]
            );
        })
        .await;
}

#[tokio::test]
async fn announces_a_durable_view_before_session_cache_repair() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture_with(root.path(), |registry, options| {
                let registry = registry.clone();
                let store = options.store.clone();
                let original = options.on_adopted.take().unwrap();
                options.on_adopted = Some(Rc::new(move |id| {
                    assert_eq!(
                        store.existing_current_view(id)?.unwrap().view_id.as_str(),
                        VIEW
                    );
                    assert_eq!(registry.repairs.get(), 0);
                    original(id)?;
                    registry.entry.borrow_mut().session.agent_session_id =
                        Some("stale-session".into());
                    registry.fail_repair.set(true);
                    Ok(())
                }));
            });

            assert_eq!(
                f.ensure(CHAT, None).await.unwrap_err().to_string(),
                "synthetic cache failure"
            );
            let durable = f.store.existing_current_view(CHAT).unwrap().unwrap();
            f.registry.fail_repair.set(false);
            assert_eq!(f.ensure(CHAT, None).await.unwrap(), durable);
            assert_eq!(f.registry.repairs.get(), 1);
            assert_eq!(f.adopted.get(), 1);
        })
        .await;
}
