use std::{
    cell::{Cell, RefCell},
    future::{poll_fn, ready},
    path::Path,
    rc::Rc,
    task::Poll,
};

use crate::{
    adoption::{
        CarryoverQuarantine, LegacyHistoryIntegration, RegisteredTranscriptChat,
        TranscriptAdoptionIntegrations, TranscriptAdoptionOptions, TranscriptAdoptionRegistry,
        TranscriptAdoptionService, TranscriptFrozenHistory, TranscriptSessionCache,
    },
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData, TranscriptView, transcript_view_id},
    errors::{LedgerError, safe_fence_diagnostic},
    imported_drafts::{ImportedRow, imported_drafts},
    sqlite_operations::LedgerResult,
    store::{
        InitializeViewInput, TranscriptLedgerStore, TranscriptLedgerStoreOptions,
        TranscriptReadSignal,
    },
    view_reader::{
        TranscriptHistoryUnavailableError, TranscriptViewAdoption, TranscriptViewReader,
    },
};
use futures::{future::LocalBoxFuture, stream};
use garcon_base::{
    errors::{NamedError, error_metadata},
    event_loop::EventLoopSteps,
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_types::{ChatMessage, parse_chat_message},
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::AgentLogger,
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow,
    },
    resources::AgentInstanceCallOptions,
    versioned_settings::VersionedSettings,
};
use garcon_js::{clock::ManualClock, json::Opaque};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::{sync::oneshot, task::LocalSet};
use tokio_util::sync::CancellationToken;

const CHAT: &str = "1795856400000000";
const VIEW: &str = "adoption-view";
const AT: &str = "2026-11-28T09:00:00.000Z";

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
    entry: RefCell<RegisteredTranscriptChat<()>>,
    repairs: Cell<u32>,
    removed: Cell<bool>,
    fail_repair: Cell<bool>,
    lookups: Cell<usize>,
}

impl TranscriptAdoptionRegistry<()> for Registry {
    fn get_chat(&self, chat_id: &str) -> Option<RegisteredTranscriptChat<()>> {
        if chat_id == CHAT {
            self.lookups.set(self.lookups.get() + 1);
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

#[derive(Default)]
struct History {
    unavailable: Cell<bool>,
    aborted: Cell<bool>,
    empty: Cell<bool>,
    calls: Cell<u32>,
}

impl AgentHistoryImport for History {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _options: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        assert_eq!(
            request.chat.agent_session_id.as_deref(),
            Some("session-one")
        );
        assert_eq!(request.chat.carry_over_revision, "synthetic-revision");
        self.calls.set(self.calls.get() + 1);
        if self.empty.get() {
            return Box::pin(stream::empty());
        }
        let tail = if self.aborted.get() {
            Err(NamedError {
                name: "AbortError".into(),
                message: "The operation was aborted.".into(),
                code: None,
            }
            .into())
        } else if self.unavailable.get() {
            Err(NamedError {
                name: "IOError".into(),
                message: "PRIVATE transcript text".into(),
                code: Some("EIO".into()),
            }
            .into())
        } else {
            Ok(vec![
                imported(
                    "assistant-message",
                    "<garcon-get-chat-id />\nSynthetic answer.",
                    None,
                ),
                imported(
                    "user-message",
                    "<garcon-chat-id>1795856400000000</garcon-chat-id>",
                    None,
                ),
            ])
        };
        Box::pin(stream::iter([
            Ok(vec![imported(
                "user-message",
                "Imported question",
                Some(json!({"event": 1})),
            )]),
            tail,
        ]))
    }
}

fn imported(kind: &str, content: &str, meta: Option<Value>) -> AgentImportedTranscriptRow {
    AgentImportedTranscriptRow {
        message: message(json!({"type": kind, "timestamp": AT, "content": content})),
        provider_meta: meta.map(Into::into),
    }
}

fn message(input: Value) -> ChatMessage {
    parse_chat_message(&input).unwrap().unwrap()
}

struct Integrations {
    history: Rc<History>,
    forbid: bool,
    null_import: Cell<bool>,
}

impl TranscriptAdoptionIntegrations for Integrations {
    fn require(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> LedgerResult<LegacyHistoryIntegration> {
        assert!(
            !self.forbid,
            "existing view must not consult an integration"
        );
        assert_eq!((agent_id, executor_id), ("synthetic", Some("executor-one")));
        Ok(LegacyHistoryIntegration {
            agent_id: agent_id.into(),
            settings: Rc::new(VersionedSettings::new(
                AgentSettingsEnvelope {
                    owner_id: agent_id.into(),
                    schema_version: 1,
                    values: json!({}).into(),
                },
                Vec::new(),
                None,
            )),
            importer: (!self.null_import.get())
                .then(|| self.history.clone() as Rc<dyn AgentHistoryImport>),
        })
    }
}

#[derive(Default)]
struct Frozen {
    calls: Cell<u32>,
    unavailable: Cell<bool>,
    replacement: RefCell<Option<Rc<Registry>>>,
    hold_next: RefCell<Option<oneshot::Receiver<()>>>,
    extra_rows: Cell<usize>,
}

impl TranscriptFrozenHistory<()> for Frozen {
    fn revision(&self, _: &(), _: Option<&CarryoverQuarantine>) -> String {
        "synthetic-revision".into()
    }

    fn load_all(
        &self,
        _: &(),
        _: CancellationToken,
    ) -> LocalBoxFuture<'_, LedgerResult<Vec<ChatMessage>>> {
        self.calls.set(self.calls.get() + 1);
        if let Some(registry) = self.replacement.take() {
            registry.entry.borrow_mut().ownership_epoch = "new-owner".into();
        }
        let gate = self.hold_next.take();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.await?;
            } else {
                tokio::task::yield_now().await;
            }
            if self.unavailable.get() {
                return Err(Box::<dyn std::error::Error>::from("PRIVATE frozen text"));
            }
            let mut prefix = vec![
                message(
                    json!({"type":"user-message","timestamp":AT,"content":"Frozen question","metadata":{"upstreamRequestId":"frozen-input"}}),
                ),
                message(
                    json!({"type":"agent-switch","timestamp":AT,"fromAgentId":"previous","toAgentId":"synthetic","fromModel":"modelA","toModel":"modelB"}),
                ),
            ];
            prefix.extend(std::iter::repeat_n(
                message(json!({"type":"assistant-message","timestamp":AT,"content":"Additional frozen answer"})),
                self.extra_rows.get(),
            ));
            Ok(prefix)
        })
    }
}

struct Fixture {
    store: Rc<TranscriptLedgerStore>,
    registry: Rc<Registry>,
    integrations: Rc<Integrations>,
    frozen: Rc<Frozen>,
    adoption: TranscriptAdoptionService<()>,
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

fn fixture(root: &Path, read: bool) -> Fixture {
    fixture_with(root, read, |_, _| {})
}

fn fixture_with(
    root: &Path,
    read: bool,
    configure: impl FnOnce(&Rc<Registry>, &mut TranscriptAdoptionOptions<()>),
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
                agent_session_id: Some(if read { "old-cache" } else { "session-one" }.into()),
                ..Default::default()
            },
            carryover: (),
            quarantine: None,
        }),
        repairs: Cell::default(),
        removed: Cell::default(),
        fail_repair: Cell::default(),
        lookups: Cell::default(),
    });
    let integrations = Rc::new(Integrations {
        history: Rc::new(History::default()),
        forbid: read,
        null_import: Cell::default(),
    });
    let frozen = Rc::new(Frozen::default());
    let adopted = Rc::new(Cell::new(0));
    let mut options = TranscriptAdoptionOptions {
        store: store.clone(),
        registry: registry.clone(),
        integrations: integrations.clone(),
        frozen_history: frozen.clone(),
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
        integrations,
        frozen,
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
            let f = fixture_with(root.path(), false, |registry, options| {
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
            f.frozen.extra_rows.set(520);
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
async fn managed_adoption_held_in_import_cannot_seed_notify_or_repair_a_same_id_successor() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture_with(root.path(), false, |_, options| {
                options.store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
            });
            let old = f.store.register_chat_key(CHAT).unwrap();
            let (resume, held) = oneshot::channel();
            f.frozen.hold_next.replace(Some(held));
            let adoption: &dyn TranscriptViewAdoption = &f.adoption;
            let mut importing = Box::pin(adoption.ensure(&old, None));
            assert!(futures::poll!(&mut importing).is_pending());
            tokio::select! {
                biased;
                result = &mut importing => panic!("import settled before release: {result:?}"),
                () = async {
                    while f.frozen.calls.get() == 0 { tokio::task::yield_now().await; }
                } => {}
            }
            f.store.delete_chat(&old).await.unwrap();
            // Keep the registry epoch unchanged: the ledger incarnation is what rejects old work.
            let successor = f.store.register_chat_key(CHAT).unwrap();
            let view = f
                .store
                .seed_current_view(
                    &successor,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("same-id-successor").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            resume.send(()).unwrap();
            assert!(matches!(
                importing.await.unwrap_err().downcast_ref(),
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

async fn native(root: &Path, read: bool) -> String {
    let f = fixture(root, read);
    let (first, second) = tokio::join!(f.ensure(CHAT, None), f.ensure(CHAT, None));
    let view = first.unwrap();
    assert_eq!(view, second.unwrap());
    assert_eq!(view.content_start_ordinal, 3);
    assert_eq!(f.frozen.calls.get(), u32::from(!read));
    assert_eq!(f.integrations.history.calls.get(), u32::from(!read));
    assert_eq!(f.adopted.get(), u32::from(!read));
    assert_eq!(f.registry.repairs.get(), u32::from(read));
    let pin = f.store.pin_chat_for_test(CHAT).await.unwrap();
    let head = f.store.high_watermark(CHAT).unwrap();
    let stored = f
        .store
        .with_stored_rows_through(CHAT, &head, |rows| ready(Ok(rows)), None)
        .await
        .unwrap();
    assert_eq!(stored.len(), 7);
    drop(pin);
    f.store.close_for_test().await.unwrap();
    let session = f.registry.entry.borrow().session.agent_session_id.clone();
    serde_json::to_string(&json!({ "view": view, "stored": stored, "session": session })).unwrap()
}

// TLV5-ADOPT.03, TLV5-ADOPT.09, TLV5-CHAT-ID-DISCOVERY.03
#[tokio::test]
async fn tlv5_adopt_03_genesis_order_and_existing_cache_repair_match_between_runtimes() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let expected = include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/adoption-oracle-write.json"
            ))
            .trim_end();
            assert_eq!(native(root.path(), false).await, expected);
            assert_eq!(native(root.path(), true).await, expected);
        })
        .await;
}

// TLV5-ADOPT.01, TLV5-ADOPT.02, TLV5-ADOPT.04, TLV5-ADOPT.10
#[tokio::test]
async fn tlv5_adopt_02_04_10_a_failed_source_is_retryable_and_quarantine_skips_the_prefix() {
    LocalSet::new()
        .run_until(async {
    let root = tempfile::tempdir().unwrap();
    let warnings = Rc::new(AdoptionWarnings::default());
    let f = fixture_with(root.path(), false, |_, options| {
        options.logger = Some(warnings.clone());
    });
    f.integrations.history.unavailable.set(true);
    let error = f.ensure(CHAT, None).await.unwrap_err();
    assert!(error.source().is_none());
    let error = error.downcast::<AgentIntegrationError>().unwrap();
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert_eq!(error.to_string(), "Transcript adoption source failed");
    assert!(error.retryable);
    assert!(error.details.as_ref().is_some_and(
        |detail| **detail == json!({"provider": "synthetic", "phase": "legacy-history-import"})
    ));
    assert_eq!(
        &*warnings.0.borrow(),
        &[json!([
            "Transcript adoption source failed.",
            {"chatId": CHAT, "provider":"synthetic", "phase":"legacy-history-import", "reason":"EIO"}
        ])]
    );
    assert!(!f.has_view(CHAT).await);
    assert_eq!(f.adopted.get(), 0);
    f.integrations.null_import.set(true);
    assert_eq!(
        f.ensure("unrelated", None)
            .await
            .unwrap()
            .content_start_ordinal,
        3
    );
    f.integrations.null_import.set(false);
    f.integrations.history.unavailable.set(false);
    f.registry.entry.borrow_mut().quarantine = Some(CarryoverQuarantine {
        artifact_id: "artifact-1".into(),
        error_code: "CARRYOVER_PARSE_FAILED".into(),
    });
    let view = f.ensure(CHAT, None).await.unwrap();
    assert_eq!(view.content_start_ordinal, 2);
    assert_eq!(f.frozen.calls.get(), 2);
    assert_eq!(f.integrations.history.calls.get(), 2);
    let rows = f.rows(CHAT).await;
    assert_eq!(rows[0].data.kind(), "notice");
    assert_eq!(rows[1].data.kind(), "session");
    assert_eq!(rows[2].data.kind(), "user-input");
})
        .await;
}

#[tokio::test]
async fn tlv5_adopt_01_empty_sources_and_unbound_chats_do_not_need_native_history() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path(), false);
            f.frozen.unavailable.set(true);
            let error = f.ensure(CHAT, None).await.unwrap_err();
            let error = error.downcast::<AgentIntegrationError>().unwrap();
            assert_eq!(error.to_string(), "Transcript adoption source failed");
            assert!(error.details.as_ref().is_some_and(
                |detail| **detail == json!({"provider": "synthetic", "phase": "frozen-prefix"})
            ));
            assert!(!f.has_view(CHAT).await);
            assert_eq!(f.integrations.history.calls.get(), 0);
            f.frozen.unavailable.set(false);
            f.integrations.history.empty.set(true);
            assert_eq!(f.ensure(CHAT, None).await.unwrap().content_start_ordinal, 3);
            assert_eq!(f.rows(CHAT).await.len(), 3);
            assert_eq!(f.integrations.history.calls.get(), 1);
            f.registry.entry.borrow_mut().session = TranscriptSessionCache::default();
            assert_eq!(
                f.ensure("unrelated", None)
                    .await
                    .unwrap()
                    .content_start_ordinal,
                3
            );
            assert_eq!(f.rows("unrelated").await.len(), 2);
            assert_eq!(f.integrations.history.calls.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn a_source_abort_keeps_its_named_error_when_the_caller_is_not_aborted() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path(), false);
            f.integrations.history.aborted.set(true);
            let caller = CancellationToken::new();
            let error = f
                .ensure(CHAT, Some(crate::store::TranscriptReadSignal::new(&caller)))
                .await
                .unwrap_err()
                .downcast::<NamedError>()
                .unwrap();
            assert_eq!(error.name, "AbortError");
            assert_eq!(error.message, "The operation was aborted.");
            assert_eq!(error.code, None);
            assert!(!caller.is_cancelled());
            assert!(!f.has_view(CHAT).await);
        })
        .await;
}

#[tokio::test]
async fn genesis_rechecks_ownership_before_creating_a_view() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path(), false);
            f.frozen.replacement.replace(Some(f.registry.clone()));
            let error = f.ensure(CHAT, None).await.unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("Chat ownership changed while adopting {CHAT}")
            );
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
        let path = root.path().join(CHAT).join("ledger.sqlite");
        if !path.exists() {
            return Poll::Pending;
        }
        let db = rusqlite::Connection::open(path).unwrap();
        let staged: i64 = db.query_row("SELECT count(*) FROM transcript_rows r INNER JOIN transcript_views v USING(view_id) WHERE v.status = 'staging'", [], |row| row.get(0)).unwrap();
        if staged == 0 {
            return Poll::Pending;
        }
        // The final ownership check has returned and the first bounded seed batch is durable.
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
            let f = fixture(root.path(), false);
            assert_eq!(
                f.ensure("missing", None).await.unwrap_err().to_string(),
                "Cannot adopt transcript for unknown chat missing"
            );
            assert!(!root.path().join("missing").exists());
            assert_eq!(f.frozen.calls.get(), 0);
            assert_eq!(f.adopted.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn tlv5_l11_02_corrupt_open_never_imports_available_history_or_rewrites_the_file() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = fixture(root.path(), false);
            let directory = root.path().join(CHAT);
            std::fs::create_dir(&directory).unwrap();
            let path = directory.join("ledger.sqlite");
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
            assert_eq!(f.frozen.calls.get(), 0);
            assert_eq!(f.integrations.history.calls.get(), 0);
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
                let f = fixture(root.path(), false);
                let signal = CancellationToken::new();
                if aborted {
                    signal.cancel();
                } else {
                    f.integrations.history.unavailable.set(true);
                }
                let error = f
                    .ensure(CHAT, Some(crate::store::TranscriptReadSignal::new(&signal)))
                    .await
                    .unwrap_err();
                let metadata = error_metadata(error.as_ref());
                if aborted {
                    assert_eq!(metadata.name, "AbortError");
                    assert_eq!(f.frozen.calls.get(), 0);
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
            let f = fixture_with(root.path(), false, |_, options| {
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
            let f = fixture_with(root.path(), false, |registry, options| {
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
            assert_eq!(f.integrations.history.calls.get(), 1);
        })
        .await;
}
