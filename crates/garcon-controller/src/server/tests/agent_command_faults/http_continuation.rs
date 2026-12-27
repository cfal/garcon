use garcon_chats::{
    registry_contracts::{CarryOverMigrationQuarantine, CarryOverSegmentRef},
    store::{ChatRegistryPatch, ChatRemovalReason, RegistryEvent},
};
use garcon_contract::{
    api_providers::ApiProtocol, chat_modes::ThinkingMode, chat_parentage::ChatLineageKind,
    error_codes::ErrorCode, executors::parse_executor_id,
    self_handoff_contracts::SelfHandoffRunCommandRequest, trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::{
    command_ledger::{
        CommandLedgerChange as Change, CommandLedgerDetail as Detail, CommandLedgerRecord,
        CommandTerminalStatus, LedgerAcceptInput, LedgerAcceptResult,
        PRE_SCHEDULE_FAILURE_ERROR_CODE, command_ledger_key,
    },
    command_validation_error::CommandValidationError,
};
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_ledger::adoption::LAST_RELEASE_IMPORTING_CARRYOVER;

use super::*;

const TARGET: &str = "1111111111111112";
const OTHER: &str = "1111111111111113";
const REQUEST: &str = "continuation-request";
const PROMPT: &str = "Continue the synthetic discussion.";

fn input() -> Value {
    json!({
        "sourceChatId":CHAT,"chatId":TARGET,"clientRequestId":REQUEST,
        "clientMessageId":"continuation-message","command":PROMPT
    })
}

async fn with_source(with_session: bool, check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(with_session).await;
            check(&f).await;
            f.close().await;
        })
        .await;
}

async fn submit(f: &Fixture) -> Value {
    let (status, _, body) = f.http("POST", "handoff-run", input()).await;
    assert_eq!(status, 202, "{body}");
    body
}

async fn refuses(f: &Fixture, input: Value, status: u16, code: &str) {
    let (actual, _, body) = f.http("POST", "handoff-run", input).await;
    assert_eq!(actual, status, "{body}");
    assert_eq!(body["errorCode"], code, "{body}");
}

async fn record(f: &Fixture) -> Option<CommandLedgerRecord> {
    f.controller
        .chats()
        .execution
        .session_commands
        .ledger
        .get_record(&command_ledger_key("fork-run", TARGET, REQUEST))
        .await
}

async fn record_failure(f: &Fixture, code: &str, text: &str) {
    let ledger = &f.controller.chats().execution.session_commands.ledger;
    let mut payload = input();
    payload
        .as_object_mut()
        .unwrap()
        .shift_remove("clientRequestId");
    let LedgerAcceptResult::Accepted { record } = ledger
        .accept(&LedgerAcceptInput {
            command_type: "fork-run".into(),
            chat_id: TARGET.into(),
            client_request_id: REQUEST.into(),
            payload: Opaque::from_value(payload),
            turn_id: Some("earlier-turn".into()),
            entry_id: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected fresh acceptance");
    };
    ledger
        .settle_terminal(
            &record.key,
            CommandTerminalStatus::Failed,
            [
                Change::Detail(Detail::Error(Some(text.into()))),
                Change::Detail(Detail::ErrorCode(Some(code.into()))),
            ],
        )
        .await
        .unwrap();
}

async fn add_target(f: &Fixture) {
    let registry = f.controller.chats().registry();
    let source = registry.get_chat(CHAT).unwrap();
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(TARGET).unwrap(),
        "other-agent".into(),
        "other-model".into(),
        source.project_path,
        source.preamble_selection,
    );
    entry.entry.agent_ownership_epoch = "unrelated-target".into();
    assert!(registry.add_chat(entry).unwrap());
    registry.flush().await.unwrap();
}

fn assert_no_continuation(f: &Fixture) {
    assert!(!f.controller.chats().registry().has_chat(TARGET));
    f.assert_no_view(TARGET);
    assert_eq!(f.provider.start_count.get(), 0);
}

fn seed_old_carryover(f: &Fixture) {
    f.controller
        .chats()
        .registry()
        .update_chat(
            CHAT,
            ChatRegistryPatch {
                carry_over_segments: Some(vec![CarryOverSegmentRef {
                    id: "44444444-4444-4444-8444-444444444444".into(),
                    agent_id: AGENT.into(),
                    model: MODEL.into(),
                    captured_at: AT.into(),
                    stored_message_count: 1,
                    visible_message_count: 1,
                    trailing_handoff: None,
                }]),
                ..Default::default()
            },
        )
        .unwrap();
}

struct BlockWrite {
    path: PathBuf,
    backup: PathBuf,
}

impl BlockWrite {
    fn at(path: PathBuf) -> Self {
        let backup = path.with_extension("fixture-backup");
        if path.exists() {
            std::fs::rename(&path, &backup).unwrap();
        }
        std::fs::create_dir(&path).unwrap();
        Self { path, backup }
    }
}

impl Drop for BlockWrite {
    fn drop(&mut self) {
        std::fs::remove_dir(&self.path).unwrap();
        if self.backup.exists() {
            std::fs::rename(&self.backup, &self.path).unwrap();
        }
    }
}

#[tokio::test]
async fn rejects_an_offline_executor_before_accepting_or_creating_a_continuation() {
    with_source(false, async |f| {
        let remote = f
            .controller
            .chats()
            .execution
            .start_commands
            .manager
            .create(
                json!({"label":"Synthetic offline worker","direction":"executor-connects"}),
                Some(
                    garcon_stores::executors::config_store::ExecutorPublicBase::Current(
                        "https://fixture.invalid".into(),
                    ),
                ),
                None,
            )
            .await
            .unwrap();
        let registry = f.controller.chats().registry();
        let mut entry = registry.get_chat(CHAT).unwrap();
        entry.executor_id = OptionalNullable::some(parse_executor_id(&json!(remote.id)).unwrap());
        assert!(
            registry
                .add_chat(NewChatRegistryEntry {
                    id: ChatId::parse_str(OTHER).unwrap(),
                    entry
                })
                .unwrap()
        );
        let mut request = input();
        request["sourceChatId"] = json!(OTHER);
        refuses(f, request, 503, "EXECUTOR_UNAVAILABLE").await;
        assert!(record(f).await.is_none());
        assert_no_continuation(f);
    })
    .await;
}

#[tokio::test]
async fn creates_a_target_under_the_same_agent_after_seeding_its_ledger() {
    with_source(true, async |f| {
        seed_old_carryover(f);
        f.publish("Synthetic source response.");
        let high = f.watermark(CHAT).unwrap();
        let registry = f.controller.chats().registry();
        let source = registry.get_chat(CHAT).unwrap();
        let registered = Rc::new(RefCell::new(None));
        let capture = registered.clone();
        let working = registry.clone();
        let store = f.store.clone();
        let sub = registry.subscribe(Rc::new(move |event| {
            if matches!(event, RegistryEvent::ChatAdded(id) if id.as_str() == TARGET) {
                let view = store.existing_current_view(TARGET).unwrap().unwrap();
                assert!(view.content_start_ordinal > 1);
                *capture.borrow_mut() = working.get_chat(TARGET);
            }
            Ok(())
        }));
        assert_eq!(submit(f).await["chat"]["id"], TARGET);
        drop(sub);
        let target = registered.borrow_mut().take().unwrap();
        assert_eq!(target.agent_id, source.agent_id);
        assert_eq!(target.model, source.model);
        assert_eq!(target.project_path, source.project_path);
        assert!(target.carry_over_segments.is_empty());
        assert!(target.agent_session_id.is_none());
        assert!(target.native_session.is_none());
        assert!(target.native_seed_receipt.is_none());
        let lineage = target.lineage.unwrap();
        assert_eq!(lineage.kind, ChatLineageKind::Handoff);
        assert_eq!(lineage.source_chat_id.as_str(), CHAT);
        assert_eq!(lineage.transcript_view_id, high.view_id.as_str());
        assert_eq!(lineage.ordinal, high.ordinal);
        assert_ne!(target.agent_ownership_epoch, source.agent_ownership_epoch);
        assert_eq!(
            serde_json::to_value(target.pending_preamble_boundary).unwrap(),
            json!({"kind":"continuation","ownershipEpoch":target.agent_ownership_epoch})
        );
    })
    .await;
}

#[tokio::test]
async fn refuses_an_unimported_source_that_still_holds_legacy_carryover() {
    with_source(true, async |f| {
        f.remove_fixture_view(CHAT).await;
        seed_old_carryover(f);
        let (status, _, body) = f.http("POST", "handoff-run", input()).await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            body,
            json!({
                "success":false,"errorCode":"TRANSCRIPT_UNAVAILABLE","retryable":false,
                "error":format!("This chat has earlier history that this release cannot import. Open it once with Garcon {LAST_RELEASE_IMPORTING_CARRYOVER} to import it."),
            })
        );
        assert!(f.store.existing_current_view(CHAT).unwrap().is_none());
        assert!(record(f).await.is_none());
        assert_no_continuation(f);
    })
    .await;
}

#[tokio::test]
async fn seeds_an_unimported_source_before_continuing_it() {
    with_source(true, async |f| {
        f.remove_fixture_view(CHAT).await;
        assert_eq!(submit(f).await["chat"]["id"], TARGET);
        let rows = f.rows(CHAT).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(matches!(rows[0].data, LedgerRowData::Session { .. }));
        assert_eq!(
            notice_value(&rows[1]),
            Some(json!({"type": "history-not-imported"}))
        );
        assert!(f.controller.chats().registry().has_chat(TARGET));
    })
    .await;
}

#[tokio::test]
async fn leaves_the_source_chat_untouched() {
    with_source(true, async |f| {
        seed_old_carryover(f);
        let registry = f.controller.chats().registry();
        let before = registry.get_chat(CHAT).unwrap();
        let rows = f.rows(CHAT).unwrap();
        submit(f).await;
        assert_eq!(registry.get_chat(CHAT), Some(before));
        assert_eq!(f.rows(CHAT).unwrap(), rows);
    })
    .await;
}

#[tokio::test]
async fn canonicalizes_stale_effort_without_changing_continuation_routing() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.endpoint_fixture.set(true);
            let f = Fixture::open_using(false, provider).await;
            let registry = f.controller.chats().registry();
            registry
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        model: Some("endpoint-model".into()),
                        api_provider_id: Some(NonEmptyTrimmedString::new("fixture_profile")),
                        model_endpoint_id: Some(NonEmptyTrimmedString::new("fixture_endpoint")),
                        model_protocol: Some(Some(ApiProtocol::OpenAiCompatible)),
                        thinking_mode: Some(ThinkingMode::High),
                        ..Default::default()
                    },
                )
                .unwrap();
            submit(&f).await;
            let source = registry.get_chat(CHAT).unwrap();
            let target = registry.get_chat(TARGET).unwrap();
            assert_eq!(target.agent_id, source.agent_id);
            assert_eq!(target.model, source.model);
            assert_eq!(target.api_provider_id, source.api_provider_id);
            assert_eq!(target.model_endpoint_id, source.model_endpoint_id);
            assert_eq!(target.model_protocol, source.model_protocol);
            assert_eq!(target.thinking_mode, ThinkingMode::None);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn submits_the_prompt_as_the_target_chat_first_turn() {
    with_source(false, async |f| {
        let (entered, launch) = oneshot::channel();
        f.provider.start.set(Some(entered));
        let reply = submit(f).await;
        let launch = timeout(WAIT, launch).await.unwrap().unwrap();
        assert_eq!(launch.chat, TARGET);
        assert_eq!(reply["turnId"], launch.run.as_str());
        let rows = f.rows(TARGET).unwrap();
        let inputs = rows
            .iter()
            .filter_map(|row| match &row.data {
                LedgerRowData::UserInput { detail } => Some(detail.message.content.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(inputs, [PROMPT]);
        assert_eq!(f.provider.start_count.get(), 1);
    })
    .await;
}

#[tokio::test]
async fn deletes_the_prepared_ledger_when_registration_fails() {
    with_source(false, async |f| {
        let path = f._root.path().join("workspace/chats.json");
        let block = BlockWrite::at(path);
        let (status, _, body) = f.http("POST", "handoff-run", input()).await;
        assert_eq!(status, 500, "{body}");
        drop(block);
        assert_no_continuation(f);
    })
    .await;
}

#[tokio::test]
async fn recreates_and_schedules_after_a_retryable_pre_schedule_failure() {
    with_source(false, async |f| {
        record_failure(
            f,
            PRE_SCHEDULE_FAILURE_ERROR_CODE,
            "Synthetic retryable preparation",
        )
        .await;
        assert_no_continuation(f);
        let (started, launch) = oneshot::channel();
        f.provider.start.set(Some(started));
        let reply = submit(f).await;
        let launch = timeout(WAIT, launch).await.unwrap().unwrap();
        assert_eq!(reply["chat"]["id"], TARGET);
        assert_eq!(reply["turnId"], launch.run.as_str());
        assert_eq!(f.provider.start_count.get(), 1);
    })
    .await;
}

#[tokio::test]
async fn re_raises_a_recorded_execution_failure_instead_of_a_projection_error() {
    with_source(false, async |f| {
        record_failure(f, "PROVIDER_FAILURE", "the provider failed").await;
        let commands = &f.controller.chats().fork_handoff.continuation;
        let error = commands
            .submit(serde_json::from_value::<SelfHandoffRunCommandRequest>(input()).unwrap())
            .await
            .unwrap_err();
        let error = error.downcast_ref::<CommandValidationError>().unwrap();
        assert_eq!(error.code, ErrorCode::INTERNAL_ERROR);
        assert_eq!(error.status, 409);
        assert_eq!(error.message, "the provider failed");
        assert_no_continuation(f);
    })
    .await;
}

#[tokio::test]
async fn refuses_a_pre_existing_target_that_is_not_this_operation_attempt() {
    with_source(false, async |f| {
        add_target(f).await;
        refuses(f, input(), 409, "CHAT_ID_COLLISION").await;
        let target = f.controller.chats().registry().get_chat(TARGET).unwrap();
        assert_eq!(target.agent_ownership_epoch, "unrelated-target");
        assert_eq!(f.provider.start_count.get(), 0);
    })
    .await;
}

async fn preseed_target_metadata(f: &Fixture) {
    let metadata = &f.controller.chats().execution.start_commands.metadata;
    let target = {
        let target = f.store.register_chat_key(TARGET).unwrap();
        assert!(
            f.store
                .probe_existing_pinned(&target)
                .await
                .unwrap()
                .is_none()
        );
        target
    };
    let source = ChatId::parse_str(CHAT).unwrap();
    if metadata.get_chat_metadata(&source).is_none() {
        metadata
            .add_new_chat_metadata(&source, "Synthetic source")
            .unwrap();
    }
    metadata
        .add_new_chat_metadata(
            &ChatId::parse_str(TARGET).unwrap(),
            "Synthetic stale metadata",
        )
        .unwrap();
    f.store.delete_chat(&target).await.unwrap();
}

async fn fails_while_inheriting_the_source_metadata(f: &Fixture) {
    let commands = &f.controller.chats().fork_handoff.continuation;
    let error = commands
        .submit(serde_json::from_value::<SelfHandoffRunCommandRequest>(input()).unwrap())
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("Chat with ID {TARGET} already exists")
    );
}

#[tokio::test]
async fn rolls_back_a_target_that_fails_after_it_was_registered() {
    with_source(false, async |f| {
        preseed_target_metadata(f).await;
        let settings = &f.controller.chats().settings;
        settings
            .set_session_name(TARGET, "Synthetic previous name")
            .await
            .unwrap();
        fails_while_inheriting_the_source_metadata(f).await;
        assert_no_continuation(f);
        assert!(
            !settings
                .snapshot()
                .normal_chat_ids
                .iter()
                .any(|id| id.as_str() == TARGET)
        );
        assert!(settings.chat_name(TARGET).is_none());
    })
    .await;
}

#[tokio::test]
async fn keeps_a_surviving_target_named_rather_than_orphaning_it() {
    with_source(false, async |f| {
        preseed_target_metadata(f).await;
        let settings = &f.controller.chats().settings;
        settings
            .set_session_name(TARGET, "Synthetic surviving name")
            .await
            .unwrap();
        let block = BlockWrite::at(
            f._root
                .path()
                .join("workspace/agent-ownership-journal.json"),
        );
        fails_while_inheriting_the_source_metadata(f).await;
        drop(block);
        assert!(f.controller.chats().registry().has_chat(TARGET));
        assert!(f.store.existing_current_view(TARGET).unwrap().is_some());
        assert!(
            settings
                .snapshot()
                .normal_chat_ids
                .iter()
                .any(|id| id.as_str() == TARGET)
        );
        assert_eq!(
            settings.chat_name(TARGET).as_deref(),
            Some("Synthetic surviving name")
        );
    })
    .await;
}

#[tokio::test]
async fn deletes_the_prepared_ledger_when_seeding_fails_before_registering() {
    with_source(false, async |f| {
        let root = f._root.path().join("workspace/transcript-ledgers");
        let seed = Rc::new(
            TranscriptLedgerStore::new_managed(&root.to_string_lossy(), Default::default())
                .unwrap(),
        );
        let existing = seed
            .with_pin_for_test(TARGET, |pinned| {
                pinned.initialize_current_view(
                    TARGET,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
            })
            .await
            .unwrap();
        seed.close_for_test().await.unwrap();
        refuses(f, input(), 409, "IDEMPOTENCY_CONFLICT").await;
        assert!(!f.controller.chats().registry().has_chat(TARGET));
        let readback = Rc::new(
            TranscriptLedgerStore::new_managed(&root.to_string_lossy(), Default::default())
                .unwrap(),
        );
        assert_eq!(
            readback
                .with_pin_for_test(TARGET, |pinned| pinned.current_view(TARGET))
                .await
                .unwrap()
                .unwrap(),
            existing
        );
        readback.close_for_test().await.unwrap();
        assert_eq!(f.provider.start_count.get(), 0);
    })
    .await;
}

#[tokio::test]
async fn keeps_refusing_a_colliding_target_when_the_identical_request_is_retried() {
    with_source(false, async |f| {
        add_target(f).await;
        for _ in 0..2 {
            refuses(f, input(), 409, "CHAT_ID_COLLISION").await;
            assert!(record(f).await.is_none());
            assert_eq!(f.provider.start_count.get(), 0);
        }
    })
    .await;
}

#[tokio::test]
async fn refuses_a_target_that_appeared_while_a_pre_schedule_failure_was_pending() {
    with_source(false, async |f| {
        record_failure(f, PRE_SCHEDULE_FAILURE_ERROR_CODE, "Synthetic failure").await;
        add_target(f).await;
        refuses(f, input(), 409, "CHAT_ID_COLLISION").await;
        assert_eq!(record(f).await.unwrap().status, CommandLedgerStatus::Failed);
        assert_eq!(f.provider.start_count.get(), 0);
    })
    .await;
}

async fn lost_reply(f: &Fixture, remove_source: bool) {
    let (started, launch) = oneshot::channel();
    f.provider.start.set(Some(started));
    let first = submit(f).await;
    timeout(WAIT, launch).await.unwrap().unwrap();
    if remove_source {
        let registry = f.controller.chats().registry();
        assert!(
            registry
                .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                .unwrap()
        );
        registry.flush().await.unwrap();
    }
    let duplicate = submit(f).await;
    assert_eq!(duplicate["status"], "duplicate");
    assert_eq!(duplicate["turnId"], first["turnId"]);
    assert_eq!(duplicate["chat"]["id"], TARGET);
    assert_eq!(f.provider.start_count.get(), 1);
}

#[tokio::test]
async fn returns_its_own_already_created_target_on_a_lost_response_retry() {
    with_source(false, async |f| lost_reply(f, false).await).await;
}

#[tokio::test]
async fn answers_a_lost_response_replay_from_the_ledger_after_the_source_is_gone() {
    with_source(false, async |f| lost_reply(f, true).await).await;
}

#[tokio::test]
async fn still_requires_the_source_for_a_genuinely_new_handoff() {
    with_source(false, async |f| {
        let registry = f.controller.chats().registry();
        assert!(
            registry
                .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                .unwrap()
        );
        refuses(f, input(), 404, "SESSION_NOT_FOUND").await;
        assert_no_continuation(f);
    })
    .await;
}

#[tokio::test]
async fn binds_attachments_to_the_idempotency_payload() {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.supports_images.set(true);
            let f = Fixture::open_using(false, provider).await;
            let mut request = input();
            request["images"] =
                json!([{"data":"data:image/png;base64,YQ==","mimeType":"image/png"}]);
            let (status, _, body) = f.http("POST", "handoff-run", request.clone()).await;
            assert_eq!(status, 202, "{body}");
            let first = record(&f).await.unwrap();
            assert_eq!(first.payload["images"].as_array().unwrap().len(), 1);
            request["images"][0]["data"] = json!("data:image/png;base64,Yg==");
            refuses(&f, request, 409, "IDEMPOTENCY_CONFLICT").await;
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn places_the_continuation_in_the_chat_list_with_a_name_and_metadata() {
    with_source(false, async |f| {
        let commands = &f.controller.chats().execution.start_commands;
        commands
            .settings
            .set_session_name(CHAT, "The source chat")
            .await
            .unwrap();
        let source = ChatId::parse_str(CHAT).unwrap();
        let target = ChatId::parse_str(TARGET).unwrap();
        commands
            .metadata
            .add_new_chat_metadata(&source, "The original ask")
            .unwrap();
        let body = submit(f).await;
        assert_eq!(body["chat"]["orderGroup"], "normal");
        assert_eq!(
            commands.settings.chat_name(TARGET).as_deref(),
            Some("The source chat (1)")
        );
        assert_eq!(
            commands
                .metadata
                .get_chat_metadata(&target)
                .unwrap()
                .first_message,
            "The original ask"
        );
    })
    .await;
}

#[tokio::test]
async fn refuses_any_executing_source_materializing_or_mid_turn() {
    with_source(true, async |f| {
        let held = f.execution().reserve_transcript_snapshot(CHAT).unwrap();
        refuses(f, input(), 409, "SESSION_BUSY").await;
        assert_no_continuation(f);
        f.execution()
            .release_transcript_snapshot(&held)
            .await
            .unwrap();
        let (_, release) = http_queue::start_held_run(f).await;
        assert!(f.execution().owns_execution(CHAT));
        refuses(f, input(), 409, "SESSION_BUSY").await;
        assert!(!f.controller.chats().registry().has_chat(TARGET));
        f.assert_no_view(TARGET);
        release.send(()).unwrap();
    })
    .await;
}

#[tokio::test]
async fn continues_an_adopted_source_even_when_its_legacy_carryover_is_quarantined() {
    with_source(true, async |f| {
        let registry = f.controller.chats().registry();
        registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    carry_over_migration_quarantine: Some(Some(CarryOverMigrationQuarantine {
                        artifact_id: "synthetic-artifact".into(),
                        error_code: "SYNTHETIC".into(),
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(submit(f).await["chat"]["id"], TARGET);
        assert!(
            registry
                .get_chat(CHAT)
                .unwrap()
                .carry_over_migration_quarantine
                .is_some()
        );
        assert!(
            registry
                .get_chat(TARGET)
                .unwrap()
                .carry_over_migration_quarantine
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
async fn refuses_a_missing_source_and_a_self_targeting_request() {
    with_source(false, async |f| {
        let mut missing = input();
        missing["sourceChatId"] = json!(OTHER);
        refuses(f, missing, 404, "SESSION_NOT_FOUND").await;
        let mut self_target = input();
        self_target["chatId"] = json!(CHAT);
        refuses(f, self_target, 400, "VALIDATION_FAILED").await;
        assert_no_continuation(f);
    })
    .await;
}

#[tokio::test]
async fn persistent_fork_and_continuation_retries_report_accepted_payload_conflicts_before_adoption()
 {
    LocalSet::new()
        .run_until(async {
            for route in ["fork-run", "handoff-run"] {
                let provider = http_settings::persistent_provider();
                provider.forking_enabled.set(true);
                let f = Fixture::open_using(true, provider).await;
                let mut retry = input();
                if route == "fork-run" {
                    retry["expectedSource"] =
                        http_fork::expected_source(&f.controller, CHAT, &f.view);
                }
                let mut payload = retry.clone();
                payload
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("clientRequestId");
                let ledger = &f.controller.chats().execution.session_commands.ledger;
                let LedgerAcceptResult::Accepted { record: original } = ledger
                    .accept(&LedgerAcceptInput {
                        command_type: "fork-run".into(),
                        chat_id: TARGET.into(),
                        client_request_id: REQUEST.into(),
                        payload: Opaque::from_value(payload),
                        turn_id: Some("unscheduled-turn".into()),
                        entry_id: None,
                    })
                    .await
                    .unwrap()
                else {
                    panic!("expected unscheduled acceptance");
                };
                f.controller
                    .chats()
                    .registry()
                    .update_chat(
                        CHAT,
                        ChatRegistryPatch {
                            thinking_mode: Some(ThinkingMode::Persistent),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                f.remove_fixture_view(CHAT).await;
                let mut conflict = retry.clone();
                conflict["command"] = json!("Different synthetic prompt");
                for (request, expected, code) in [
                    (conflict, 409, "IDEMPOTENCY_CONFLICT"),
                    (retry, 422, "VALIDATION_FAILED"),
                ] {
                    let (status, _, body) = f.http("POST", route, request).await;
                    assert_eq!(status, expected, "{route}: {body}");
                    assert_eq!(body["errorCode"], code);
                    assert_eq!(record(&f).await.as_ref(), Some(&original));
                    assert_no_continuation(&f);
                    f.assert_no_view(CHAT);
                    assert!(f.provider.forks.borrow().is_empty());
                }
                f.close().await;
            }
        })
        .await;
}

#[tokio::test]
async fn continuation_refuses_inherited_persistent_for_a_literal_routed_model() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            seed_literal_persistent_source(&f);
            f.remove_fixture_view(CHAT).await;
            refuses(&f, input(), 422, "VALIDATION_FAILED").await;
            assert_no_continuation(&f);
            assert!(record(&f).await.is_none());
            f.assert_no_view(CHAT);
            f.close().await;
        })
        .await;
}

pub(super) fn seed_literal_persistent_source(f: &Fixture) {
    f.controller
        .chats()
        .registry()
        .update_chat(
            CHAT,
            ChatRegistryPatch {
                model: Some(http_settings::LITERAL_ASTRA.into()),
                thinking_mode: Some(ThinkingMode::Persistent),
                api_provider_id: Some(NonEmptyTrimmedString::new(http_settings::PROFILE)),
                model_endpoint_id: Some(NonEmptyTrimmedString::new(http_settings::ENDPOINT)),
                model_protocol: Some(Some(ApiProtocol::OpenAiCompatible)),
                ..Default::default()
            },
        )
        .unwrap();
}
