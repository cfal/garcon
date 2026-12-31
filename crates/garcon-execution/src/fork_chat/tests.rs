use std::{
    cell::Cell,
    path::{Path, PathBuf},
    process::Command,
};

use garcon_chats::{
    agent_ownership_journal::{OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger},
    metadata_store::{MetadataIndexOptions, ledger_transcript_source::LedgerMetadataSource},
    store::RegistryEvent,
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_id::parse_chat_id,
    chat_types::{ChatMessage, parse_chat_message},
    preamble_prefix::create_preamble_prefix,
    preambles::PendingPreambleBoundary,
};
use garcon_interface::{
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow,
    },
    resources::{AgentInstanceCallOptions, AgentResourceScope},
    transcript::AgentChatReference,
};
use garcon_js::clock::ManualClock;
use garcon_ledger::{
    contracts::{RunOrigin, RunOutcome, transcript_view_id},
    input_submission::input_detail,
    native_history_seed::{NativeHistorySeedInput, import_native_history_drafts},
};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

use super::*;

mod required_native_point;

pub(crate) const SOURCE: &str = "1795810498301000";
pub(crate) const TARGET: &str = "1795810498301001";
const AT: &str = "2026-11-28T09:00:00.000Z";
const CRASH_ARTIFACT: &str = "synthetic-native-fork.jsonl";
const FORK_CRASH_EXIT: i32 = 77;

struct NoAgents;
impl OwnershipAgentDirectory for NoAgents {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

struct FixtureLedger(Rc<TranscriptLedgerStore>);
#[async_trait(?Send)]
impl OwnershipLedger for FixtureLedger {
    async fn delete_chat(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.0.delete_chat_for_test(chat_id).await
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ForkMode {
    Native,
    Deferred,
    Compacted,
    DeepNative,
    Unmaterialized,
    Unsupported,
    LostReply,
    UnconfirmedDiscard,
    PendingRelease,
    PendingReleaseWithDiscardRetry,
    CancelAfterFork,
    MissingHistory,
    ExitBeforeRegistration,
}

pub(crate) struct Sessions {
    mode: ForkMode,
    crash_artifact: Option<PathBuf>,
    native_user_prompts: Cell<Option<Vec<String>>>,
    pub(crate) calls: RefCell<Vec<Value>>,
}

struct NativePrompts(Vec<String>);

impl AgentHistoryImport for NativePrompts {
    fn load(
        &self,
        request: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        assert_eq!(request.chat.chat_id, TARGET);
        assert_eq!(
            request.chat.agent_session_id.as_deref(),
            Some("forked-session")
        );
        let rows = self
            .0
            .iter()
            .map(|text| AgentImportedTranscriptRow {
                message: parse_chat_message(
                    &json!({"type":"user-message","timestamp":AT,"content":text}),
                )
                .unwrap()
                .unwrap(),
                provider_meta: None,
            })
            .collect::<Vec<_>>();
        Box::pin(futures::stream::iter([Ok(rows)]))
    }
}

#[async_trait(?Send)]
impl ForkSessions for Sessions {
    async fn fork(
        &self,
        input: ForkSessionRequest<'_>,
    ) -> ExecutionOperationResult<Option<ForkedAgentSessionOutcome>> {
        self.calls.borrow_mut().push(if matches!(
            self.mode,
            ForkMode::Deferred | ForkMode::Compacted
        ) {
            json!({
                "fork": input.point.as_ref().map(|point| point.ordinal),
                "providerMeta": input.point.as_ref().and_then(|point| point.provider_meta).map(Opaque::as_value),
                "prompted": input.prompted,
                "promptedTipMeta": input.prompted_tip_meta.as_ref().map(Opaque::as_value),
            })
        } else {
            json!({
                "fork": input.point.as_ref().map(|point| point.ordinal),
                "providerMeta": input.point.as_ref().and_then(|point| point.provider_meta).map(Opaque::as_value),
            })
        });
        if matches!(self.mode, ForkMode::Deferred) {
            return Ok(Some(ForkedAgentSessionOutcome::OnStart {
                fork: json!({"source":"source-session","whole":input.point.is_none()}).into(),
                scope: AgentResourceScope {
                    executor_id: "local".into(),
                    instance_id: "fork-fixture".into(),
                    integration_id: "test".into(),
                },
            }));
        }
        if matches!(self.mode, ForkMode::Unmaterialized) {
            return Ok(Some(ForkedAgentSessionOutcome::Unmaterialized));
        }
        if matches!(self.mode, ForkMode::Unsupported) {
            return Ok(None);
        }
        if matches!(self.mode, ForkMode::LostReply) {
            return Err(Box::new(garcon_interface::errors::AgentCallError::new(
                garcon_interface::errors::AgentDeliveryOutcome::Unknown,
                "Synthetic lost fork reply",
            )));
        }
        let session = StartedAgentSession {
            agent_session_id: "forked-session".into(),
            native_session: None,
            native_seed_receipt: None,
        };
        let cleanup = NativeForkCleanup {
            scope: AgentResourceScope {
                executor_id: "local".into(),
                instance_id: "fork-fixture".into(),
                integration_id: "test".into(),
            },
            session: session.clone(),
        };
        if matches!(self.mode, ForkMode::CancelAfterFork) {
            input.signal.token().cancel();
        }
        if let Some(path) = &self.crash_artifact {
            std::fs::write(path, &session.agent_session_id)?;
        }
        Ok(Some(ForkedAgentSessionOutcome::Materialized {
            session,
            cleanup: Box::new(cleanup),
        }))
    }

    async fn discard(&self, cleanup: &NativeForkCleanup) -> ExecutionOperationResult<()> {
        self.calls.borrow_mut().push(json!({"discard": cleanup.session.agent_session_id, "instance": cleanup.scope.instance_id}));
        if matches!(self.mode, ForkMode::PendingReleaseWithDiscardRetry)
            && self
                .calls
                .borrow()
                .iter()
                .filter(|call| call.get("discard").is_some())
                .count()
                == 1
        {
            return Err("Synthetic offline executor".into());
        }
        if matches!(self.mode, ForkMode::UnconfirmedDiscard) {
            return Err(Box::new(garcon_interface::errors::AgentCallError::new(
                garcon_interface::errors::AgentDeliveryOutcome::Unknown,
                "Synthetic lost discard reply",
            )));
        }
        Ok(())
    }

    async fn read_history(
        &self,
        input: ForkNativeHistoryInput<'_>,
    ) -> ExecutionOperationResult<Option<Vec<LedgerRowDraft>>> {
        self.calls
            .borrow_mut()
            .push(json!({"readHistory": input.fork.session.agent_session_id}));
        if self.crash_artifact.is_some() {
            std::process::exit(FORK_CRASH_EXIT);
        }
        if let Some(prompts) = self.native_user_prompts.take() {
            let source = input.source_session;
            return import_native_history_drafts(NativeHistorySeedInput {
                chat: AgentChatReference {
                    chat_id: input.target_chat_id.to_string(),
                    agent_id: source.agent_id.clone(),
                    agent_session_id: Some(input.fork.session.agent_session_id.clone()),
                    project_path: source.project_path.clone(),
                    model: source.model.clone(),
                    native_session: input.fork.session.native_session.clone(),
                    carry_over_revision: "synthetic-revision".into(),
                    native_seed_receipt: input.fork.session.native_seed_receipt.clone(),
                    settings: AgentSettingsEnvelope {
                        owner_id: source.agent_id.clone(),
                        schema_version: 1,
                        values: json!({}).into(),
                    },
                },
                importer: &NativePrompts(prompts),
                signal: input.signal,
                now: &|| Ok(AT.into()),
                preamble_evidence: input.preamble_evidence,
                on_rows_read: None,
            })
            .await
            .map(Some);
        }
        if matches!(
            self.mode,
            ForkMode::MissingHistory | ForkMode::UnconfirmedDiscard
        ) {
            return Err(DomainError::new(
                ErrorCode::HISTORY_LOAD_FAILED,
                "Synthetic native history is unavailable",
                409,
                true,
            )
            .into());
        }
        if matches!(self.mode, ForkMode::Compacted) {
            return Ok(Some(vec![
                assistant("Source reply", "source-position"),
                compaction(),
                assistant("Later reply", "later-position"),
            ]));
        }
        if matches!(self.mode, ForkMode::DeepNative) {
            let depth = garcon_js::json::MAX_JSON_DEPTH - 2;
            let wire = format!(
                r#"{{"type":"tool-result","timestamp":"{AT}","toolId":"synthetic-tool","content":{}"child native leaf"{}}}"#,
                r#"{"nested":"#.repeat(depth),
                "}".repeat(depth),
            );
            let wire = Opaque::parse(&wire)?;
            let message = parse_chat_message(wire.as_value())?.unwrap();
            return Ok(Some(vec![LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow { message },
            }]));
        }
        Ok(Some(vec![assistant(
            "Reply from the fork",
            "fork-position",
        )]))
    }
}

#[test]
fn fork_seeds_a_depth_limit_native_row_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(LocalSet::new().run_until(async {
                    let root = tempfile::tempdir().unwrap();
                    let (service, _, source) =
                        fixture(root.path(), ForkMode::DeepNative, true).await;
                    let target = parse_chat_id(&json!(TARGET)).unwrap();
                    let fork = service
                        .create(ForkChatInput {
                            source: &source.entry,
                            source_chat_id: &source.id,
                            target_chat_id: &target,
                            signal: TranscriptReadSignal::new(&CancellationToken::new()),
                            up_to_ordinal: Some(3),
                            fidelity: ForkFidelity::Ordinary {
                                allow_handoff_fork: false,
                            },
                        })
                        .await
                        .unwrap();
                    let rows = service
                        .ledger
                        .with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET))
                        .await
                        .unwrap();
                    let LedgerRowData::ProviderRow {
                        message: ChatMessage::ToolResult(result),
                    } = &rows.last().unwrap().data
                    else {
                        panic!("expected the child native tool result");
                    };
                    let mut nested = result.content.as_value();
                    for _ in 0..(garcon_js::json::MAX_JSON_DEPTH - 2) {
                        nested = &nested["nested"];
                    }
                    assert_eq!(nested, "child native leaf");
                    fork.rollback().await.unwrap();
                }));
        })
        .unwrap()
        .join()
        .unwrap();
}

fn assistant(content: &str, position: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: Some(json!({"position": position}).into()),
        data: LedgerRowData::ProviderRow {
            message: parse_chat_message(
                &json!({"type":"assistant-message","timestamp":AT,"content":content}),
            )
            .unwrap()
            .unwrap(),
        },
    }
}

fn compaction() -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: Some(json!({"position":"compaction-position"}).into()),
        data: LedgerRowData::ProviderRow {
            message: parse_chat_message(&json!({
                "type":"compaction",
                "timestamp":AT,
                "trigger":"auto",
                "summary":"Synthetic compacted summary",
                "preTokens":20,
                "postTokens":5,
            }))
            .unwrap()
            .unwrap(),
        },
    }
}

const SEED_BATCH_FAILURE: &str = "synthetic second seed batch failure";

pub(crate) fn assert_seed_batch_failure(error: &(dyn Error + 'static)) {
    let Some(garcon_ledger::errors::LedgerError::Fenced { cause, .. }) = error.downcast_ref()
    else {
        panic!("expected a fenced seed failure, got {error}");
    };
    assert!(cause.to_string().contains(SEED_BATCH_FAILURE), "{cause}");
}

pub(crate) async fn seed_batch_failure_fixture(
    store: &Rc<TranscriptLedgerStore>,
    root: &Path,
    source: &str,
    target: &str,
) {
    let source = store.register_chat_key(source).unwrap();
    let rows = vec![assistant("Synthetic retained reply", "synthetic"); 501];
    store
        .seed_current_view(
            &source,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &rows,
            },
        )
        .await
        .unwrap();

    let prospective = store.reserve_prospective_chat(target).await.unwrap();
    let pin = store.ensure_open_pinned(prospective.key()).await.unwrap();
    assert!(
        store
            .current_view_for_pin(prospective.key(), &pin)
            .unwrap()
            .is_none()
    );
    drop(pin);
    store.evict_if_idle(prospective.key()).await.unwrap();
    drop(prospective);
    let db = rusqlite::Connection::open(root.join(target).join("ledger-v4.sqlite")).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER fail_seed_batch BEFORE INSERT ON transcript_rows
         WHEN (NEW.id & 4294967295) = 501 AND EXISTS (
             SELECT 1 FROM transcript_rows WHERE id = NEW.id - 1
         ) BEGIN SELECT RAISE(ABORT, '{SEED_BATCH_FAILURE}'); END;"
    ))
    .unwrap();
}

pub(crate) async fn fixture(
    root: &Path,
    mode: ForkMode,
    seed: bool,
) -> (ForkChatService, Rc<Sessions>, NewChatRegistryEntry) {
    fixture_with_view_ids(root, mode, seed, "source-view", "target-view").await
}

async fn fixture_with_view_ids(
    root: &Path,
    mode: ForkMode,
    seed: bool,
    source_view: &str,
    target_view: &str,
) -> (ForkChatService, Rc<Sessions>, NewChatRegistryEntry) {
    let target_view = target_view.to_owned();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.join("ledger").to_str().unwrap(),
            garcon_ledger::store::TranscriptLedgerStoreOptions {
                create_view_id: Some(Rc::new(move || transcript_view_id(&target_view).unwrap())),
                now: Some(Rc::new(|| Ok(AT.into()))),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let clock = Rc::new(ManualClock::new(
        garcon_js::date_parse::date_parse(AT).unwrap(),
    ));
    let registry = ChatRegistry::open(root).await.unwrap();
    let settings = SettingsStore::open(root.to_str().unwrap(), Default::default())
        .await
        .unwrap();
    let ownership = AgentOwnershipJournal::open(
        root,
        registry.clone(),
        Rc::new(NoAgents),
        Rc::new(FixtureLedger(store.clone())),
        Rc::new(|id| id == "local"),
        Default::default(),
    )
    .await
    .unwrap();
    let metadata = MetadataIndex::open(
        registry.clone(),
        Rc::new(LedgerMetadataSource::new(store.clone())),
        MetadataIndexOptions {
            clock: clock.clone(),
            ..Default::default()
        },
    )
    .await;
    let sessions = Rc::new(Sessions {
        mode,
        crash_artifact: matches!(mode, ForkMode::ExitBeforeRegistration)
            .then(|| root.join(CRASH_ARTIFACT)),
        native_user_prompts: Cell::default(),
        calls: RefCell::default(),
    });
    let mut source = NewChatRegistryEntry::new(
        parse_chat_id(&json!(SOURCE)).unwrap(),
        "test".into(),
        "model".into(),
        "/fixture".into(),
        ChatPreambleSelection {
            revision: 2,
            ordered_preamble_ids: vec![],
        },
    );
    source.entry.agent_session_id = Some("source-session".into());
    source.entry.tags = vec!["fixture".into()];
    if matches!(
        mode,
        ForkMode::PendingRelease | ForkMode::PendingReleaseWithDiscardRetry
    ) {
        source.entry.agent_settings_by_id.insert(
            "test".into(),
            garcon_contract::agent_settings::create_empty_agent_settings("test"),
        );
    }
    if let Some(entry) = registry.get_chat(SOURCE) {
        source.entry = entry;
    } else {
        registry.add_chat(source.clone()).unwrap();
    }
    if seed {
        store
            .with_pin_for_test(SOURCE, |pinned| {
                pinned.initialize_current_view(
                    SOURCE,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id(source_view).unwrap()),
                        content_start_ordinal: 2,
                        rows: &[
                            assistant("Earlier binding", "old-position"),
                            assistant("Source reply", "source-position"),
                            LedgerRowDraft {
                                at: AT.into(),
                                provider_meta: None,
                                data: LedgerRowData::Notice {
                                    message: "Synthetic diagnostic".into(),
                                    detail: LedgerNoticeDetail::Other(json!({}).into()),
                                },
                            },
                        ],
                    },
                )
            })
            .await
            .unwrap();
    }
    (
        ForkChatService {
            registry,
            settings,
            metadata,
            ledger: store,
            ownership,
            sessions: sessions.clone(),
            clock,
            new_ownership_epoch: Some(Rc::new(|| "new-epoch".into())),
        },
        sessions,
        source,
    )
}

#[tokio::test]
async fn managed_fork_removes_a_failed_seed_before_retrying_the_same_chat_id() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut service, _, source) =
                fixture(root.path(), ForkMode::Unmaterialized, false).await;
            let ledger_root = root.path().join("managed-ledger");
            service.ledger = Rc::new(
                TranscriptLedgerStore::new_managed(
                    ledger_root.to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            seed_batch_failure_fixture(&service.ledger, &ledger_root, SOURCE, TARGET).await;

            let target = parse_chat_id(&json!(TARGET)).unwrap();
            let token = CancellationToken::new();
            let create = || {
                service.create(ForkChatInput {
                    source: &source.entry,
                    source_chat_id: &source.id,
                    target_chat_id: &target,
                    signal: TranscriptReadSignal::new(&token),
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: true,
                    },
                })
            };
            let error = create().await.err().unwrap();
            assert_seed_batch_failure(error.as_ref());
            assert!(!service.registry.has_chat(&target));
            assert!(!ledger_root.join(TARGET).exists());

            create().await.unwrap();
            assert!(service.registry.has_chat(&target));
            let key = service.ledger.capture_chat_key(TARGET).unwrap();
            let _pin = service
                .ledger
                .probe_existing_pinned(&key)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                service
                    .ledger
                    .with_pin_for_test(TARGET, |pinned| pinned.high_watermark(TARGET))
                    .await
                    .unwrap()
                    .ordinal,
                501
            );
        })
        .await;
}

#[tokio::test]
async fn fork_promotes_the_seed_and_removes_it_if_cancelled_before_registration() {
    LocalSet::new()
        .run_until(async {
            for cancelled in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let (mut service, _, source) = fixture(root.path(), ForkMode::Native, false).await;
                let ledger_root = root.path().join("managed-ledger");
                service.ledger = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        ledger_root.to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let target_id = parse_chat_id(&json!(TARGET)).unwrap();
                let target = service
                    .ledger
                    .reserve_prospective_chat(&target_id)
                    .await
                    .unwrap();
                let key = target.key().clone();
                let view = service
                    .ledger
                    .seed_current_view(
                        target.key(),
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .await
                    .unwrap();
                let database = ledger_root
                    .join(target_id.as_str())
                    .join("ledger-v4.sqlite");
                assert!(database.is_file());
                assert!(!service.registry.has_chat(&target_id));
                let signal = CancellationToken::new();
                if cancelled {
                    signal.cancel();
                }
                let result = service
                    .register_seeded_fork(
                        target.key(),
                        &view.view_id,
                        NewChatRegistryEntry {
                            id: target_id.clone(),
                            entry: source.entry,
                        },
                        TranscriptReadSignal::new(&signal),
                        None,
                        None,
                    )
                    .await;
                drop(target);
                if cancelled {
                    assert!(
                        result
                            .unwrap_err()
                            .is::<garcon_base::keyed_lock::LockAborted>()
                    );
                    assert!(!service.registry.has_chat(&target_id));
                    assert!(!database.parent().unwrap().exists());
                    assert!(service.ledger.probe_existing_pinned(&key).await.is_err());
                } else {
                    result.unwrap();
                    assert!(service.registry.has_chat(&target_id));
                    assert!(service.ledger.capture_chat_key(&target_id).unwrap() == key);
                    let pin = service.ledger.pin_installed(&key).unwrap();
                    assert_eq!(
                        service.ledger.current_view_for_pin(&key, &pin).unwrap(),
                        Some(view)
                    );
                    drop(pin);
                    service.ledger.delete_chat(&key).await.unwrap();
                }
            }
        })
        .await;
}

#[tokio::test]
async fn tlv5_preamble_04_native_forks_refuse_unproven_prefixes_and_retry_after_persistence() {
    LocalSet::new()
        .run_until(async {
            let prefix = create_preamble_prefix(&["Synthetic fork preamble"]).unwrap().unwrap();
            let wrong = create_preamble_prefix(&["Different synthetic preamble"]).unwrap().unwrap();
            let native_prompt = format!("{}Visible native prompt", prefix.prefix);
            for (name, prompts, expected_code, status, retryable) in [
                ("provider persistence lag", vec![], ErrorCode::HISTORY_LOAD_FAILED, 409, true),
                ("unmatched receipt", vec![format!("{}Visible native prompt", wrong.prefix)], ErrorCode::PREAMBLE_ENVELOPE_MISMATCH, 422, false),
                ("unsupported framing", vec!["<garcon-preambles version=\"2\">\nVisible native prompt".into()], ErrorCode::PREAMBLE_ENVELOPE_MISMATCH, 422, false),
                ("excess applications", vec![native_prompt.clone(), native_prompt.clone()], ErrorCode::PREAMBLE_ENVELOPE_MISMATCH, 422, false),
            ] {
                let root = tempfile::tempdir().unwrap();
                let (service, sessions, source) = fixture(root.path(), ForkMode::Native, true).await;
                let view = service.ledger.with_pin_for_test(SOURCE, |pinned| pinned.current_view(SOURCE)).await.unwrap().unwrap();
                let Some(ChatMessage::User(user)) = parse_chat_message(&json!({
                    "type": "user-message", "timestamp": AT, "content": "Visible source prompt",
                })).unwrap() else { panic!("expected a user input") };
                let mut input = input_detail(user, vec![], Some("source-input".into()), false);
                input.preamble_boundary = Some(PendingPreambleBoundary::NewChat {
                    ownership_epoch: "source-epoch".into(),
                });
                input.preamble_prefix_receipt = Some(prefix.receipt.clone());
                let drafts = [
                    LedgerRowData::Notice {
                        message: "Preambles applied".into(),
                        detail: LedgerNoticeDetail::Other(json!({
                            "type": "preamble-application", "preambles": [{
                                "id": "3502b645-222b-49d2-ac39-1c91f9fb1174", "title": "Synthetic rules",
                            }]
                        }).into()),
                    },
                    LedgerRowData::UserInput { detail: input },
                    LedgerRowData::RunEnded { outcome: RunOutcome::Finished, origin: RunOrigin::Provider, error: None },
                ].map(|data| LedgerRowDraft { at: AT.into(), provider_meta: None, data });
                service.ledger.with_pin_for_test(SOURCE, |pinned| pinned.append(SOURCE, &view.view_id, &drafts)).await.unwrap();
                let original = service.ledger.with_pin_for_test(SOURCE, |pinned| pinned.current_rows(SOURCE)).await.unwrap();
                let target = parse_chat_id(&json!(TARGET)).unwrap();
                let token = CancellationToken::new();
                let fork = || service.create(ForkChatInput {
                    source: &source.entry,
                    source_chat_id: &source.id,
                    target_chat_id: &target,
                    signal: TranscriptReadSignal::new(&token),
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary { allow_handoff_fork: true },
                });

                sessions.native_user_prompts.set(Some(prompts));
                let error = fork().await.err().expect("native history must fail before publication");
                let domain = as_domain_error(error.as_ref()).unwrap();
                assert_eq!((domain.code, domain.status, domain.retryable), (expected_code, status, retryable), "{name}: {error}");
                assert!(service.registry.get_chat(TARGET).is_none(), "{name}");
                assert!(service.ledger.probe_current_view_for_test(TARGET).await.unwrap().is_none(), "{name}");
                assert_eq!(service.ledger.with_pin_for_test(SOURCE, |pinned| pinned.current_rows(SOURCE)).await.unwrap(), original, "{name}");
                assert_eq!(sessions.calls.borrow().last().unwrap(), &json!({
                    "discard": "forked-session", "instance": "fork-fixture",
                }));

                sessions.native_user_prompts.set(Some(vec![native_prompt.clone()]));
                let forked = fork().await.unwrap();
                assert_eq!(forked.agent_session_id.as_deref(), Some("forked-session"), "{name}");
                let rows = service.ledger.with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET)).await.unwrap();
                let pair = rows.windows(2).find(|pair| matches!(
                    pair[0].data, LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(ref detail), .. }
                        if detail["type"] == "preamble-application"
                )).expect("the private prefix is reconstructed as an addressed notice and input");
                assert!(matches!(&pair[1].data, LedgerRowData::UserInput { detail }
                    if detail.message.content == "Visible native prompt"
                        && detail.preamble_prefix_receipt.as_ref() == Some(&prefix.receipt)));
                forked.rollback().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn tlv5_a15_a_crash_after_native_materialization_does_not_journal_an_unregistered_fork() {
    const ROOT_ENV: &str = "GARCON_TEST_FORK_CRASH_ROOT";
    LocalSet::new()
        .run_until(async {
            if let Some(root) = std::env::var_os(ROOT_ENV) {
                let (service, _, source) =
                    fixture(Path::new(&root), ForkMode::ExitBeforeRegistration, true).await;
                service.registry.flush().await.unwrap();
                let target = parse_chat_id(&json!(TARGET)).unwrap();
                let token = CancellationToken::new();
                let result = service
                    .create(ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &target,
                        signal: TranscriptReadSignal::new(&token),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary { allow_handoff_fork: false },
                    })
                    .await;
                panic!("Expected abrupt exit after materialization, got {:?}", result.err());
            }

            let root = tempfile::tempdir().unwrap();
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", concat!(
                    "fork_chat::tests::",
                    "tlv5_a15_a_crash_after_native_materialization_does_not_journal_an_unregistered_fork"
                )])
                .env(ROOT_ENV, root.path())
                .output()
                .unwrap();
            assert_eq!(
                child.status.code(),
                Some(FORK_CRASH_EXIT),
                "{}\n{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            assert!(!root.path().join("agent-ownership-journal.json").exists());
            let (reopened, _, _) = fixture(root.path(), ForkMode::Native, false).await;
            assert!(reopened.registry.get_chat(TARGET).is_none());
            assert!(reopened.ledger.probe_current_view_for_test(TARGET).await.unwrap().is_none());
            assert_eq!(
                std::fs::read_to_string(root.path().join(CRASH_ARTIFACT)).unwrap(),
                "forked-session"
            );
        })
        .await;
}

#[tokio::test]
async fn tlv5_fork_03_seeds_from_the_forked_native_session_instead_of_source_rows() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Native, true).await;
            let target = parse_chat_id(&json!(TARGET)).unwrap();
            let token = CancellationToken::new();
            let fork = service
                .create(ForkChatInput {
                    source: &source.entry,
                    source_chat_id: &source.id,
                    target_chat_id: &target,
                    signal: TranscriptReadSignal::new(&token),
                    up_to_ordinal: Some(3),
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                })
                .await
                .unwrap();
            assert_eq!(fork.agent_session_id.as_deref(), Some("forked-session"));
            assert_eq!(
                *sessions.calls.borrow(),
                [
                    json!({"fork": 3,"providerMeta":{"position":"source-position"}}),
                    json!({"readHistory":"forked-session"})
                ]
            );
            assert_eq!(
                service
                    .ledger
                    .with_pin_for_test(TARGET, |pinned| pinned.current_view(TARGET))
                    .await
                    .unwrap()
                    .unwrap()
                    .content_start_ordinal,
                2
            );
            let rows = service
                .ledger
                .with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET))
                .await
                .unwrap();
            assert_eq!(rows.len(), 3);
            assert!(rows[0].provider_meta.is_none());
            assert!(matches!(rows[1].data, LedgerRowData::Session { .. }));
            assert_eq!(
                rows[2].provider_meta.as_ref().unwrap()["position"],
                "fork-position"
            );
            let entry = service.registry.get_chat(TARGET).unwrap();
            assert_eq!(entry.lineage.unwrap().ordinal, 3);
            assert_eq!(entry.preamble_selection.revision, 0);
            assert_eq!(entry.tags, ["fixture"]);
            fork.rollback().await.unwrap();
            fork.rollback().await.unwrap();
            assert!(service.registry.get_chat(TARGET).is_none());
            assert!(
                service
                    .ledger
                    .probe_current_view_for_test(TARGET)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(sessions.calls.borrow().len(), 3);
        })
        .await;
}

#[tokio::test]
async fn tlv5_fork_01_hands_the_facet_the_uncorrelated_row_not_an_older_position() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Native, true).await;
            let watermark = service
                .ledger
                .with_pin_for_test(SOURCE, |pinned| pinned.high_watermark(SOURCE))
                .await
                .unwrap();
            let mut uncorrelated = assistant("Uncorrelated reply", "unused");
            uncorrelated.provider_meta = None;
            service
                .ledger
                .with_pin_for_test(SOURCE, |pinned| {
                    pinned.append(SOURCE, &watermark.view_id, &[uncorrelated])
                })
                .await
                .unwrap();
            service
                .create(ForkChatInput {
                    source: &source.entry,
                    source_chat_id: &source.id,
                    target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                    signal: TranscriptReadSignal::new(&CancellationToken::new()),
                    up_to_ordinal: Some(4),
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                })
                .await
                .unwrap();
            assert_eq!(
                sessions.calls.borrow()[0],
                json!({ "fork": 4, "providerMeta": null })
            );
        })
        .await;
}

#[tokio::test]
async fn tlv5_adopt_08_discards_a_native_fork_when_its_selected_history_cannot_be_read() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) =
                fixture(root.path(), ForkMode::MissingHistory, true).await;
            let result = service
                .create(ForkChatInput {
                    source: &source.entry,
                    source_chat_id: &source.id,
                    target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                    signal: TranscriptReadSignal::new(&CancellationToken::new()),
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: true,
                    },
                })
                .await;
            let Err(error) = result else {
                panic!("native read failure did not abort the fork");
            };
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::HISTORY_LOAD_FAILED
            );
            assert_eq!(
                sessions.calls.borrow().last().unwrap(),
                &json!({"discard":"forked-session","instance":"fork-fixture"})
            );
            assert!(service.registry.get_chat(TARGET).is_none());
            assert!(
                service
                    .ledger
                    .probe_current_view_for_test(TARGET)
                    .await
                    .unwrap()
                    .is_none()
            );
        })
        .await;
}

async fn stored_target(store: &Rc<TranscriptLedgerStore>) -> String {
    let _pin = store.pin_chat_for_test(TARGET).await.unwrap();
    let view = store.current_view(TARGET).unwrap();
    let watermark = store.high_watermark(TARGET).unwrap();
    store
        .with_stored_rows_through(
            TARGET,
            &watermark,
            |rows| async move {
                Ok(serde_json::to_string(&json!({ "view": view, "rows": rows })).unwrap())
            },
            None,
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn tlv5_fork_05_builds_the_target_ledger_before_registration_and_matches_bun_in_both_directions()
 {
    LocalSet::new()
        .run_until(async {
            for (expected, mode, consent) in [
                (
                    include_str!("../../tests/fixtures/fork-native.json"),
                    ForkMode::Native,
                    false,
                ),
                (
                    include_str!("../../tests/fixtures/fork-handoff.json"),
                    ForkMode::Unmaterialized,
                    true,
                ),
            ] {
                let expected = expected.trim_end();
                let root = tempfile::tempdir().unwrap();
                let (service, _, source) = fixture(root.path(), mode, true).await;
                let target = parse_chat_id(&json!(TARGET)).unwrap();
                let store = service.ledger.clone();
                let published = Rc::new(Cell::new(false));
                let seen = published.clone();
                let _subscription = service.registry.subscribe(Rc::new(move |event| {
                    if matches!(event, RegistryEvent::ChatAdded(chat) if chat.as_str() == TARGET) {
                        assert!(store.existing_current_view(TARGET)?.is_some());
                        seen.set(true);
                    }
                    Ok(())
                }));
                let occupied = parse_chat_id(&json!("1795810498301002")).unwrap();
                service
                    .registry
                    .add_chat(NewChatRegistryEntry::new(
                        occupied.clone(),
                        "test".into(),
                        "model".into(),
                        "/fixture".into(),
                        ChatPreambleSelection {
                            revision: 0,
                            ordered_preamble_ids: vec![],
                        },
                    ))
                    .unwrap();
                service
                    .settings
                    .set_session_name(&occupied, "New Session (1)")
                    .await
                    .unwrap();
                let token = CancellationToken::new();
                service
                    .create(ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &target,
                        signal: TranscriptReadSignal::new(&token),
                        up_to_ordinal: Some(3),
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: consent,
                        },
                    })
                    .await
                    .unwrap();
                assert!(published.get());
                assert_eq!(
                    service.settings.chat_name(TARGET).as_deref(),
                    Some("New Session (2)")
                );
                assert_eq!(stored_target(&service.ledger).await, expected);
                service.registry.flush().await.unwrap();
                service.ledger.close_for_test().await.unwrap();
                drop(service);

                let (reopened, _, _) = fixture(root.path(), mode, false).await;
                assert!(reopened.registry.get_chat(TARGET).is_some());
                assert_eq!(stored_target(&reopened.ledger).await, expected);
            }
        })
        .await;
}

#[tokio::test]
async fn deferred_prompted_forks_preserve_the_current_binding_boundary_without_native_preflight() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Deferred, true).await;
            let prefix = create_preamble_prefix(&["Synthetic deferred preamble"])
                .unwrap()
                .unwrap();
            let Some(ChatMessage::User(user)) = parse_chat_message(&json!({
                "type":"user-message", "timestamp":AT, "content":"Visible source prompt"
            }))
            .unwrap() else {
                panic!("expected a user message")
            };
            let mut input = input_detail(user, vec![], Some("deferred-source-input".into()), false);
            input.preamble_boundary = Some(PendingPreambleBoundary::NewChat {
                ownership_epoch: source.entry.agent_ownership_epoch.clone(),
            });
            input.preamble_prefix_receipt = Some(prefix.receipt.clone());
            service
                .ledger
                .with_pin_for_test(SOURCE, |pinned| {
                    pinned.append(
                        SOURCE,
                        &transcript_view_id("source-view").unwrap(),
                        &[
                            LedgerRowDraft {
                                at: AT.into(),
                                provider_meta: None,
                                data: LedgerRowData::Notice {
                                    message: "Preambles applied".into(),
                                    detail: LedgerNoticeDetail::Other(
                                        json!({"type":"preamble-application","preambles":[{
                                            "id":"3502b645-222b-49d2-ac39-1c91f9fb1174",
                                            "title":"Synthetic deferred rules",
                                        }]})
                                        .into(),
                                    ),
                                },
                            },
                            LedgerRowDraft {
                                at: AT.into(),
                                provider_meta: None,
                                data: LedgerRowData::UserInput { detail: input },
                            },
                        ],
                    )
                })
                .await
                .unwrap();
            let forked = service
                .create_checked(
                    ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                        signal: TranscriptReadSignal::new(&CancellationToken::new()),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: false,
                        },
                    },
                    None,
                    None,
                    None,
                    true,
                )
                .await
                .unwrap();
            assert_eq!(
                *sessions.calls.borrow(),
                [json!({"fork":null,"providerMeta":null,"prompted":true,"promptedTipMeta":null})]
            );
            assert!(forked.agent_session_id.is_none());
            assert!(forked.native_cleanup.is_none());
            let child = service.registry.get_chat(TARGET).unwrap();
            assert!(child.agent_session_id.is_none());
            assert!(child.native_session.is_none());
            let view = service
                .ledger
                .with_pin_for_test(TARGET, |pinned| pinned.current_view(TARGET))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(view.content_start_ordinal, 2);
            let rows = service
                .ledger
                .with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET))
                .await
                .unwrap();
            assert_eq!(rows.len(), 4);
            assert_eq!(
                rows[1].provider_meta.as_ref().unwrap()["position"],
                "source-position"
            );
            assert!(
                !rows
                    .iter()
                    .any(|row| matches!(row.data, LedgerRowData::Session { .. }))
            );
            assert!(matches!(
                &rows[3].data,
                LedgerRowData::UserInput { detail }
                    if detail.preamble_prefix_receipt.as_ref() == Some(&prefix.receipt)
                        && detail.preamble_boundary.is_some()
            ));
            let plan = forked.deferred_native_fork.clone().unwrap();
            assert_eq!(
                plan.fork().as_value(),
                &json!({"source":"source-session","whole":true})
            );
            plan.check_admission().await.unwrap();
            let source_key = service.ledger.capture_chat_key(SOURCE).unwrap();
            service.ledger.evict_if_idle(&source_key).await.unwrap();
            assert!(service.ledger.high_watermark(SOURCE).is_err());
            plan.check_runtime().unwrap();
            plan.check_admission().await.unwrap();
            service
                .ledger
                .with_pin_for_test(SOURCE, |pinned| {
                    pinned.append(
                        SOURCE,
                        &transcript_view_id("source-view").unwrap(),
                        &[assistant("Later source output", "later-position")],
                    )
                })
                .await
                .unwrap();
            assert_eq!(
                as_domain_error(plan.check_admission().await.unwrap_err().as_ref())
                    .unwrap()
                    .code,
                ErrorCode::STALE_TRANSCRIPT_VIEW
            );
            plan.check_runtime().unwrap();
            service
                .registry
                .update_chat(
                    SOURCE,
                    garcon_chats::store::ChatRegistryPatch {
                        model: Some("post-admission-model".into()),
                        permission_mode: Some(
                            garcon_contract::chat_modes::PermissionMode::AcceptEdits,
                        ),
                        thinking_mode: Some(garcon_contract::chat_modes::ThinkingMode::High),
                        ..Default::default()
                    },
                )
                .unwrap();
            plan.check_runtime().unwrap();
            service
                .registry
                .update_chat(
                    SOURCE,
                    garcon_chats::store::ChatRegistryPatch {
                        agent_session_id: Some(Some("replacement-session".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(
                as_domain_error(plan.check_runtime().unwrap_err().as_ref())
                    .unwrap()
                    .code,
                ErrorCode::STALE_TRANSCRIPT_VIEW
            );
            forked.rollback().await.unwrap();
            assert_eq!(sessions.calls.borrow().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn deferred_source_affinity_uses_the_raw_stored_thinking_mode() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, _, source) = fixture(root.path(), ForkMode::Deferred, true).await;
            service
                .registry
                .update_chat(
                    SOURCE,
                    garcon_chats::store::ChatRegistryPatch {
                        thinking_mode: Some(garcon_contract::chat_modes::ThinkingMode::Persistent),
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut normalized = source.entry.clone();
            normalized.thinking_mode = garcon_contract::chat_modes::ThinkingMode::None;
            let forked = service
                .create_checked(
                    ForkChatInput {
                        source: &normalized,
                        source_chat_id: &source.id,
                        target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                        signal: TranscriptReadSignal::new(&CancellationToken::new()),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: false,
                        },
                    },
                    None,
                    None,
                    None,
                    true,
                )
                .await
                .unwrap();
            forked
                .deferred_native_fork
                .as_ref()
                .unwrap()
                .check_admission()
                .await
                .unwrap();
            forked.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn deferred_whole_captures_assistant_tip_and_preserves_it_for_a_nested_point_fork() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Deferred, true).await;
            let forked = service
                .create_checked(
                    ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                        signal: TranscriptReadSignal::new(&CancellationToken::new()),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: false,
                        },
                    },
                    None,
                    None,
                    None,
                    true,
                )
                .await
                .unwrap();
            assert_eq!(
                *sessions.calls.borrow(),
                [json!({
                    "fork":null,
                    "providerMeta":null,
                    "prompted":true,
                    "promptedTipMeta":{"position":"source-position"},
                })]
            );
            let rows = service
                .ledger
                .with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET))
                .await
                .unwrap();
            assert_eq!(
                rows[1].provider_meta.as_ref().unwrap()["position"],
                "source-position"
            );
            service
                .registry
                .update_chat(
                    TARGET,
                    garcon_chats::store::ChatRegistryPatch {
                        agent_session_id: Some(Some("child-session".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let child = service.registry.get_chat(TARGET).unwrap();
            let nested_sessions = Rc::new(Sessions {
                mode: ForkMode::Native,
                crash_artifact: None,
                native_user_prompts: Cell::default(),
                calls: RefCell::default(),
            });
            let nested_service = ForkChatService {
                registry: service.registry.clone(),
                settings: service.settings.clone(),
                metadata: service.metadata.clone(),
                ledger: service.ledger.clone(),
                ownership: service.ownership.clone(),
                sessions: nested_sessions.clone(),
                clock: service.clock.clone(),
                new_ownership_epoch: service.new_ownership_epoch.clone(),
            };
            let nested = nested_service
                .create(ForkChatInput {
                    source: &child,
                    source_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                    target_chat_id: &parse_chat_id(&json!("1795810498301002")).unwrap(),
                    signal: TranscriptReadSignal::new(&CancellationToken::new()),
                    up_to_ordinal: Some(2),
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                })
                .await
                .unwrap();
            assert_eq!(
                nested_sessions.calls.borrow()[0],
                json!({"fork":2,"providerMeta":{"position":"source-position"}})
            );
            nested.rollback().await.unwrap();
            forked.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn checkpoint_before_compaction_keeps_the_deferred_plan() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Deferred, true).await;
            service
                .ledger
                .with_pin_for_test(SOURCE, |pinned| {
                    pinned.append(
                        SOURCE,
                        &transcript_view_id("source-view").unwrap(),
                        &[compaction()],
                    )
                })
                .await
                .unwrap();
            let forked = service
                .create_checked(
                    ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                        signal: TranscriptReadSignal::new(&CancellationToken::new()),
                        up_to_ordinal: Some(2),
                        fidelity: ForkFidelity::RequiredNativePoint {
                            transcript_view_id: "source-view".into(),
                            anchor_ordinal: 2,
                        },
                    },
                    None,
                    None,
                    None,
                    true,
                )
                .await
                .unwrap();
            assert!(forked.deferred_native_fork.is_some());
            assert_eq!(sessions.calls.borrow()[0]["prompted"], true);
            forked.rollback().await.unwrap();
        })
        .await;
}

async fn materialized_prompted_fork(
    service: &ForkChatService,
    sessions: &Sessions,
    source: &NewChatRegistryEntry,
    row: LedgerRowDraft,
) -> (ForkedChat, Vec<LedgerRow>) {
    service
        .ledger
        .with_pin_for_test(SOURCE, |pinned| {
            pinned.append(SOURCE, &transcript_view_id("source-view").unwrap(), &[row])
        })
        .await
        .unwrap();
    let forked = service
        .create_checked(
            ForkChatInput {
                source: &source.entry,
                source_chat_id: &source.id,
                target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                signal: TranscriptReadSignal::new(&CancellationToken::new()),
                up_to_ordinal: None,
                fidelity: ForkFidelity::Ordinary {
                    allow_handoff_fork: false,
                },
            },
            None,
            None,
            None,
            true,
        )
        .await
        .unwrap();
    assert!(forked.deferred_native_fork.is_none());
    assert_eq!(forked.agent_session_id.as_deref(), Some("forked-session"));
    assert_eq!(sessions.calls.borrow()[0]["prompted"], false);
    assert_eq!(sessions.calls.borrow()[1]["readHistory"], "forked-session");
    let rows = service
        .ledger
        .with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET))
        .await
        .unwrap();
    (forked, rows)
}

#[tokio::test]
async fn prompted_fork_materializes_retained_steer_receipts() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Compacted, true).await;
            sessions.native_user_prompts.set(Some(vec![]));
            let prefix = create_preamble_prefix(&["Synthetic steer"]).unwrap().unwrap();
            let metadata = json!({"garconPreambleHistory": [{
                "receipt": prefix.receipt,
                "boundary": PendingPreambleBoundary::NewChat { ownership_epoch: "source-epoch".into() },
                "preambles": [{"id": "3502b645-222b-49d2-ac39-1c91f9fb1174", "title": "Synthetic rules"}],
                "requiresNativeOccurrence": false
            }]});
            let session = LedgerRowDraft {
                at: AT.into(),
                provider_meta: Some(metadata.into()),
                data: LedgerRowData::Session { detail: AgentEstablishedSession {
                    agent_session_id: "source-session".into(),
                    native_session: None,
                    native_seed_receipt: None,
                }},
            };
            let (forked, rows) = materialized_prompted_fork(&service, &sessions, &source, session).await;
            let mut evidence = PreambleHistoryCollector::default();
            for row in &rows {
                if matches!(&row.data, LedgerRowData::Session { detail } if detail.agent_session_id == "forked-session") {
                    evidence.add_row(row).unwrap();
                }
            }
            let retained = evidence.finish().unwrap();
            assert_eq!(retained.len(), 1);
            assert_eq!(retained[0].receipt, prefix.receipt);
            assert!(!retained[0].requires_native_occurrence);
            forked.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn active_compaction_uses_the_materialized_fork_and_preserves_nested_history() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Compacted, true).await;
            let (forked, rows) =
                materialized_prompted_fork(&service, &sessions, &source, compaction()).await;
            assert!(rows.iter().any(|row| matches!(
                &row.data,
                LedgerRowData::ProviderRow {
                    message: ChatMessage::Compaction(_)
                }
            )));
            let child = service.registry.get_chat(TARGET).unwrap();
            let nested = service
                .create(ForkChatInput {
                    source: &child,
                    source_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                    target_chat_id: &parse_chat_id(&json!("1795810498301002")).unwrap(),
                    signal: TranscriptReadSignal::new(&CancellationToken::new()),
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                })
                .await
                .unwrap();
            let nested_rows = service
                .ledger
                .with_pin_for_test("1795810498301002", |pinned| {
                    pinned.current_rows("1795810498301002")
                })
                .await
                .unwrap();
            assert!(nested_rows.iter().any(|row| matches!(
                &row.data,
                LedgerRowData::ProviderRow {
                    message: ChatMessage::Assistant(message)
                } if message.content == "Earlier binding"
            )));
            assert!(nested_rows.iter().any(|row| matches!(
                &row.data,
                LedgerRowData::ProviderRow {
                    message: ChatMessage::Compaction(_)
                }
            )));
            nested.rollback().await.unwrap();
            forked.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn deferred_projection_remaps_script_pairs_after_the_frozen_prefix() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            const SOURCE_VIEW: &str = "41a9eae5-d032-4acd-97d9-411408afc8ae";
            const TARGET_VIEW: &str = "52b9eae5-d032-4acd-97d9-411408afc8ae";
            let (service, _, source) = fixture_with_view_ids(
                root.path(),
                ForkMode::Deferred,
                true,
                SOURCE_VIEW,
                TARGET_VIEW,
            )
            .await;
            let invocation = "11111111-1111-4111-8111-111111111111";
            let details = [
                json!({
                    "type":"script-request",
                    "invocationId":invocation,
                    "source":{"code":"return 1"},
                    "kind":"ordinary",
                }),
                json!({
                    "type":"script-outcome",
                    "invocationId":invocation,
                    "requestViewId":SOURCE_VIEW,
                    "requestOrdinal":4,
                    "status":"ok",
                    "returnKind":"none",
                    "effectCount":0,
                }),
            ];
            assert!(matches!(
                garcon_contract::script_result::ScriptRequestStored::parse_detail_value(
                    &details[0]
                ),
                Some(garcon_contract::script_result::ScriptRequestStored::Current { .. })
            ));
            let outcome = garcon_contract::script_result::ScriptOutcomeStored::parse_detail_value(
                &details[1],
            )
            .unwrap();
            assert_eq!(
                outcome.status,
                garcon_contract::script_result::ScriptResultStatus::Ok
            );
            assert_eq!(
                outcome.return_kind,
                garcon_contract::script_result::ScriptReturnKind::NoValue
            );
            assert_eq!(outcome.request_view_id, SOURCE_VIEW);
            assert_eq!(outcome.request_ordinal, 4);
            let notices = details.map(|detail| LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: "Script".into(),
                    detail: LedgerNoticeDetail::Other(detail.into()),
                },
            });
            service
                .ledger
                .with_pin_for_test(SOURCE, |pinned| {
                    pinned.append(SOURCE, &transcript_view_id(SOURCE_VIEW).unwrap(), &notices)
                })
                .await
                .unwrap();
            let forked = service
                .create_checked(
                    ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                        signal: TranscriptReadSignal::new(&CancellationToken::new()),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: false,
                        },
                    },
                    None,
                    None,
                    None,
                    true,
                )
                .await
                .unwrap();
            let view = service
                .ledger
                .with_pin_for_test(TARGET, |pinned| pinned.current_view(TARGET))
                .await
                .unwrap()
                .unwrap();
            let rows = service
                .ledger
                .with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET))
                .await
                .unwrap();
            assert_eq!(view.view_id.as_str(), TARGET_VIEW);
            assert_eq!(view.content_start_ordinal, 2);
            let LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } = &rows[3].data
            else {
                panic!("expected script outcome")
            };
            let detail = detail.as_value();
            assert_eq!(detail["requestViewId"], view.view_id.as_str());
            assert_eq!(detail["requestOrdinal"].as_f64(), Some(3.0));
            assert_eq!(detail["invocationId"], invocation);
            let remapped =
                garcon_contract::script_result::ScriptOutcomeStored::parse_detail_value(detail)
                    .unwrap();
            assert_eq!(remapped.request_view_id, TARGET_VIEW);
            assert_eq!(remapped.request_ordinal, 3);
            forked.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn deferred_plans_require_a_prompt_and_exact_points_allow_later_source_rows() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, sessions, source) = fixture(root.path(), ForkMode::Deferred, true).await;
            let error = service
                .create(ForkChatInput {
                    source: &source.entry,
                    source_chat_id: &source.id,
                    target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                    signal: TranscriptReadSignal::new(&CancellationToken::new()),
                    up_to_ordinal: None,
                    fidelity: ForkFidelity::Ordinary {
                        allow_handoff_fork: false,
                    },
                })
                .await
                .err()
                .unwrap();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::OPERATION_UNSUPPORTED
            );
            assert!(!service.registry.has_chat(TARGET));
            assert_eq!(
                *sessions.calls.borrow(),
                [json!({"fork":null,"providerMeta":null,"prompted":false,"promptedTipMeta":null})]
            );

            let forked = service
                .create_checked(
                    ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &parse_chat_id(&json!(TARGET)).unwrap(),
                        signal: TranscriptReadSignal::new(&CancellationToken::new()),
                        up_to_ordinal: Some(3),
                        fidelity: ForkFidelity::RequiredNativePoint {
                            transcript_view_id: "source-view".into(),
                            anchor_ordinal: 2,
                        },
                    },
                    None,
                    None,
                    None,
                    true,
                )
                .await
                .unwrap();
            service
                .ledger
                .with_pin_for_test(SOURCE, |pinned| {
                    pinned.append(
                        SOURCE,
                        &transcript_view_id("source-view").unwrap(),
                        &[assistant("Later source output", "later-position")],
                    )
                })
                .await
                .unwrap();
            forked
                .deferred_native_fork
                .as_ref()
                .unwrap()
                .check_admission()
                .await
                .unwrap();
            forked.rollback().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_fork_02_and_04_require_handoff_fork_consent_and_discard_on_cancellation() {
    LocalSet::new()
        .run_until(async {
            for (mode, consent) in [
                (ForkMode::Unmaterialized, false),
                (ForkMode::Unmaterialized, true),
                (ForkMode::CancelAfterFork, false),
            ] {
                let root = tempfile::tempdir().unwrap();
                let (service, sessions, source) = fixture(root.path(), mode, true).await;
                let target = parse_chat_id(&json!(TARGET)).unwrap();
                let token = CancellationToken::new();
                let result = service
                    .create(ForkChatInput {
                        source: &source.entry,
                        source_chat_id: &source.id,
                        target_chat_id: &target,
                        signal: TranscriptReadSignal::new(&token),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: consent,
                        },
                    })
                    .await;
                match (mode, consent, result) {
                    (ForkMode::Unmaterialized, false, Err(error)) => {
                        assert_eq!(
                            as_domain_error(error.as_ref()).unwrap().code,
                            ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED
                        );
                        assert!(service.registry.get_chat(TARGET).is_none());
                    }
                    (ForkMode::Unmaterialized, true, Ok(fork)) => {
                        assert!(fork.agent_session_id.is_none());
                        let child = service.registry.get_chat(TARGET).unwrap();
                        assert!(child.agent_session_id.is_none());
                        assert!(child.native_session.is_none());
                        assert!(child.native_seed_receipt.is_none());
                        assert_eq!(
                            *sessions.calls.borrow(),
                            [json!({"fork":null,"providerMeta":null})]
                        );
                        assert_eq!(
                            service
                                .ledger
                                .with_pin_for_test(TARGET, |pinned| pinned.high_watermark(TARGET))
                                .await
                                .unwrap()
                                .ordinal,
                            2
                        );
                    }
                    (ForkMode::CancelAfterFork, false, Err(error)) => {
                        assert!(error.is::<garcon_base::keyed_lock::LockAborted>());
                        assert_eq!(
                            sessions.calls.borrow().last().unwrap(),
                            &json!({"discard":"forked-session","instance":"fork-fixture"})
                        );
                        assert!(service.registry.get_chat(TARGET).is_none());
                    }
                    _ => panic!("unexpected fork outcome"),
                }
            }
        })
        .await;
}
