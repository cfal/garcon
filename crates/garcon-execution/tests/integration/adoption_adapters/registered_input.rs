use std::cell::RefCell;

use futures::future::LocalBoxFuture;
use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    chat_message_coercion::{ChatContentMode, ChatMessageMetadata},
    chat_modes::PermissionMode,
    chat_types::UserMessage,
    input_format::InputFormat,
    preambles::{
        ChatPreambleSelection, PendingPreambleBoundary, Preamble, PreambleDefinition,
        PreambleScope, PreambleTagFilter, PreambleTagMatchMode,
    },
};
use garcon_execution::{
    accepted_input_transcript::{AcceptedInputTranscriptPort, IdentifiedUserInput},
    registered_input::{InputPreambleSelection, RegisteredInputTranscript},
    types::{ExecutionOperationResult, UserInputAdmissionOptions, UserInputCommandType},
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    diagnostics::error_metadata, domain_error::as_domain_error, services::AgentLiteralExecution,
};
use garcon_ledger::{
    contracts::{LedgerRowData, TranscriptView, transcript_view_id},
    service::TranscriptLedgerService,
    store::{InitializeViewInput, LedgerPin, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};

use super::{
    AgentDirectory, AgentRegistry, AgentRegistryOptions, AgentRuntimeRouterOptions, CaseError,
    ChatRegistry, ChatRegistryPatch, DetachedFailures, IdleFacets, LocalSet, NewChatRegistryEntry,
    Opaque, Rc, SourceDirectory, Value, create_logger, fixture_integration, json, parse_chat_id,
    replay, text,
};

const CHAT: &str = "1783725900000200";
const AT: &str = "2026-08-15T00:00:00.000Z";
const PREAMBLE: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";
const ID: &str = "synthetic-input";
type Effects = Rc<RefCell<Vec<&'static str>>>;

mod preamble_cases;
mod selection_durability;

struct Adoption(Rc<TranscriptLedgerStore>, Effects);

impl TranscriptViewAdoption for Adoption {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        Box::pin(async {
            self.1.borrow_mut().push("adopt");
            let pin = self
                .0
                .probe_existing_pinned(key)
                .await?
                .expect("test ledger");
            Ok(self.0.current_view_for_pin(key, &pin)?.expect("test view"))
        })
    }
}

struct Preambles(Effects);

impl InputPreambleSelection for Preambles {
    fn resolve(&self, session: &ChatRegistryEntry) -> Vec<Preamble> {
        self.0.borrow_mut().push("preambles");
        assert_eq!(session.preamble_selection.ordered_preamble_ids, [PREAMBLE]);
        vec![Preamble {
            id: PREAMBLE.into(),
            built_in: false,
            definition: PreambleDefinition {
                text_error: None,
                script: None,
                enabled: false,
                title: "Synthetic preamble".into(),
                snippet_short_name: None,
                default_arguments: None,
                content: "synthetic body".into(),
                scope: PreambleScope::Global,
                agent_ids: vec![],
                tag_filter: PreambleTagFilter {
                    mode: PreambleTagMatchMode::Any,
                    tags: vec![],
                },
            },
            created_at: AT.into(),
            updated_at: AT.into(),
        }]
    }

    fn assert_composition(
        &self,
        chat: &str,
        eligible: &[Preamble],
    ) -> ExecutionOperationResult<()> {
        assert_eq!(chat, CHAT);
        assert_eq!(eligible[0].id, PREAMBLE);
        Ok(())
    }
}

fn boundary() -> PendingPreambleBoundary {
    PendingPreambleBoundary::NewChat {
        ownership_epoch: "epoch-a".into(),
    }
}

async fn fixture(
    scenario: &str,
    preambles: Option<Rc<dyn InputPreambleSelection>>,
) -> (
    tempfile::TempDir,
    RegisteredInputTranscript,
    Effects,
    LedgerPin,
) {
    fixture_with_registry(scenario, preambles, Default::default()).await
}

async fn fixture_with_registry(
    scenario: &str,
    preambles: Option<Rc<dyn InputPreambleSelection>>,
    registry_options: garcon_chats::store::ChatRegistryOptions,
) -> (
    tempfile::TempDir,
    RegisteredInputTranscript,
    Effects,
    LedgerPin,
) {
    let root = tempfile::tempdir().unwrap();
    let chats = ChatRegistry::open_with_options(root.path(), registry_options)
        .await
        .unwrap();
    let ledger_root = root.path().join("ledger");
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(ledger_root.to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let service = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        Default::default(),
    ));
    let mut chat = NewChatRegistryEntry::new(
        parse_chat_id(&json!(CHAT)).unwrap(),
        "test".into(),
        "notes".into(),
        "/project".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![PREAMBLE.into()],
        },
    );
    chat.entry.agent_ownership_epoch = "epoch-a".into();
    chat.entry.pending_preamble_boundary =
        matches!(scenario, "boundary" | "slash" | "repair" | "literal").then(boundary);
    chats.add_chat(chat).unwrap();
    let pin = store.pin_chat_for_test(CHAT).await.unwrap();
    if scenario != "missing-view" {
        store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: Some(transcript_view_id("synthetic-view").unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
    }
    let mut integration = fixture_integration(None, None);
    if scenario == "literal" {
        Rc::get_mut(&mut integration).unwrap().literal_execution = Some(AgentLiteralExecution {
            selection_label: "Mode".into(),
            input_format_by_model: Opaque::from_value(json!({"notes-markdown":"markdown"})),
            command_models: Vec::new(),
        });
    }
    let directory = Rc::new(AgentDirectory::new(Rc::new(SourceDirectory {
        integration: Some(integration),
        effects: Default::default(),
    })));
    let effects = Effects::default();
    let logger = Rc::new(create_logger("test"));
    let pending = scenario == "ownership";
    let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
        runtime: AgentRuntimeRouterOptions {
            registry: Rc::new(IdleFacets),
            directory: directory.clone(),
            ledger: Rc::new(IdleFacets),
            detached_failures: Rc::new(DetachedFailures::new(logger.clone())),
        },
        directory: directory.clone(),
        get_carry_over_revision: Rc::new(|_| String::new()),
        ownership_transfer_pending: Rc::new(move |_| pending),
        logger,
    }));
    let adapter = RegisteredInputTranscript {
        chats: chats.clone(),
        directory,
        registry,
        ownership_pending: Rc::new(move |_| pending),
        service: service.clone(),
        store: store.clone(),
        adoption: Rc::new(Adoption(store.clone(), effects.clone())),
        preambles: preambles.unwrap_or_else(|| Rc::new(Preambles(effects.clone()))),
        selection_admission_lock: Rc::default(),
    };
    (root, adapter, effects, pin)
}

async fn trace(scenario: &str) -> Value {
    let (_root, adapter, effects, pin) = fixture(scenario, None).await;
    let (chats, store, service) = (&adapter.chats, &adapter.store, &adapter.service);
    if matches!(scenario, "direct-refresh" | "queued-refresh") {
        adapter
            .registry
            .settings_recovery()
            .require_permission_refresh(
                CHAT,
                chats,
                &chats.get_chat(CHAT).unwrap(),
                PermissionMode::BypassPermissions,
            );
    }
    let options = UserInputAdmissionOptions {
        client_request_id: Some("synthetic-request".into()),
        client_message_id: Some(ID.into()),
        turn_id: (scenario != "missing-turn").then(|| "synthetic-turn".into()),
        command_type: Some(match scenario {
            "compact" => UserInputCommandType::AgentCompact,
            "steer" => UserInputCommandType::Steer,
            _ => UserInputCommandType::AgentRun,
        }),
        model: (scenario == "literal").then(|| "notes-markdown".into()),
        transcript_view_id: (scenario == "stale").then(|| "other-view".into()),
        ..Default::default()
    };
    let identified = || IdentifiedUserInput {
        client_request_id: "synthetic-request",
        options: &options,
    };
    let message = UserMessage {
        content: if scenario == "slash" {
            " /help".into()
        } else {
            "synthetic input".into()
        },
        timestamp: AT.into(),
        images: None,
        presentation: None,
        metadata: matches!(scenario, "literal" | "forged").then(|| {
            let mut metadata = ChatMessageMetadata::default();
            metadata.content_mode = Some(ChatContentMode::Literal);
            metadata.content_format = Some(InputFormat::Plain);
            metadata
        }),
    };
    let mut results = Vec::new();
    let result: ExecutionOperationResult<()> = async {
        let result = if matches!(scenario, "boundary" | "ownership" | "direct-refresh") {
            adapter
                .admit_input(CHAT, message.clone(), identified())
                .await?
        } else {
            adapter.admit_queued_input(CHAT, message.clone(), identified())?
        };
        results.push(result.inserted);
        if scenario == "repair" {
            chats
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        pending_preamble_boundary: Some(Some(boundary())),
                        ..Default::default()
                    },
                )
                .unwrap();
            results.push(
                adapter
                    .admit_queued_input(CHAT, message.clone(), identified())?
                    .inserted,
            );
        }
        if scenario == "conflict" {
            adapter.admit_queued_input(
                CHAT,
                UserMessage {
                    content: "different input".into(),
                    ..message
                },
                identified(),
            )?;
        }
        if scenario == "discard" {
            adapter.discard_prepared_input(CHAT, Some(ID))?;
        }
        Ok(())
    }
    .await;
    let error = result.err().map(|error| json!({"name":error_metadata(error.as_ref()).name,
        "message":error.to_string(), "code":as_domain_error(error.as_ref()).map(|error| error.code.as_str())}));
    let rows = match store.probe_current_view_for_test(CHAT).await.unwrap() {
        Some(_) => store
            .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
            .await
            .unwrap(),
        None => Vec::new(),
    };
    let metadata = rows.iter().find_map(|row| match &row.data {
        LedgerRowData::UserInput { detail } => detail.message.metadata.as_ref(),
        _ => None,
    });
    let prepared = service.take_prepared_input(CHAT, Some(ID));
    let result = json!({"results":results,"error":error,"effects":&*effects.borrow(),
        "kinds":rows.iter().map(|row| row.data.kind()).collect::<Vec<_>>(),
        "pending":chats.get_chat(CHAT).unwrap().pending_preamble_boundary,
        "mode":metadata.and_then(|meta| meta.content_mode),"format":metadata.and_then(|meta| meta.content_format),
        "prepared":prepared.as_ref().map(|input| &input.provider_prefix)});
    drop(pin);
    service.drain_managed_for_shutdown().await.unwrap();
    chats.flush().await.unwrap();
    result
}

#[tokio::test]
async fn unresolved_settings_block_direct_and_queued_input_before_the_transcript_changes() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["direct-refresh", "queued-refresh"] {
                let result = trace(scenario).await;
                assert_eq!(
                    result["error"]["code"], "SESSION_BUSY",
                    "{scenario}: {result}"
                );
                assert_eq!(result["kinds"], json!([]));
                assert!(result["prepared"].is_null());
            }
        })
        .await;
}

#[tokio::test]
async fn managed_queued_input_returns_only_the_inserted_submission_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (root, mut adapter, _, _) = fixture("missing-view", None).await;
            let path = root.path().join("managed-ledger");
            adapter.store = Rc::new(
                TranscriptLedgerStore::new_managed(path.to_str().unwrap(), Default::default())
                    .unwrap(),
            );
            adapter.service = Rc::new(TranscriptLedgerService::new(
                adapter.store.clone(),
                Default::default(),
            ));
            let key = adapter.store.register_chat_key(CHAT).unwrap();
            let pin = adapter.store.ensure_open_pinned(&key).await.unwrap();
            let view = transcript_view_id("committed-view").unwrap();
            adapter
                .store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(view.clone()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            let options = UserInputAdmissionOptions {
                client_request_id: Some("synthetic-request".into()),
                client_message_id: Some(ID.into()),
                turn_id: Some("synthetic-turn".into()),
                ..Default::default()
            };
            let admit = || {
                adapter.admit_queued_input_with_view(
                    CHAT,
                    UserMessage {
                        content: "Synthetic queued input".into(),
                        timestamp: AT.into(),
                        images: None,
                        presentation: None,
                        metadata: None,
                    },
                    IdentifiedUserInput {
                        client_request_id: "synthetic-request",
                        options: &options,
                    },
                )
            };

            let first = admit().unwrap();
            assert!(first.inserted);
            assert_eq!(first.view, Some(view));
            let duplicate = admit().unwrap();
            assert!(!duplicate.inserted);
            assert!(duplicate.view.is_none());
            assert_eq!(adapter.store.high_watermark(CHAT).unwrap().ordinal, 1);
            drop(pin);
        })
        .await;
}

#[test]
fn registered_input_matches_bun() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/registered-input"),
        |function, args| {
            if function != "registeredInputTrace" {
                return Err(CaseError::unhandled(function));
            }
            let scenario = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            Ok(local.block_on(&runtime, trace(scenario)))
        },
    );
}
