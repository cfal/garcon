use std::{error::Error, rc::Rc};

use garcon_base::{
    KeyedLock,
    domain_error::{AssertAuthority, DomainError, TRANSCRIPT_UNAVAILABLE_MESSAGE},
    keyed_lock::LockAborted,
    log::Logger,
};
use garcon_contract::{
    chat_row_contracts::{
        AddChatRowRequest, AddChatRowResponse, AddChatRowStatus, ChatRowCommandType,
        ChatRowTargetResponse,
    },
    cli_presentation::is_cli_presentation,
    error_codes::ErrorCode,
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, TranscriptView, transcript_view_id},
    errors::{LedgerError, safe_fence_diagnostic},
    service::{AppendChatRowInput, TranscriptLedgerService},
    store::{LedgerAdmissionError, LedgerKey, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use tokio_util::sync::CancellationToken;

use crate::{agent_ownership_journal::AgentOwnershipJournal, store::ChatRegistry};

pub struct ChatRowService {
    pub registry: Rc<ChatRegistry>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub ownership_journal: Rc<AgentOwnershipJournal>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub logger: Rc<dyn Logger>,
}

impl ChatRowService {
    pub async fn target(
        &self,
        chat_id: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<ChatRowTargetResponse> {
        let (_, view) = self.adopt_view(chat_id, signal).await?;
        Ok(ChatRowTargetResponse {
            success: true,
            chat_id: chat_id.into(),
            transcript_view_id: view.view_id.to_string(),
        })
    }

    pub async fn add(
        &self,
        input: AddChatRowRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<AddChatRowResponse> {
        self.add_with_authority(input, signal, None).await
    }

    pub async fn add_with_authority(
        &self,
        input: AddChatRowRequest,
        signal: &CancellationToken,
        authority: Option<AssertAuthority>,
    ) -> ExecutorResult<AddChatRowResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        let chat_id = input.chat_id.as_str();
        let (key, _) = self.adopt_view(chat_id, signal).await?;
        self.chat_mutation_lock
            .run_exclusive(
                &format!("chat:{chat_id}"),
                || async {
                    if let Some(check) = &authority {
                        check()?;
                    }
                    self.check_mutation(chat_id, signal)?;
                    let pin = self.ledger.probe_existing_pinned(&key).await;
                    if let Some(check) = &authority {
                        check()?;
                    }
                    self.check_mutation(chat_id, signal)?;
                    let _pin = pin
                        .map_err(|error| self.map_transcript_error(error))?
                        .ok_or_else(|| LedgerError::ViewNotInitialized {
                            chat_id: chat_id.into(),
                        })?;
                    let view_id = transcript_view_id(&input.transcript_view_id)?;
                    let result = self
                        .ledger
                        .append_chat_row(
                            chat_id,
                            AppendChatRowInput {
                                view_id: &view_id,
                                client_message_id: &input.client_message_id,
                                presentation: &input.presentation,
                                format: input.format,
                                disclosure: input.disclosure,
                                title: input.title.as_deref(),
                                content: &input.content,
                            },
                        )
                        .map_err(|error| self.map_transcript_error(error))?;
                    let LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::CliRow(detail),
                        ..
                    } = result.row.data
                    else {
                        unreachable!("non-CLI result of append_chat_row");
                    };
                    let presentation = is_cli_presentation(detail.presentation.as_value())
                        .expect("validated CLI row presentation");
                    Ok(AddChatRowResponse {
                        success: true,
                        command_type: ChatRowCommandType::ChatRowAdd,
                        client_request_id: input.client_request_id,
                        client_message_id: input.client_message_id,
                        chat_id: chat_id.into(),
                        transcript_view_id: result.row.view_id.to_string(),
                        ordinal: result.row.ordinal,
                        presentation,
                        format: detail.format,
                        disclosure: detail.disclosure,
                        status: if result.inserted {
                            AddChatRowStatus::Appended
                        } else {
                            AddChatRowStatus::Duplicate
                        },
                        timestamp: result.row.at,
                    })
                },
                None,
            )
            .await?
    }

    async fn adopt_view(
        &self,
        chat_id: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<(LedgerKey, TranscriptView)> {
        self.require_chat(chat_id)?;
        let key = self
            .ledger
            .capture_chat_key(chat_id)
            .map_err(|error| self.map_transcript_error(error))?;
        let read_signal = Some(TranscriptReadSignal::new(signal));
        let adopted = self.adoption.ensure(&key, read_signal).await;
        self.require_chat(chat_id)?;
        let view = adopted.map_err(|error| self.map_transcript_error(error))?;
        Ok((key, view))
    }

    fn check_mutation(&self, chat_id: &str, signal: &CancellationToken) -> ExecutorResult<()> {
        self.require_chat(chat_id)?;
        if self.ownership_journal.has_pending(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        if signal.is_cancelled() {
            return Err(LockAborted.into());
        }
        Ok(())
    }

    fn require_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        if !self.registry.has_chat(chat_id) {
            return Err(Self::session_not_found().into());
        }
        Ok(())
    }

    fn session_not_found() -> DomainError {
        DomainError::new(
            ErrorCode::SESSION_NOT_FOUND,
            "Session not found",
            404,
            false,
        )
    }

    fn map_transcript_error(&self, error: Box<dyn Error>) -> Box<dyn Error> {
        if matches!(
            error.downcast_ref::<LedgerAdmissionError>(),
            Some(LedgerAdmissionError::Retired | LedgerAdmissionError::UnknownChat)
        ) {
            return Self::session_not_found().with_cause(error).into();
        }
        let mapped = match error.downcast_ref::<LedgerError>() {
            Some(LedgerError::StaleView { .. }) => DomainError::new(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The transcript changed before the row was added.",
                409,
                false,
            ),
            Some(LedgerError::SubmissionConflict { .. }) => DomainError::new(
                ErrorCode::IDEMPOTENCY_CONFLICT,
                "The row identity was already used for different content.",
                409,
                false,
            ),
            Some(LedgerError::Fenced { .. }) => {
                self.logger.warn(&format!(
                    "Chat row mutation encountered a fenced transcript ledger. {:?}",
                    safe_fence_diagnostic(error.as_ref()),
                ));
                DomainError::new(
                    ErrorCode::TRANSCRIPT_UNAVAILABLE,
                    TRANSCRIPT_UNAVAILABLE_MESSAGE,
                    422,
                    false,
                )
            }
            _ => return error,
        };
        mapped.with_cause(error).into()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, future::ready, path::Path, pin::pin};

    use async_trait::async_trait;
    use futures::{
        future::{FutureExt, LocalBoxFuture},
        poll,
    };
    use garcon_base::{domain_error::as_domain_error, errors::NamedError, log::create_logger};
    use garcon_contract::{
        agent_integration::AgentSettingsEnvelope,
        chat_modes::{PermissionMode, ThinkingMode},
        chat_row_contracts::parse_add_chat_row_request,
    };
    use garcon_js::{ManualClock, optional_nullable::OptionalNullable};
    use garcon_ledger::{
        contracts::TranscriptViewStatus,
        service::TranscriptLedgerServiceOptions,
        store::{InitializeViewInput, TranscriptLedgerStore},
    };
    use serde_json::json;
    use tokio::{sync::oneshot, task::LocalSet};

    use super::*;
    use crate::{
        agent_ownership_journal::{
            DecideHandoff, OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
        },
        agent_ownership_journal_format::{
            HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark,
        },
        store::ChatRemovalReason,
    };

    const CHAT: &str = "1000000000000001";

    struct ExistingFixtureView(TranscriptView);

    impl TranscriptViewAdoption for ExistingFixtureView {
        fn ensure<'a>(
            &'a self,
            key: &'a garcon_ledger::store::LedgerKey,
            _signal: Option<TranscriptReadSignal<'a>>,
        ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
            let chat = key.chat_id();
            assert_eq!(chat, CHAT);
            ready(Ok(self.0.clone())).boxed_local()
        }
    }

    struct HeldAdoption(RefCell<Option<oneshot::Receiver<ExecutorResult<TranscriptView>>>>);

    impl TranscriptViewAdoption for HeldAdoption {
        fn ensure<'a>(
            &'a self,
            key: &'a LedgerKey,
            _: Option<TranscriptReadSignal<'a>>,
        ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
            assert_eq!(key.chat_id(), CHAT);
            let release = self.0.borrow_mut().take().unwrap();
            async move { release.await.unwrap() }.boxed_local()
        }
    }

    struct UnusedOwnershipPorts;

    impl OwnershipAgentDirectory for UnusedOwnershipPorts {
        fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
            panic!("appending a row must not reach an executor");
        }
    }

    #[async_trait(?Send)]
    impl OwnershipLedger for UnusedOwnershipPorts {
        async fn delete_chat(&self, _: &str) -> ExecutorResult<()> {
            panic!("appending a row must not delete its ledger");
        }
    }

    async fn open_registry(directory: &Path) -> Rc<ChatRegistry> {
        let session = json!({
            "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
            "projectPath":"/srv/seeded-project","carryOverSegments":[],"nativeSeedReceipt":null,
            "carryOverMigrationQuarantine":null,"parentChatId":null,"lineage":null,
        });
        std::fs::write(
            directory.join("chats.json"),
            json!({"version":6,"sessions":{(CHAT):session}}).to_string(),
        )
        .unwrap();
        ChatRegistry::open(directory).await.unwrap()
    }

    async fn row_service(
        directory: &Path,
        registry: Rc<ChatRegistry>,
        store: Rc<TranscriptLedgerStore>,
        current_view: TranscriptView,
        clock: Rc<ManualClock>,
    ) -> ChatRowService {
        ChatRowService {
            ownership_journal: AgentOwnershipJournal::open(
                directory,
                registry.clone(),
                Rc::new(UnusedOwnershipPorts),
                Rc::new(UnusedOwnershipPorts),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap(),
            registry,
            adoption: Rc::new(ExistingFixtureView(current_view)),
            ledger: Rc::new(TranscriptLedgerService::new(
                store,
                TranscriptLedgerServiceOptions {
                    clock: Some(clock),
                    ..Default::default()
                },
            )),
            chat_mutation_lock: Rc::default(),
            logger: Rc::new(create_logger("chat-row-test")),
        }
    }

    fn row_input() -> AddChatRowRequest {
        parse_add_chat_row_request(&json!({
            "chatId":CHAT,"transcriptViewId":"fixture-view","clientRequestId":"first",
            "clientMessageId":"stable","presentation":{"style":"notice"},
            "format":"plain","disclosure":"expanded","content":"Synthetic row",
        }))
        .unwrap()
    }

    fn fixture_view() -> TranscriptView {
        TranscriptView {
            view_id: transcript_view_id("fixture-view").unwrap(),
            status: TranscriptViewStatus::Current,
            created_at: "2030-01-01T12:00:00.000Z".into(),
            content_start_ordinal: 1,
        }
    }

    async fn managed_without_database(
        directory: &Path,
    ) -> (ChatRowService, Rc<TranscriptLedgerStore>, LedgerKey) {
        let registry = open_registry(directory).await;
        let root = directory.join("transcript-ledgers");
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap(),
        );
        let key = store.register_chat_key(CHAT).unwrap();
        let service = row_service(
            directory,
            registry,
            store.clone(),
            fixture_view(),
            Rc::new(ManualClock::new(1000)),
        )
        .await;
        (service, store, key)
    }

    async fn decide_ownership_transfer(service: &ChatRowService) {
        service
            .ownership_journal
            .decide_handoff(DecideHandoff {
                operation_id: "10000000-0000-4000-8000-000000000001".into(),
                client_request_id: "fixture".into(),
                submitted_target_hash: "a".repeat(64),
                chat_id: CHAT.into(),
                source: HandoffSource {
                    executor_id: OptionalNullable::ABSENT,
                    agent_id: "shell".into(),
                    agent_ownership_epoch: "fixture-epoch".into(),
                },
                target: ResolvedAgentHandoffTarget {
                    executor_id: OptionalNullable::ABSENT,
                    project_path: None,
                    agent_id: "codex".into(),
                    model: "fixture-model".into(),
                    api_provider_id: None,
                    model_endpoint_id: None,
                    model_protocol: None,
                    permission_mode: PermissionMode::Default,
                    thinking_mode: ThinkingMode::Low,
                    agent_settings: AgentSettingsEnvelope {
                        owner_id: "codex".into(),
                        schema_version: 1,
                        values: json!({}).into(),
                    },
                },
                target_agent_ownership_epoch: "target-epoch".into(),
                watermark: TranscriptWatermark {
                    view_id: "fixture-view".into(),
                    ordinal: 0,
                },
            })
            .await
            .unwrap();
        assert!(service.ownership_journal.has_pending(CHAT));
    }

    fn assert_unprobed(store: &TranscriptLedgerStore) {
        let error = store.existing_current_view(CHAT).unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&LedgerAdmissionError::Unprobed));
    }

    fn assert_session_not_found(error: &(dyn Error + 'static)) {
        let domain = as_domain_error(error);
        assert_eq!(
            domain.map(|error| (
                error.status,
                error.code,
                error.message.as_str(),
                error.retryable
            )),
            Some((
                404,
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                false
            )),
            "{error}",
        );
    }

    #[tokio::test]
    async fn managed_target_maps_retired_and_unknown_ledger_keys_to_not_found() {
        LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (service, store, key) = managed_without_database(directory.path()).await;
                let signal = CancellationToken::new();
                let mut delete = pin!(store.delete_chat(&key));
                assert!(poll!(delete.as_mut()).is_pending());
                let retired = store.capture_chat_key(CHAT).unwrap_err();
                assert_eq!(retired.downcast_ref(), Some(&LedgerAdmissionError::Retired));
                let retired = service.target(CHAT, &signal).await.unwrap_err();
                delete.await.unwrap();
                let unknown = store.capture_chat_key(CHAT).unwrap_err();
                assert_eq!(
                    unknown.downcast_ref(),
                    Some(&LedgerAdmissionError::UnknownChat)
                );
                let unknown = service.target(CHAT, &signal).await.unwrap_err();
                assert!(service.registry.has_chat(CHAT));
                assert!(
                    !directory
                        .path()
                        .join("transcript-ledgers")
                        .join(CHAT)
                        .exists()
                );
                service.ledger.drain_managed_for_shutdown().await.unwrap();
                assert_session_not_found(retired.as_ref());
                assert_session_not_found(unknown.as_ref());
            })
            .await;
    }

    #[tokio::test]
    async fn managed_target_maps_deletion_during_adoption_to_not_found() {
        LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (mut service, store, key) = managed_without_database(directory.path()).await;
                let (release, wait) = oneshot::channel();
                service.adoption = Rc::new(HeldAdoption(RefCell::new(Some(wait))));
                let signal = CancellationToken::new();
                let mut target = pin!(service.target(CHAT, &signal));
                assert!(poll!(target.as_mut()).is_pending());
                assert!(
                    service
                        .registry
                        .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                        .unwrap()
                );
                store.delete_chat(&key).await.unwrap();
                release
                    .send(Err(NamedError {
                        name: "TypeError".into(),
                        message: format!("Chat ownership changed while adopting {CHAT}"),
                        code: None,
                    }
                    .into()))
                    .unwrap();
                let error = target.await.unwrap_err();
                assert!(
                    !directory
                        .path()
                        .join("transcript-ledgers")
                        .join(CHAT)
                        .exists()
                );
                service.ledger.drain_managed_for_shutdown().await.unwrap();
                assert_session_not_found(error.as_ref());
            })
            .await;
    }

    async fn managed_add_guard_wins_over_missing_database(ownership: bool, during_probe: bool) {
        let directory = tempfile::tempdir().unwrap();
        let (service, store, _) = managed_without_database(directory.path()).await;
        let signal = CancellationToken::new();
        let mut add = pin!(service.add(row_input(), &signal));
        let apply_guard = || async {
            if ownership {
                decide_ownership_transfer(&service).await;
            } else {
                signal.cancel();
            }
        };
        if during_probe {
            assert!(poll!(add.as_mut()).is_pending());
            assert_unprobed(&store);
            apply_guard().await;
        } else {
            service
                .chat_mutation_lock
                .run_exclusive(
                    &format!("chat:{CHAT}"),
                    || async {
                        assert!(poll!(add.as_mut()).is_pending());
                        apply_guard().await;
                    },
                    None,
                )
                .await
                .unwrap();
        }
        let error = add.await.unwrap_err();
        let probe = store.existing_current_view(CHAT);
        service.ledger.drain_managed_for_shutdown().await.unwrap();
        if ownership {
            assert_eq!(
                as_domain_error(error.as_ref()).map(|error| (error.status, error.code)),
                Some((409, ErrorCode::OWNERSHIP_TRANSFER_PENDING)),
                "{error}"
            );
        } else {
            assert!(error.is::<LockAborted>(), "{error}");
        }
        if during_probe {
            assert_eq!(probe.unwrap(), None);
        } else {
            assert_eq!(
                probe.unwrap_err().downcast_ref(),
                Some(&LedgerAdmissionError::Unprobed)
            );
        }
        assert!(
            !directory
                .path()
                .join("transcript-ledgers")
                .join(CHAT)
                .exists()
        );
    }

    #[tokio::test]
    async fn managed_add_checks_pending_ownership_before_probing() {
        LocalSet::new()
            .run_until(managed_add_guard_wins_over_missing_database(true, false))
            .await;
    }

    #[tokio::test]
    async fn managed_add_checks_cancellation_before_probing() {
        LocalSet::new()
            .run_until(managed_add_guard_wins_over_missing_database(false, false))
            .await;
    }

    #[tokio::test]
    async fn managed_add_rechecks_pending_ownership_after_probing() {
        LocalSet::new()
            .run_until(managed_add_guard_wins_over_missing_database(true, true))
            .await;
    }

    #[tokio::test]
    async fn managed_add_rechecks_cancellation_after_probing() {
        LocalSet::new()
            .run_until(managed_add_guard_wins_over_missing_database(false, true))
            .await;
    }

    #[tokio::test]
    async fn delegated_row_rechecks_authority_after_waiting_for_the_mutation_lock() {
        LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let (service, store, _) = managed_without_database(directory.path()).await;
                let signal = CancellationToken::new();
                let revoked = Rc::new(std::cell::Cell::new(false));
                let authority: AssertAuthority = Rc::new({
                    let revoked = revoked.clone();
                    move || {
                        if revoked.get() {
                            Err(DomainError::new(
                                ErrorCode::CLI_ACCESS_DENIED,
                                "Synthetic revoked grant",
                                403,
                                false,
                            ))
                        } else {
                            Ok(())
                        }
                    }
                });
                let mut append =
                    pin!(service.add_with_authority(row_input(), &signal, Some(authority)));
                service
                    .chat_mutation_lock
                    .run_exclusive(
                        &format!("chat:{CHAT}"),
                        || async {
                            assert!(poll!(append.as_mut()).is_pending());
                            revoked.set(true);
                        },
                        None,
                    )
                    .await
                    .unwrap();
                let error = append.await.unwrap_err();
                assert_eq!(
                    as_domain_error(error.as_ref()).unwrap().code,
                    ErrorCode::CLI_ACCESS_DENIED
                );
                assert_unprobed(&store);
                service.ledger.drain_managed_for_shutdown().await.unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn managed_row_waiting_on_mutation_refuses_deleted_or_retired_chat() {
        tokio::task::LocalSet::new()
            .run_until(async {
                for remove_registry_entry in [true, false] {
                    let directory = tempfile::tempdir().unwrap();
                    let registry = open_registry(directory.path()).await;
                    let root = directory.path().join("transcript-ledgers");
                    let store = Rc::new(
                        TranscriptLedgerStore::new_managed(
                            root.to_str().unwrap(),
                            Default::default(),
                        )
                        .unwrap(),
                    );
                    let key = store.register_chat_key(CHAT).unwrap();
                    let view = store
                        .seed_current_view(
                            &key,
                            InitializeViewInput {
                                view_id: Some(transcript_view_id("fixture-view").unwrap()),
                                content_start_ordinal: 1,
                                rows: &[],
                            },
                        )
                        .await
                        .unwrap();
                    assert!(root.join(CHAT).join("ledger.sqlite").is_file());
                    let service = row_service(
                        directory.path(),
                        registry.clone(),
                        store.clone(),
                        view,
                        Rc::new(ManualClock::new(1000)),
                    )
                    .await;
                    let signal = CancellationToken::new();
                    let mut add = pin!(service.add(row_input(), &signal));
                    service
                        .chat_mutation_lock
                        .run_exclusive(
                            &format!("chat:{CHAT}"),
                            || async {
                                assert!(
                                    poll!(add.as_mut()).is_pending(),
                                    "add must wait after adoption"
                                );
                                if remove_registry_entry {
                                    assert!(
                                        registry
                                            .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                                            .unwrap()
                                    );
                                }
                                store.delete_chat(&key).await.unwrap();
                                assert!(!root.join(CHAT).exists());
                                let retired =
                                    store.probe_existing_pinned(&key).await.err().unwrap();
                                assert_eq!(
                                    retired.downcast_ref(),
                                    Some(&LedgerAdmissionError::Retired)
                                );
                            },
                            None,
                        )
                        .await
                        .unwrap();

                    let error = add.await.unwrap_err();
                    assert!(!root.join(CHAT).exists());
                    assert_eq!(registry.has_chat(CHAT), !remove_registry_entry);
                    assert_session_not_found(error.as_ref());

                    if !remove_registry_entry {
                        let missing = store.capture_chat_key(CHAT).unwrap_err();
                        assert_eq!(
                            missing.downcast_ref(),
                            Some(&LedgerAdmissionError::UnknownChat)
                        );
                        let unknown = service.add(row_input(), &signal).await.unwrap_err();
                        assert_session_not_found(unknown.as_ref());
                        assert!(!root.join(CHAT).exists());
                    }
                    service.ledger.drain_managed_for_shutdown().await.unwrap();
                }
            })
            .await;
    }

    #[tokio::test]
    async fn registered_row_with_no_database_keeps_the_uninitialized_error_without_managed_creation()
     {
        tokio::task::LocalSet::new().run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let registry = open_registry(directory.path()).await;
            let root = directory.path().join("transcript-ledgers");
            let store = Rc::new(TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap());
            store.register_chat_key(CHAT).unwrap();
            let service = row_service(directory.path(), registry, store, fixture_view(), Rc::new(ManualClock::new(1000))).await;
            assert!(!root.join(CHAT).exists());
            let error = service.add(row_input(), &CancellationToken::new()).await.unwrap_err();
            assert!(matches!(error.downcast_ref::<LedgerError>(), Some(LedgerError::ViewNotInitialized { chat_id }) if chat_id == CHAT), "{error}");
            assert!(!root.join(CHAT).exists(), "existing-only add created a directory");
            service.ledger.drain_managed_for_shutdown().await.unwrap();
        }).await;
    }

    #[tokio::test]
    async fn duplicate_rows_reuse_the_durable_ordinal_and_stale_or_conflicting_writes_do_not_append()
     {
        tokio::task::LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let registry = open_registry(directory.path()).await;
                let store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        &directory
                            .path()
                            .join("transcript-ledgers")
                            .to_string_lossy(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let current_view = store
                    .seed_view_for_test(
                        CHAT,
                        InitializeViewInput {
                            view_id: Some(transcript_view_id("fixture-view").unwrap()),
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .await
                    .unwrap();
                let clock = Rc::new(ManualClock::new(1000));
                let service = row_service(
                    directory.path(),
                    registry,
                    store.clone(),
                    current_view,
                    clock.clone(),
                )
                .await;
                let signal = CancellationToken::new();
                assert_eq!(
                    service
                        .target(CHAT, &signal)
                        .await
                        .unwrap()
                        .transcript_view_id,
                    "fixture-view"
                );
                let input = row_input();
                let first = service.add(input.clone(), &signal).await.unwrap();
                assert_eq!(first.status, AddChatRowStatus::Appended);
                assert_eq!(first.ordinal, 1);
                clock.advance(1000);
                let mut next = input.clone();
                next.client_request_id = "duplicate".into();
                let second = service.add(next.clone(), &signal).await.unwrap();
                assert_eq!(second.status, AddChatRowStatus::Duplicate);
                assert_eq!(second.client_request_id, "duplicate");
                assert_eq!(second.ordinal, first.ordinal);
                assert_eq!(second.timestamp, first.timestamp);
                next.content = "Different row".into();
                let conflict = service.add(next, &signal).await.unwrap_err();
                let conflict = as_domain_error(conflict.as_ref()).unwrap();
                assert_eq!(conflict.code, ErrorCode::IDEMPOTENCY_CONFLICT);
                assert_eq!(
                    conflict.message,
                    "The row identity was already used for different content."
                );
                let mut stale = input.clone();
                stale.transcript_view_id = "stale".into();
                let error = service.add(stale, &signal).await.unwrap_err();
                let stale = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(stale.code, ErrorCode::STALE_TRANSCRIPT_VIEW);
                assert_eq!(
                    stale.message,
                    "The transcript changed before the row was added."
                );
                signal.cancel();
                let mut cancelled = input;
                cancelled.client_message_id = "would-append".into();
                assert!(
                    service
                        .add(cancelled, &signal)
                        .await
                        .unwrap_err()
                        .is::<LockAborted>()
                );
                let head = store
                    .with_pin_for_test(CHAT, |pinned| pinned.high_watermark(CHAT))
                    .await
                    .unwrap();
                assert_eq!(head.ordinal, 1);
            })
            .await;
    }
}
