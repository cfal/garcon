use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::{chat_command_contracts::StartChatCommandRequest, strict_json::decode};
use garcon_ledger::contracts::transcript_view_id;

use super::*;

#[test]
fn a_missing_settings_envelope_is_absent_from_replay_intent() {
    let input: ChatStartInput = decode::<StartChatCommandRequest>(&json!({
        "origin": "interactive",
        "chatId": "1783725900000000",
        "agentId": "synthetic",
        "projectPath": "/project",
        "model": "synthetic-model",
        "agentSettings": { "ownerId": "synthetic", "schemaVersion": 1, "values": {} },
        "clientRequestId": "request",
        "clientMessageId": "message",
        "command": "synthetic prompt",
    }))
    .unwrap()
    .into();
    let omitted = ChatStartInput {
        origin: ChatStartOrigin::Scheduled,
        agent_settings: None,
        ..input
    };
    let payload = start_payload(&omitted, "local", None, None, None);
    assert!(
        !payload
            .as_value()
            .as_object()
            .unwrap()
            .contains_key("agentSettings")
    );
}

#[tokio::test]
async fn scheduled_title_and_registration_are_durable_before_dispatch_and_compensated_on_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let chats = ChatRegistry::open(root.path()).await.unwrap();
            let settings = SettingsStore::open(workspace, Default::default()).await.unwrap();
            let transcripts = Rc::new(TranscriptLedgerStore::new_managed(workspace, Default::default()).unwrap());
            let metadata = MetadataIndex::open(
                chats.clone(),
                Rc::new(garcon_chats::metadata_store::ledger_transcript_source::LedgerMetadataSource::new(transcripts.clone())),
                Default::default(),
            ).await;
            let id = garcon_contract::chat_id::parse_chat_id(&json!("1783725900000000")).unwrap();
            let target = transcripts.reserve_prospective_chat(&id).await.unwrap();
            let preparation = StartPreparation {
                chats: chats.clone(),
                remove_failed_start: Rc::new({
                    let chats = chats.clone();
                    move |id| {
                        let result = chats.remove_chat(&id, garcon_chats::store::ChatRemovalReason::StartCompensation);
                        Box::pin(std::future::ready(result.map(|_| ()).map_err(Into::into)))
                    }
                }),
                settings: settings.clone(),
                metadata,
                transcript_service: Rc::new(TranscriptLedgerService::new(transcripts.clone(), Default::default())),
                transcript_store: transcripts,
                logger: Rc::new(garcon_base::log::create_logger("test")),
                new_id: Rc::new(|| "synthetic-owner".into()),
                entry: NewChatRegistryEntry::new(
                    id.clone(),
                    "synthetic".into(),
                    "synthetic-model".into(),
                    "/real/project".into(),
                    ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
                ),
                title: Some("Synthetic title".into()),
                origin: ChatStartOrigin::Scheduled,
                command: "synthetic prompt".into(),
                snapshot: None,
                target,
                signal: None,
                script_guard: None,
                fence: None,
                project_check: None,
                authority: None,
                registered: Cell::new(false),
                ledger_custody: Cell::new(StartLedgerCustody::Unowned),
                title_owned: Cell::new(false),
                compensated: Cell::new(false),
            };
            preparation.prepare(DirectInputPreparationContext {
                signal: &CancellationToken::new(),
                assert_admission_active: &|| Ok(()),
            }).await.unwrap();
            let persisted = ChatRegistry::open(root.path()).await.unwrap();
            let chat = persisted.get_chat(&id).unwrap();
            assert_eq!(chat.project_path, "/real/project");
            assert_eq!(chat.agent_ownership_epoch, "synthetic-owner");
            assert_eq!(
                chat.pending_preamble_boundary,
                Some(garcon_contract::preambles::PendingPreambleBoundary::NewChat {
                    ownership_epoch: "synthetic-owner".into(),
                }),
            );
            let written = SettingsStore::open(workspace, Default::default()).await.unwrap();
            assert_eq!(written.chat_name(&id).as_deref(), Some("Synthetic title"));
            assert_eq!(written.snapshot().normal_chat_ids, [id.to_string()]);

            let failed_view = preparation.transcript_store.with_pin_for_test(&id, |pinned| pinned.initialize_current_view(
                &id,
                garcon_ledger::store::InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )).await.unwrap();
            preparation.compensate().await.unwrap();
            let persisted = ChatRegistry::open(root.path()).await.unwrap();
            let written = SettingsStore::open(workspace, Default::default()).await.unwrap();
            assert!(!persisted.has_chat(&id));
            assert!(written.chat_name(&id).is_none());
            assert!(written.snapshot().normal_chat_ids.is_empty());
            assert!(!root.path().join(id.as_ref()).join("ledger-v4.sqlite").exists());
            let fresh = preparation.transcript_store.with_pin_for_test(&id, |pinned| pinned.initialize_current_view(
                &id,
                garcon_ledger::store::InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )).await.unwrap();
            assert_ne!(failed_view.view_id, fresh.view_id);
            preparation.transcript_service.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn snapshot_start_promotes_the_seed_and_compensates_cancelled_registration() {
    tokio::task::LocalSet::new().run_until(async {
        for cancelled in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let chats = ChatRegistry::open(root.path()).await.unwrap();
            let settings = SettingsStore::open(workspace, Default::default()).await.unwrap();
            let ledger_root = root.path().join("transcript-ledgers");
            let store = Rc::new(TranscriptLedgerStore::new_managed(
                ledger_root.to_str().unwrap(),
                Default::default(),
            ).unwrap());
            let metadata = MetadataIndex::open(
                chats.clone(),
                Rc::new(garcon_chats::metadata_store::ledger_transcript_source::LedgerMetadataSource::new(store.clone())),
                Default::default(),
            ).await;
            let id = ChatId::parse_str("1783725900000001").unwrap();
            let target = store.reserve_prospective_chat(&id).await.unwrap();
            let key = target.key().clone();
            let preparation = StartPreparation {
                chats: chats.clone(),
                remove_failed_start: Rc::new(|_| unreachable!("Unregistered seed rollback")),
                settings,
                metadata,
                transcript_service: Rc::new(TranscriptLedgerService::new(store.clone(), Default::default())),
                transcript_store: store.clone(),
                logger: Rc::new(garcon_base::log::create_logger("test")),
                new_id: Rc::new(|| "synthetic-owner".into()),
                entry: NewChatRegistryEntry::new(
                    id.clone(), "synthetic".into(), "synthetic-model".into(), "/fixture".into(),
                    ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
                ),
                title: None,
                origin: ChatStartOrigin::AgentCommand,
                command: "Synthetic snapshot".into(),
                snapshot: None,
                target,
                signal: None,
                script_guard: None,
                fence: None,
                project_check: None,
                authority: None,
                registered: Cell::new(false),
                ledger_custody: Cell::new(StartLedgerCustody::Unowned),
                title_owned: Cell::new(false),
                compensated: Cell::new(false),
            };
            let signal = CancellationToken::new();
            let database = ledger_root.join(id.as_str()).join("ledger-v4.sqlite");
            let entered = Cell::new(false);
            let active = || {
                assert!(database.is_file());
                assert!(!chats.has_chat(&id));
                entered.set(true);
                if cancelled {
                    signal.cancel();
                }
                delegated::check_signal(Some(&signal))
            };
            let result = preparation.seed_and_register(
                &[],
                transcript_view_id("target-view").unwrap(),
                &DirectInputPreparationContext {
                    signal: &signal,
                    assert_admission_active: &active,
                },
            ).await;
            assert!(entered.get(), "The seed must be committed before the admission check.");
            if cancelled {
                assert!(result.unwrap_err().is::<garcon_base::keyed_lock::LockAborted>());
                assert!(!chats.has_chat(&id));
                preparation.compensate().await.unwrap();
                drop(preparation);
                assert!(!database.parent().unwrap().exists());
                assert!(store.probe_existing_pinned(&key).await.is_err());
            } else {
                result.unwrap();
                drop(preparation);
                assert!(chats.has_chat(&id));
                assert!(store.capture_chat_key(&id).unwrap() == key);
                let pin = store.pin_installed(&key).unwrap();
                assert!(store.current_view_for_pin(&key, &pin).unwrap().is_some());
                drop(pin);
                store.delete_chat(&key).await.unwrap();
            }
        }
    }).await;
}

#[test]
fn start_acceptance_fingerprints_raw_intent_like_bun() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/chat-start-intent"),
        |function, args| {
            if function != "startIntentTrace" {
                return Err(CaseError::unhandled(function));
            }
            let overrides = round_tripped(function, args.first())?
                .and_then(|value| value.as_object().cloned())
                .ok_or_else(|| CaseError::undeliverable("missing start intent"))?;
            let mut raw = json!({
                "origin": "interactive",
                "chatId": "1783725900000000",
                "agentId": "synthetic",
                "projectPath": "/workspace/project ",
                "model": "synthetic-model",
                "permissionMode": "default",
                "thinkingMode": "none",
                "agentSettings": { "ownerId": "synthetic", "schemaVersion": 1, "values": {} },
                "clientRequestId": "request",
                "clientMessageId": "message",
                "command": " synthetic prompt ",
                "tags": [],
            });
            raw.as_object_mut().unwrap().extend(overrides);
            let scheduled = raw["origin"] == "scheduled";
            if scheduled {
                raw["origin"] = json!("interactive");
            }
            let mut input: ChatStartInput = decode::<StartChatCommandRequest>(&raw)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?
                .into();
            if scheduled {
                input.origin = ChatStartOrigin::Scheduled;
                input.title = raw["title"].as_str().map(str::to_owned);
            }
            let executor = effective_executor_id(input.executor_id.as_deref());
            let title = requested_start_title(&input)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            let payload = start_payload(&input, &executor, title.as_deref(), None, None);
            Ok(json!({ "payload": payload.as_value(), "hash": command_payload_hash(&payload) }))
        },
    );
}

#[tokio::test]
async fn a_fenced_managed_start_stops_before_registering_the_chat() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().to_str().unwrap();
            let chats = ChatRegistry::open(root.path()).await.unwrap();
            let settings = SettingsStore::open(workspace, Default::default()).await.unwrap();
            let transcripts = Rc::new(TranscriptLedgerStore::new_managed(workspace, Default::default()).unwrap());
            let metadata = MetadataIndex::open(
                chats.clone(),
                Rc::new(garcon_chats::metadata_store::ledger_transcript_source::LedgerMetadataSource::new(transcripts.clone())),
                Default::default(),
            ).await;
            let id = garcon_contract::chat_id::parse_chat_id(&json!("1783725900000001")).unwrap();
            let target = transcripts.reserve_prospective_chat(&id).await.unwrap();
            let fence = ManagedAttemptFence::new();
            let preparation = StartPreparation {
                chats: chats.clone(),
                remove_failed_start: Rc::new(|_| Box::pin(std::future::ready(Ok(())))),
                settings: settings.clone(),
                metadata,
                transcript_service: Rc::new(TranscriptLedgerService::new(transcripts.clone(), Default::default())),
                transcript_store: transcripts,
                logger: Rc::new(garcon_base::log::create_logger("test")),
                new_id: Rc::new(|| "synthetic-owner".into()),
                entry: NewChatRegistryEntry::new(
                    id.clone(),
                    "synthetic".into(),
                    "synthetic-model".into(),
                    "/real/project".into(),
                    ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
                ),
                title: Some("Synthetic title".into()),
                origin: ChatStartOrigin::Scheduled,
                command: "synthetic prompt".into(),
                snapshot: None,
                target,
                signal: None,
                script_guard: None,
                fence: Some(fence.clone()),
                project_check: None,
                authority: None,
                registered: Cell::new(false),
                ledger_custody: Cell::new(StartLedgerCustody::Unowned),
                title_owned: Cell::new(false),
                compensated: Cell::new(false),
            };
            fence.close();
            let error = preparation
                .prepare(DirectInputPreparationContext {
                    signal: &CancellationToken::new(),
                    assert_admission_active: &|| Ok(()),
                })
                .await
                .unwrap_err();
            assert!(error.is::<crate::managed_operation::ManagedAttemptFenced>());
            assert!(!chats.has_chat(&id));
            assert!(settings.chat_name(&id).is_none());
            preparation.compensate().await.unwrap();
            preparation.transcript_service.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[test]
fn start_accepts_blank_routing_overrides_and_registers_native_selection() {
    let input: ChatStartInput = decode::<StartChatCommandRequest>(&json!({
        "origin": "interactive",
        "chatId": "1783725900000000",
        "agentId": "synthetic",
        "projectPath": "/project",
        "model": "synthetic-model",
        "agentSettings": { "ownerId": "synthetic", "schemaVersion": 1, "values": {} },
        "clientRequestId": "request",
        "clientMessageId": "message",
        "command": "synthetic prompt",
        "apiProviderId": "",
        "modelEndpointId": " \t ",
    }))
    .unwrap()
    .into();
    assert_eq!(input.routing.api_provider_id.as_deref(), Some(""));
    assert_eq!(input.routing.model_endpoint_id.as_deref(), Some(""));
    let mut entry = NewChatRegistryEntry::new(
        input.chat_id,
        input.agent_id,
        input.model,
        input.project_path,
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    apply_start_routing(&mut entry, &input.routing);
    assert!(entry.entry.api_provider_id.is_none());
    assert!(entry.entry.model_endpoint_id.is_none());
}
