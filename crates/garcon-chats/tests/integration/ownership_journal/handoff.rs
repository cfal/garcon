use garcon_base::{
    json_file_store::testing::fail_directory_sync, reference_retention::RetainReferences,
};
use garcon_chats::{
    agent_ownership_journal::{HandoffConfirmationRequired, HandoffStatus},
    agent_ownership_journal_format::AgentHandoffIntent,
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistryProjectPathUpdate, ProjectMoveRetry, RegistryError},
};
use garcon_contract::{
    error_codes::ErrorCode,
    transcript_seed::{NativeSeedPlacement, NativeSeedReceiptInput, create_native_seed_receipt},
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::domain_error::DomainError;

use super::*;

async fn run_handoff(scenario: impl Future<Output = ()>) {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(15), scenario))
        .await
        .unwrap();
}

fn project_move(previous: &str, next: &str) -> ChatRegistryProjectPathUpdate {
    ChatRegistryProjectPathUpdate {
        path: ChatProjectPathUpdatedPayload {
            chat_id: A.into(),
            previous_project_path: previous.into(),
            project_path: next.into(),
            effective_project_key: next.into(),
        },
        native_session: OptionalNullable::ABSENT,
    }
}

#[tokio::test]
async fn handoff_retires_unconfirmed_project_move_only_when_published() {
    run_handoff(async {
        for fault in [
            None,
            Some(InstallFault::BeforeRename),
            Some(InstallFault::DirectorySync),
        ] {
            let source = "/workspace/project";
            let stale = "/workspace/stale";
            let mut pending =
                PendingHandoff::decide_after(decision(A), async |registry, writer| {
                    writer.fault.set(Some(InstallFault::DirectorySync));
                    assert!(matches!(
                        registry.update_project_path(A, project_move(source, stale)).await,
                        Err(RegistryError::Write(error)) if error.renamed
                    ));
                    writer.fault.set(None);
                })
                .await;
            let registry = pending.registry.clone();
            let paths = Rc::new(RefCell::new(Vec::new()));
            let sink = paths.clone();
            let _subscription = registry.subscribe(Rc::new(move |event| {
                if let RegistryEvent::ChatProjectPathUpdated(path) = event {
                    sink.borrow_mut().push(path.project_path.clone());
                }
                Ok(())
            }));
            let receipt = registry.pending_project_move(A).unwrap();
            assert_eq!(
                pending.disk().await.get_chat(A).unwrap().project_path,
                stale
            );
            if let Some(fault) = fault {
                pending.failed_confirmation(fault).await;
                pending.writer.fault.set(None);
                if fault == InstallFault::BeforeRename {
                    assert_source(&registry);
                    assert!(registry.pending_project_move(A).is_some());
                    assert_eq!(registry.get_chat(A).unwrap().project_path, stale);
                } else {
                    assert_target(&registry, &pending.intent);
                    assert!(registry.pending_project_move(A).is_none());
                    assert!(registry.chat_ownership(A, EXECUTOR).is_none());
                    registry.flush().await.unwrap();
                    assert!(registry.chat_ownership(A, EXECUTOR).is_some());
                }
            }
            pending.confirm().await;
            assert!(registry.pending_project_move(A).is_none());
            pending.discharge().await;
            assert!(matches!(
                registry
                    .reconcile_project_receipt(A, receipt, source, stale, None)
                    .await,
                ProjectMoveRetry::Stale
            ));
            assert!(paths.borrow().is_empty());
            let next = "/worker/next";
            registry
                .update_project_path(A, project_move("/worker/project", next))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(paths.borrow().as_slice(), [next]);
            assert_eq!(pending.disk().await.get_chat(A).unwrap().project_path, next);
        }
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_restart_without_retry_recovers_once() {
    run_handoff(async {
        let pending = PendingHandoff::new().await;
        pending.fail_with_tags(InstallFault::BeforeRename).await;
        pending.recover_from_source().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_retry_keeps_handoff_until_durable_installation() {
    run_handoff(async {
        let pending = PendingHandoff::same_executor().await;
        pending.fail_with_tags(InstallFault::BeforeRename).await;
        pending.match_target_in_memory().await;
        pending
            .failed_confirmation(InstallFault::BeforeRename)
            .await;
        pending.refuse_completion().await;
        pending.recover_from_source().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_matching_memory_requires_confirmation() {
    run_handoff(async {
        let pending = PendingHandoff::matching_in_memory().await;
        pending
            .failed_confirmation(InstallFault::BeforeRename)
            .await;
        pending.refuse_completion().await;
        pending.recover_from_source().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_direct_completion_requires_confirmation() {
    run_handoff(async {
        let pending = PendingHandoff::matching_in_memory().await;
        pending.writer.fault.set(Some(InstallFault::BeforeRename));
        pending.refuse_completion().await;
        pending.recover_from_source().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_matching_memory_confirms_before_completion() {
    run_handoff(async {
        let mut pending = PendingHandoff::matching_in_memory().await;
        let binding = pending.journal.capture_handoff(&pending.intent).unwrap();
        assert_eq!(
            binding.status(),
            HandoffStatus::Pending(HandoffPhase::CommitDecided)
        );
        let mut changed = pending.intent.clone();
        changed.watermark.ordinal += 1;
        let Err(error) = pending.journal.capture_handoff(&changed) else {
            panic!("captured a different watermark");
        };
        assert_stale(error.as_ref());
        let prior = pending.writer.confirmed.get();
        pending.confirm().await;
        assert_eq!(
            binding.status(),
            HandoffStatus::Pending(HandoffPhase::RegistryCommitted)
        );
        assert!(pending.writer.confirmed.get() > prior);
        assert_eq!(pending.disk().await.get_chat(A).unwrap().tags, ["later"]);
        pending.discharge().await;
        assert_eq!(binding.status(), HandoffStatus::Discharged);
        pending.change_model("later").unwrap();
        assert_eq!(binding.status(), HandoffStatus::Discharged);
        let error = binding.complete().await.unwrap_err();
        assert_stale(error.as_ref());
        pending.replace_with_matching_owner();
        assert_eq!(binding.status(), HandoffStatus::Displaced);
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_registry_sync_failure_keeps_decision_across_restart() {
    run_handoff(async {
        let pending = PendingHandoff::new().await;
        pending
            .failed_confirmation(InstallFault::DirectorySync)
            .await;
        assert_target(pending.disk().await.as_ref(), &pending.intent);
        assert_target(&pending.registry, &pending.intent);

        let mut reopened = pending.restart().await;
        reopened.require_install_before_phase();
        assert_target(&reopened.registry, &reopened.intent);
        reopened.confirm().await;
        reopened.discharge().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_matching_confirmation_retries_after_directory_sync_failure() {
    run_handoff(async {
        let mut pending = PendingHandoff::matching_in_memory().await;
        pending
            .failed_confirmation(InstallFault::DirectorySync)
            .await;
        assert_target(pending.disk().await.as_ref(), &pending.intent);
        assert_target(&pending.registry, &pending.intent);
        pending.retry_unconfirmed().await;
        assert_eq!(pending.disk().await.get_chat(A).unwrap().tags, ["later"]);
        pending.discharge().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_failed_confirmations_then_healthy_roll_forward() {
    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        pending
            .failed_confirmation(InstallFault::DirectorySync)
            .await;
        assert_target(pending.disk().await.as_ref(), &pending.intent);
        assert_target(&pending.registry, &pending.intent);
        pending.retry_unconfirmed().await;
        assert!(pending.disk().await.get_chat(A).unwrap().tags.is_empty());
        pending.discharge().await;
    })
    .await;

    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let _subscriptions = [0, 1].map(|index| {
            let notifications = notifications.clone();
            pending.registry.subscribe(Rc::new(move |event| {
                if let RegistryEvent::ChatScriptAuthorityUpdated(id) = event {
                    assert_eq!(id.as_str(), A);
                    notifications.borrow_mut().push(index);
                    if index == 0 {
                        return Err(io::Error::other("authority listener failed").into());
                    }
                }
                Ok(())
            }))
        });
        let source = pending.registry.script_policy(A).unwrap();
        pending.fail_with_tags(InstallFault::DirectorySync).await;
        assert_eq!(*notifications.borrow(), [0, 1]);
        pending.retry_unconfirmed().await;
        assert_eq!(pending.disk().await.get_chat(A).unwrap().tags, ["later"]);
        assert_eq!(*notifications.borrow(), [0, 1]);
        let target = pending.registry.script_policy(A).unwrap();
        assert!(target.revision > source.revision);
        assert_eq!(
            target.agent_ownership_epoch,
            pending.intent.target.agent_ownership_epoch
        );
        pending.discharge().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_phase_failure_recovers_installed_target() {
    run_handoff(async {
        let pending = PendingHandoff::new().await;
        pending.require_install_before_phase();
        let _subscription = pending.registry.subscribe(Rc::new(|event| {
            if matches!(event, RegistryEvent::ChatScriptAuthorityUpdated(_)) {
                return Err(io::Error::other("authority listener failed").into());
            }
            Ok(())
        }));
        pending.phases.writes.faults.borrow_mut().push_back(false);
        let result = pending.journal.apply_handoff_decision(HANDOFF).await;
        assert_journal_write_rejected(result);
        assert!(pending.phases.writes.faults.borrow().is_empty());
        let mut expected: serde_json::Value = from_str(&pending.decision_bytes).unwrap();
        expected["ownershipIntents"][0]["phase"] = json!("registry-committed");
        let candidates = pending.phases.writes.candidates.borrow().clone();
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            from_str::<serde_json::Value>(&candidates[1]).unwrap(),
            expected
        );
        assert_eq!(pending.writer.confirmed.get(), 2);
        assert_target(pending.disk().await.as_ref(), &pending.intent);
        pending.check_decision().await;
        let mut reopened = pending.restart().await;
        reopened.require_install_before_phase();
        reopened.confirm().await;
        reopened.discharge().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_repeated_removal_failure_preserves_committed_target() {
    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        pending.confirm().await;
        pending.reject_removal().await;
        pending = pending.restart().await;
        assert_target(&pending.registry, &pending.intent);
        pending.writer.fault.set(Some(InstallFault::BeforeRename));
        pending.reject_removal().await;
        pending.confirm().await;
        pending.discharge().await;
        assert!(pending.writer.failures.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_concurrent_completion_has_one_winner() {
    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        pending.confirm().await;
        let before = pending.phases.writes.candidates.borrow().len();
        let (started, release) = pending.phases.writes.hold_candidate(1);
        let first = pending.journal.complete_handoff(HANDOFF);
        tokio::pin!(first);
        tokio::select! {
            held = started => held.unwrap(),
            result = &mut first => panic!("completion before gate {result:?}"),
        }
        assert_eq!(pending.phases.writes.candidates.borrow().len(), 3);
        pending.check_decision().await;
        pending.assert_completion_busy();
        pending.assert_removal_references();
        release.send(()).unwrap();
        first.await.unwrap();
        pending.check_one_removal(before).await;
        assert_eq!(pending.phases.writes.candidates.borrow().len(), 3);
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_dropped_phase_waiter_preserves_fence() {
    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        pending.require_install_before_phase();
        pending
            .drop_during_retry(pending.journal.apply_handoff_decision(HANDOFF))
            .await;
        pending.intent.phase = HandoffPhase::RegistryCommitted;
        assert_protected(&pending.journal, &pending.intent);
        pending.decision_bytes = read(pending.root.path()).await;
        let reopened = pending.reopen_after_journal_drain().await;
        reopened.discharge().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_dropped_removal_waiter_preserves_fence() {
    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        pending.confirm().await;
        pending
            .drop_during_retry(pending.journal.complete_handoff(HANDOFF))
            .await;
        pending.check_discharged().await;
    })
    .await;
}

#[tokio::test]
async fn registry_outcomes_matching_owner_cannot_discharge_stale_configuration() {
    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        pending.confirm().await;
        pending.change_model("stale").unwrap();
        let stale = pending.registry.get_chat(A).unwrap();
        assert_eq!(
            stale.agent_ownership_epoch,
            pending.intent.target.agent_ownership_epoch
        );
        assert_eq!(stale.agent_id, pending.intent.target.execution.agent_id);
        assert_eq!(
            stale.executor_id,
            pending.intent.target.execution.executor_id
        );
        assert_ne!(stale.model, pending.intent.target.execution.model);
        assert_target(pending.disk().await.as_ref(), &pending.intent);
        pending.refuse_completion().await;
        let reopened = pending.restart().await;
        assert_target(&reopened.registry, &reopened.intent);
        reopened.discharge().await;
    })
    .await;

    run_handoff(async {
        let mut pending = PendingHandoff::same_executor().await;
        pending.confirm().await;
        let binding = pending.journal.capture_handoff(&pending.intent).unwrap();
        let (started, release) = pending.hold_registry();
        let mut flush = std::pin::pin!(pending.registry.flush());
        tokio::select! {
            held = started => assert_eq!(held.unwrap(), pending.intent.target.execution.model),
            result = &mut flush => panic!("flush before gate {result:?}"),
        }
        let mut completion = std::pin::pin!(binding.complete());
        assert!(futures::poll!(&mut completion).is_pending());
        pending.assert_completion_busy();
        pending.replace_with_matching_owner();
        assert_eq!(binding.status(), HandoffStatus::Displaced);
        release.send(()).unwrap();
        flush.await.unwrap();
        let error = completion.await.unwrap_err();
        let Some(RegistryError::Domain(error)) = error.downcast_ref::<RegistryError>() else {
            panic!("expected displaced ownership, got {error:?}");
        };
        assert_stale(error);
        pending.check_decision().await;
        assert_eq!(pending.phases.writes.candidates.borrow().len(), 2);
    })
    .await;

    run_handoff(async {
        let mut pending = PendingHandoff::new().await;
        pending.confirm().await;
        for fault in [None, Some(InstallFault::DirectorySync)] {
            assert_confirmation_required(pending.complete_during_flush(fault).await);
            let writes = pending.writer.confirmed.get();
            pending.writer.fault.set(None);
            pending.confirm().await;
            assert!(pending.writer.confirmed.get() > writes);
        }
        let before = pending.phases.writes.candidates.borrow().len();
        pending
            .complete_during_flush(Some(InstallFault::BeforeRename))
            .await
            .unwrap();
        pending.check_one_removal(before).await;
    })
    .await;
}

#[derive(Default)]
struct ObservedLease {
    start: Cell<Option<usize>>,
    inherited_on_removal: RefCell<Vec<String>>,
}

#[derive(Default)]
struct JournalWriter {
    successful_attempt: Cell<usize>,
    executor_lease: ObservedLease,
    provider_lease: ObservedLease,
    expected_install: RefCell<Option<(Rc<InstallWriter>, AgentHandoffIntent)>>,
    writes: FaultWriter,
}

impl JournalWriter {
    fn retain(self: &Rc<Self>, lease: fn(&Self) -> &ObservedLease) -> RetainReferences {
        let writer = self.clone();
        Rc::new(move |next, inherited| {
            let start = writer.writes.candidates.borrow().len();
            let active = lease(&writer);
            assert!(active.start.replace(Some(start)).is_none());
            if next.is_empty() {
                active.inherited_on_removal.replace(inherited.to_vec());
            }
            let writer = writer.clone();
            Ok(ReferenceLease::new(move || lease(&writer).start.set(None)))
        })
    }

    fn leases(&self) -> (Option<usize>, Option<usize>) {
        (
            self.executor_lease.start.get(),
            self.provider_lease.start.get(),
        )
    }
}

#[async_trait(?Send)]
impl OwnershipJournalWriter for JournalWriter {
    async fn write(
        &self,
        path: &Path,
        journal: &AgentOwnershipJournalFileV5,
    ) -> Result<(), RegistryWriteFailure> {
        if let Some((writer, intent)) = self.expected_install.take() {
            assert_target_entry(writer.last_confirmed.take().unwrap(), &intent);
        }

        let attempt = self.writes.candidates.borrow().len() + 1;
        let leases = self.leases();
        self.writes.write(path, journal).await?;
        assert_eq!(self.leases(), leases);
        self.successful_attempt.set(attempt);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallFault {
    BeforeRename,
    DirectorySync,
}

type InstallGate = (oneshot::Sender<String>, oneshot::Receiver<()>);

#[derive(Default)]
struct InstallWriter {
    last_confirmed: RefCell<Option<ChatRegistryEntry>>,
    fault: Cell<Option<InstallFault>>,
    failures: RefCell<Vec<InstallFault>>,
    confirmed: Cell<usize>,
    gate: RefCell<Option<InstallGate>>,
}

#[async_trait(?Send)]
impl RegistryWriter for InstallWriter {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        let gate = self.gate.take();
        if let Some((entered, release)) = gate {
            entered
                .send(snapshot.lookup(A).unwrap().1.model.clone())
                .unwrap();
            release.await.unwrap();
        }
        let Some(fault) = self.fault.get() else {
            RegistryWriter::write(&JsonFileStore::default(), path, snapshot).await?;
            self.last_confirmed
                .replace(Some(snapshot.lookup(A).unwrap().1.clone()));
            self.confirmed.set(self.confirmed.get() + 1);
            return Ok(());
        };
        let error = match fault {
            InstallFault::BeforeRename => {
                RegistryWriteFailure::new(false, Box::new(io::Error::other("registry unavailable")))
            }
            InstallFault::DirectorySync => {
                let _scope = fail_directory_sync(path.parent().unwrap());
                RegistryWriter::write(&JsonFileStore::default(), path, snapshot)
                    .await
                    .unwrap_err()
            }
        };
        assert_eq!(error.renamed, fault == InstallFault::DirectorySync);
        self.failures.borrow_mut().push(fault);
        Err(error)
    }
}

fn source_native() -> AgentNativeSessionRef {
    AgentNativeSessionRef {
        owner_id: "codex".into(),
        schema_version: 1,
        value: Opaque::from_value(json!({"id":"fixture-session"})),
    }
}

fn source_receipt() -> garcon_contract::transcript_seed::NativeSeedReceipt {
    create_native_seed_receipt(NativeSeedReceiptInput {
        agent_session_id: "fixture-session",
        placement: NativeSeedPlacement::UserPrefix,
        prefix: "synthetic context",
        format: None,
    })
    .unwrap()
}

fn assert_source(registry: &ChatRegistry) {
    let entry = registry.get_chat(A).unwrap();
    assert_eq!(entry.agent_ownership_epoch, "source-epoch");
    assert_eq!(entry.agent_session_id.as_deref(), Some("fixture-session"));
    assert_eq!(entry.native_session, Some(source_native()));
    assert_eq!(entry.native_seed_receipt, Some(source_receipt()));
    assert!(!registry.references_api_provider("fixture-provider"));
}

fn assert_protected(journal: &AgentOwnershipJournal, intent: &AgentHandoffIntent) {
    assert_eq!(journal.pending_handoffs(), std::slice::from_ref(intent));
    assert!(journal.has_pending(A));
    assert!(journal.references_api_provider("fixture-provider"));
    for id in [
        intent.source.executor_id.as_deref().unwrap_or("local"),
        EXECUTOR,
    ] {
        assert!(journal.references_executor(id));
        assert!(journal.blocks_executor_removal(id));
    }
}

fn assert_target(registry: &ChatRegistry, intent: &AgentHandoffIntent) {
    assert_target_entry(registry.get_chat(A).unwrap(), intent);
    assert!(registry.references_api_provider("fixture-provider"));
}

fn assert_target_entry(entry: ChatRegistryEntry, intent: &AgentHandoffIntent) {
    let target = &intent.target.execution;
    assert_eq!(entry.agent_id, target.agent_id);
    assert_eq!(entry.executor_id, target.executor_id);
    assert_eq!(
        entry.agent_ownership_epoch,
        intent.target.agent_ownership_epoch
    );
    assert_eq!(Some(&entry.project_path), target.project_path.as_ref());
    assert_eq!(entry.api_provider_id, target.api_provider_id);
    assert_eq!(entry.model_endpoint_id, target.model_endpoint_id);
    assert_eq!(entry.model_protocol, target.model_protocol);
    assert_eq!(entry.model, target.model);
    assert_eq!(entry.permission_mode, target.permission_mode);
    assert_eq!(entry.thinking_mode, target.thinking_mode);
    assert_eq!(
        entry.agent_settings_by_id.get(&target.agent_id),
        Some(&target.agent_settings)
    );
    assert!(
        entry.agent_session_id.is_none()
            && entry.native_session.is_none()
            && entry.native_seed_receipt.is_none()
    );
    assert_eq!(
        entry.pending_preamble_boundary,
        Some(PendingPreambleBoundary::AgentSwitch {
            ownership_epoch: intent.target.agent_ownership_epoch.clone(),
        })
    );
}

fn match_in_memory(registry: &Rc<ChatRegistry>, intent: &AgentHandoffIntent) {
    let target = &intent.target.execution;
    let mut settings = registry.get_chat(A).unwrap().agent_settings_by_id;
    settings.insert(target.agent_id.clone(), target.agent_settings.clone());
    let epoch = &intent.target.agent_ownership_epoch;
    registry
        .update_chat(
            A,
            ChatRegistryPatch {
                agent_id: Some(target.agent_id.clone()),
                agent_ownership_epoch: Some(epoch.clone()),
                agent_session_id: Some(None),
                native_session: Some(None),
                native_seed_receipt: Some(None),
                pending_preamble_boundary: Some(Some(PendingPreambleBoundary::AgentSwitch {
                    ownership_epoch: epoch.clone(),
                })),
                agent_settings_by_id: Some(settings),
                model: Some(target.model.clone()),
                permission_mode: Some(target.permission_mode),
                thinking_mode: Some(target.thinking_mode),
                api_provider_id: Some(target.api_provider_id.clone()),
                model_endpoint_id: Some(target.model_endpoint_id.clone()),
                model_protocol: Some(target.model_protocol),
                tags: Some(vec!["later".into()]),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_target(registry, intent);
}

struct PendingHandoff {
    root: tempfile::TempDir,
    registry: Rc<ChatRegistry>,
    journal: Rc<AgentOwnershipJournal>,
    writer: Rc<InstallWriter>,
    phases: Rc<JournalWriter>,
    intent: AgentHandoffIntent,
    decision_bytes: String,
}

fn assert_transfer_pending(error: &DomainError) {
    assert_eq!(error.code, ErrorCode::OWNERSHIP_TRANSFER_PENDING);
    assert_eq!(error.status, 409);
    assert!(error.retryable);
}

fn assert_stale(error: &(dyn Error + 'static)) {
    assert_eq!(
        as_domain_error(error).unwrap().code,
        ErrorCode::STALE_CHAT_OWNERSHIP
    );
}

fn assert_confirmation_required(result: Result<(), BoxError>) {
    assert!(result.unwrap_err().is::<HandoffConfirmationRequired>());
}

fn assert_registry_write_rejected<T: std::fmt::Debug>(
    result: Result<T, BoxError>,
    fault: InstallFault,
) {
    let error = result.unwrap_err();
    let Some(RegistryError::Write(failure)) = error.downcast_ref::<RegistryError>() else {
        panic!("expected a registry write failure, got {error:?}");
    };
    assert_eq!(failure.renamed, fault == InstallFault::DirectorySync);
}

fn assert_journal_write_rejected<T: std::fmt::Debug>(result: Result<T, BoxError>) {
    let error = result.as_ref().unwrap_err();
    let failure = error
        .downcast_ref::<RegistryWriteFailure>()
        .expect("expected journal write failure");
    assert!(!failure.renamed);
    assert_handoff_rejected(result);
}

fn assert_handoff_rejected<T>(result: Result<T, BoxError>) {
    let Err(error) = result else {
        panic!("handoff unexpectedly succeeded");
    };
    let mut cause = Some(error.as_ref());
    while let Some(current) = cause {
        assert!(
            !current.is::<tokio::task::JoinError>()
                && !matches!(
                    current.downcast_ref::<RegistryError>(),
                    Some(RegistryError::Task(_))
                ),
            "handoff task failed: {error:?}"
        );
        assert_ne!(
            as_domain_error(current).map(|domain| domain.code),
            Some(ErrorCode::OWNERSHIP_TRANSFER_PENDING),
            "unexpected action still in progress: {error:?}"
        );
        cause = current.source();
    }
}

impl PendingHandoff {
    async fn open_registry(
        root: &tempfile::TempDir,
        writer: &Rc<InstallWriter>,
    ) -> Rc<ChatRegistry> {
        ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                writer: writer.clone(),
                save_delay: Duration::from_secs(3600),
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }

    async fn open_journal(
        root: &tempfile::TempDir,
        registry: &Rc<ChatRegistry>,
        phases: &Rc<JournalWriter>,
    ) -> Rc<AgentOwnershipJournal> {
        AgentOwnershipJournal::open(
            root.path(),
            registry.clone(),
            Rc::new(Directory::default()),
            Rc::new(Ledger::default()),
            Rc::new(|_| true),
            OwnershipJournalOptions {
                writer: phases.clone(),
                retain_executor_references: Some(phases.retain(|writer| &writer.executor_lease)),
                retain_provider_references: Some(phases.retain(|writer| &writer.provider_lease)),
                ..Default::default()
            },
        )
        .await
        .unwrap()
    }

    fn require_install_before_phase(&self) {
        self.phases
            .expected_install
            .replace(Some((self.writer.clone(), self.intent.clone())));
    }

    async fn new() -> Self {
        Self::decide(decision(A)).await
    }

    async fn same_executor() -> Self {
        let mut request = decision(A);
        request.source.executor_id = OptionalNullable::some(EXECUTOR.into());
        request.target.project_path = Some("/workspace/project".into());
        Self::decide(request).await
    }

    async fn matching_in_memory() -> Self {
        let pending = Self::same_executor().await;
        pending.match_target_in_memory().await;
        pending
    }

    async fn match_target_in_memory(&self) {
        match_in_memory(&self.registry, &self.intent);
        self.check_decision().await;
        assert_source(self.disk().await.as_ref());
    }

    async fn decide(request: DecideHandoff) -> Self {
        Self::decide_after(request, async |_, _| {}).await
    }

    async fn decide_after(
        mut request: DecideHandoff,
        before: impl AsyncFnOnce(&Rc<ChatRegistry>, &Rc<InstallWriter>),
    ) -> Self {
        let root = workspace();
        let writer = Rc::new(InstallWriter::default());
        let registry = Self::open_registry(&root, &writer).await;
        request.target.agent_settings.values = Opaque::from_value(json!({"sample":true}));
        add(
            &registry,
            A,
            request.source.executor_id.as_deref(),
            "source-epoch",
        );
        registry
            .update_chat(
                A,
                ChatRegistryPatch {
                    native_session: Some(Some(source_native())),
                    native_seed_receipt: Some(Some(source_receipt())),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        registry.flush().await.unwrap();
        assert_source(&registry);
        assert_source(&ChatRegistry::open(root.path()).await.unwrap());
        let phases = Rc::new(JournalWriter::default());
        let journal = Self::open_journal(&root, &registry, &phases).await;
        before(&registry, &writer).await;
        let intent = journal.decide_handoff(request).await.unwrap();
        assert_eq!(intent.phase, HandoffPhase::CommitDecided);
        let decision_bytes = read(root.path()).await;
        let pending = Self {
            root,
            registry,
            journal,
            writer,
            phases,
            intent,
            decision_bytes,
        };
        pending.check_decision().await;
        pending
    }

    async fn disk(&self) -> Rc<ChatRegistry> {
        ChatRegistry::open(self.root.path()).await.unwrap()
    }

    async fn check_decision(&self) {
        assert_protected(&self.journal, &self.intent);
        assert_eq!(read(self.root.path()).await, self.decision_bytes);
        let disk = self.disk().await;
        let reopened = open_offline_journal(self.root.path(), disk).await;
        assert_protected(&reopened, &self.intent);
    }

    async fn restart(self) -> Self {
        self.journal.drain().await;
        self.reopen_after_journal_drain().await
    }

    async fn recover_from_source(self) {
        let mut pending = self.restart().await;
        assert_source(&pending.registry);
        pending.confirm().await;
        pending.discharge().await;
    }

    async fn reopen_after_journal_drain(mut self) -> Self {
        self.registry.drain().await;
        self.writer = Rc::new(InstallWriter::default());
        self.phases = Rc::new(JournalWriter::default());
        self.registry = Self::open_registry(&self.root, &self.writer).await;
        self.journal = Self::open_journal(&self.root, &self.registry, &self.phases).await;
        self.check_decision().await;
        self
    }

    fn hold_registry(&self) -> (oneshot::Receiver<String>, oneshot::Sender<()>) {
        let (entered, started) = oneshot::channel();
        let (release, proceed) = oneshot::channel();
        self.writer.gate.replace(Some((entered, proceed)));
        (started, release)
    }

    fn add_tag(&self) {
        self.registry
            .update_chat(
                A,
                ChatRegistryPatch {
                    tags: Some(vec!["later".into()]),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(self.registry.get_chat(A).unwrap().tags, ["later"]);
    }

    async fn fail_with_tags(&self, fault: InstallFault) {
        self.writer.fault.set(Some(fault));
        let (started, release) = self.hold_registry();
        let source = self.registry.get_chat(A).unwrap();
        let mut first = std::pin::pin!(self.journal.apply_handoff_decision(HANDOFF));
        tokio::select! {
            held = started => assert_eq!(held.unwrap(), self.intent.target.execution.model),
            result = &mut first => panic!("handoff exited before registry write {result:?}"),
        }
        assert_eq!(self.registry.get_chat(A).unwrap(), source);
        let removal = self
            .registry
            .remove_chat(A, garcon_chats::store::ChatRemovalReason::UserDeletion);
        let Err(RegistryError::Domain(error)) = removal else {
            panic!("removal crossed an active handoff: {removal:?}");
        };
        assert_transfer_pending(&error);
        let phased = self
            .registry
            .update_chat_phased(
                A,
                ChatRegistryPatch {
                    model: Some("stale".into()),
                    ..Default::default()
                },
            )
            .await;
        let Err(RegistryError::Domain(error)) = phased else {
            panic!("phased update crossed an active handoff: {phased:?}");
        };
        assert_transfer_pending(&error);
        self.add_tag();
        release.send(()).unwrap();
        assert_registry_write_rejected(first.await, fault);
        assert_eq!(*self.writer.failures.borrow(), [fault]);
        assert_eq!(self.registry.get_chat(A).unwrap().tags, ["later"]);
        if fault == InstallFault::BeforeRename {
            assert_source(&self.registry);
            assert_source(self.disk().await.as_ref());
        } else {
            assert_target(&self.registry, &self.intent);
            assert_target(self.disk().await.as_ref(), &self.intent);
            assert!(self.registry.chat_ownership(A, EXECUTOR).is_none());
            assert!(self.registry.script_policy(A).is_none());
        }
        self.check_decision().await;
    }

    async fn refuse_completion(&self) {
        let attempts = self.phases.writes.candidates.borrow().len();
        assert_confirmation_required(self.journal.complete_handoff(HANDOFF).await);
        assert_eq!(self.phases.writes.candidates.borrow().len(), attempts);
        self.check_decision().await;
    }

    async fn failed_confirmation(&self, fault: InstallFault) {
        self.writer.fault.set(Some(fault));
        let prior = self.writer.failures.borrow().len();
        let result = self.journal.apply_handoff_decision(HANDOFF).await;
        self.check_decision().await;
        assert_registry_write_rejected(result, fault);
        assert_eq!(self.writer.failures.borrow()[prior..], [fault]);
    }

    async fn retry_unconfirmed(&mut self) {
        for _ in 0..2 {
            self.failed_confirmation(InstallFault::BeforeRename).await;
            assert_target(self.disk().await.as_ref(), &self.intent);
        }
        self.refuse_completion().await;
        let prior = self.writer.confirmed.get();
        self.writer.fault.set(None);
        self.confirm().await;
        assert!(self.writer.confirmed.get() > prior);
    }

    async fn confirm(&mut self) {
        let applied = self.journal.apply_handoff_decision(HANDOFF).await.unwrap();
        let disk = self.disk().await;
        assert!(self.phases.expected_install.borrow().is_none());
        assert_eq!(applied.entry, self.registry.get_chat(A).unwrap());
        self.intent.phase = HandoffPhase::RegistryCommitted;
        assert_protected(&self.journal, &self.intent);
        assert_target(&self.registry, &self.intent);
        assert_target(&disk, &self.intent);
        assert_protected(
            open_offline_journal(self.root.path(), disk).await.as_ref(),
            &self.intent,
        );
        self.decision_bytes = read(self.root.path()).await;
    }

    fn assert_removal_references(&self) {
        let executors = self.phases.executor_lease.inherited_on_removal.take();
        for id in [
            self.intent.source.executor_id.as_deref().unwrap_or("local"),
            EXECUTOR,
        ] {
            assert!(executors.iter().any(|inherited| inherited == id));
        }
        let providers = self.phases.provider_lease.inherited_on_removal.take();
        assert!(providers.iter().any(|id| id == "fixture-provider"));
    }

    async fn reject_removal(&self) {
        self.phases.writes.faults.borrow_mut().push_back(false);
        assert_journal_write_rejected(self.journal.complete_handoff(HANDOFF).await);
        self.check_decision().await;
        self.assert_removal_references();
        assert!(self.phases.writes.faults.borrow().is_empty());
        let removed: serde_json::Value =
            from_str(self.phases.writes.candidates.borrow().last().unwrap()).unwrap();
        assert_eq!(removed, from_str::<serde_json::Value>(EMPTY).unwrap());
        assert_target(&self.registry, &self.intent);
        assert_target(self.disk().await.as_ref(), &self.intent);
    }

    fn assert_completion_busy(&self) {
        let error = futures::FutureExt::now_or_never(self.journal.complete_handoff(HANDOFF))
            .expect("overlap must be refused on the first poll")
            .unwrap_err();
        assert_transfer_pending(as_domain_error(error.as_ref()).unwrap());
    }

    fn replace_with_matching_owner(&self) {
        assert!(
            self.registry
                .remove_chat(A, garcon_chats::store::ChatRemovalReason::UserDeletion)
                .unwrap()
        );
        add(&self.registry, A, Some(EXECUTOR), "source-epoch");
        match_in_memory(&self.registry, &self.intent);
    }

    fn change_model(&self, model: &str) -> Result<(), RegistryError> {
        self.registry
            .update_chat(
                A,
                ChatRegistryPatch {
                    model: Some(model.into()),
                    ..Default::default()
                },
            )?
            .unwrap();
        Ok(())
    }

    async fn complete_during_flush(&self, fault: Option<InstallFault>) -> Result<(), BoxError> {
        let attempts = self.phases.writes.candidates.borrow().len();
        let writes = self.writer.confirmed.get();
        let failures = self.writer.failures.borrow().len();
        self.change_model("stale").unwrap();
        self.writer.fault.set(fault);
        let (started, release) = self.hold_registry();
        let mut flush = std::pin::pin!(self.registry.flush());
        tokio::select! {
            held = started => assert_eq!(held.unwrap(), "stale"),
            result = &mut flush => panic!("flush before gate {result:?}"),
        }
        self.change_model(&self.intent.target.execution.model)
            .unwrap();
        assert_target(&self.registry, &self.intent);
        let mut completion = std::pin::pin!(self.journal.complete_handoff(HANDOFF));
        assert!(futures::poll!(&mut completion).is_pending());
        self.check_decision().await;
        assert_eq!(self.phases.writes.candidates.borrow().len(), attempts);
        self.assert_completion_busy();
        release.send(()).unwrap();
        match (fault, flush.await) {
            (None, Ok(())) => {}
            (Some(fault), Err(RegistryError::Write(error))) => {
                assert_eq!(error.renamed, fault == InstallFault::DirectorySync);
            }
            outcome => panic!("unexpected competing flush {outcome:?}"),
        }
        let result = completion.await;
        assert_eq!(
            self.writer.confirmed.get(),
            writes + usize::from(fault.is_none())
        );
        assert_eq!(&self.writer.failures.borrow()[failures..], fault.as_slice());
        if fault != Some(InstallFault::BeforeRename) {
            assert_eq!(self.phases.writes.candidates.borrow().len(), attempts);
            self.check_decision().await;
            assert_target(&self.registry, &self.intent);
            assert_eq!(self.disk().await.get_chat(A).unwrap().model, "stale");
        }
        result
    }

    async fn drop_during_retry<T: std::fmt::Debug>(
        &self,
        waiting: impl Future<Output = Result<T, BoxError>>,
    ) {
        let start = self.phases.writes.candidates.borrow().len();
        self.phases.writes.faults.borrow_mut().extend([true, false]);
        let (started, release) = self.phases.writes.hold_candidate(3);
        tokio::select! {
            held = started => held.unwrap(),
            result = waiting => panic!("returned during ambiguous write {result:?}"),
        }
        assert_protected(&self.journal, &self.intent);
        assert_target(&self.registry, &self.intent);
        assert_target(self.disk().await.as_ref(), &self.intent);
        let visible = read(self.root.path()).await;
        let candidate: serde_json::Value = from_str(&visible).unwrap();
        assert_eq!(
            candidate,
            from_str::<serde_json::Value>(&self.phases.writes.candidates.borrow()[start]).unwrap()
        );
        self.assert_completion_busy();
        match self.change_model("stale") {
            Err(RegistryError::Domain(error)) => assert_transfer_pending(&error),
            other => panic!("expected a pending handoff to block the model edit, got {other:?}"),
        }
        self.add_tag();
        assert_target(&self.registry, &self.intent);
        let mut drain = std::pin::pin!(self.journal.drain());
        assert!(futures::poll!(&mut drain).is_pending());
        assert_eq!(self.phases.leases(), (Some(start), Some(start)));
        if self.intent.phase == HandoffPhase::RegistryCommitted {
            self.assert_removal_references();
        }
        assert_eq!(self.phases.successful_attempt.get(), start);
        release.send(()).unwrap();
        drain.await;
        assert_eq!(self.registry.get_chat(A).unwrap().tags, ["later"]);
        assert_eq!(self.phases.successful_attempt.get(), start + 3);
        assert_eq!(self.phases.leases(), (None, None));
        let writes = self.phases.writes.candidates.borrow().clone();
        assert_eq!(writes.len(), start + 3);
        assert_eq!(writes[start], writes[start + 1]);
        assert_eq!(writes[start], writes[start + 2]);
        assert_eq!(read(self.root.path()).await, visible);
    }

    async fn discharge(&self) {
        let before = self.phases.writes.candidates.borrow().len();
        self.journal.complete_handoff(HANDOFF).await.unwrap();
        self.check_one_removal(before).await;
    }

    async fn check_one_removal(&self, before: usize) {
        {
            let writes = self.phases.writes.candidates.borrow();
            assert_eq!(writes.len(), before + 1);
            assert_eq!(self.phases.successful_attempt.get(), before + 1);
            assert_eq!(
                from_str::<serde_json::Value>(&writes[before]).unwrap(),
                from_str::<serde_json::Value>(EMPTY).unwrap()
            );
        }
        assert!(!self.journal.has_pending(A));
        assert_stale(
            self.journal
                .complete_handoff(HANDOFF)
                .await
                .unwrap_err()
                .as_ref(),
        );
        assert_eq!(self.phases.writes.candidates.borrow().len(), before + 1);
        self.check_discharged().await;
    }

    async fn check_discharged(&self) {
        assert!(!self.journal.has_pending(A));
        assert!(!self.journal.references_executor("local"));
        assert!(!self.journal.blocks_executor_removal("local"));
        assert!(!self.journal.references_executor(EXECUTOR));
        assert!(!self.journal.references_api_provider("fixture-provider"));
        assert!(!self.journal.blocks_executor_removal(EXECUTOR));
        assert_eq!(read(self.root.path()).await, EMPTY);
        assert_target(&self.registry, &self.intent);
        let disk = self.disk().await;
        assert_target(&disk, &self.intent);
        let reopened = open_offline_journal(self.root.path(), disk).await;
        assert!(reopened.pending_handoffs().is_empty());
        assert_stale(
            reopened
                .complete_handoff(HANDOFF)
                .await
                .unwrap_err()
                .as_ref(),
        );
        assert_eq!(read(self.root.path()).await, EMPTY);
    }
}
