use garcon_cases::{CaseError, replay, round_tripped};
use garcon_contract::chat_command_contracts::parse_start_chat_command_request;

use super::*;

#[test]
fn a_missing_settings_envelope_is_absent_from_replay_intent() {
    let input: ChatStartInput = parse_start_chat_command_request(&json!({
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
    let payload = start_payload(&omitted, "local", None, None);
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
            let transcripts = Rc::new(TranscriptLedgerStore::new(workspace, Default::default()).unwrap());
            let metadata = MetadataIndex::open(
                chats.clone(),
                Rc::new(garcon_chats::metadata_store::ledger_transcript_source::LedgerMetadataSource::new(transcripts.clone())),
                Default::default(),
            ).await;
            let id = garcon_contract::chat_id::parse_chat_id(&json!("1783725900000000")).unwrap();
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
                snapshot_target: None,
                signal: None,
                registered: Cell::new(false),
                seed_owned: Cell::new(false),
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

            preparation.compensate().await.unwrap();
            let persisted = ChatRegistry::open(root.path()).await.unwrap();
            let written = SettingsStore::open(workspace, Default::default()).await.unwrap();
            assert!(!persisted.has_chat(&id));
            assert!(written.chat_name(&id).is_none());
            assert!(written.snapshot().normal_chat_ids.is_empty());
        })
        .await;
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
            let mut input: ChatStartInput = parse_start_chat_command_request(&raw)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?
                .into();
            if scheduled {
                input.origin = ChatStartOrigin::Scheduled;
                input.title = raw["title"].as_str().map(str::to_owned);
            }
            let executor = effective_executor_id(input.executor_id.as_deref());
            let title = requested_start_title(&input)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            let payload = start_payload(&input, &executor, title.as_deref(), None);
            Ok(json!({ "payload": payload.as_value(), "hash": command_payload_hash(&payload) }))
        },
    );
}
