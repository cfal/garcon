use std::path::Path;

use garcon_base::{json_file_store::JsonFileStore, reference_retention::RetainReferences};
use garcon_chats::{
    agent_ownership_journal::{
        OwnershipAgent, OwnershipAgentDirectory, OwnershipJournalOptions, OwnershipJournalWriter,
        OwnershipLedger,
    },
    agent_ownership_journal_format::AgentOwnershipJournalFileV5,
    carryover::outcome::CarryOverOutcome,
    registry_contracts::ChatRegistrySnapshot,
    store::{ChatRegistryOptions, NewChatRegistryEntry, RegistryWriteFailure, RegistryWriter},
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::AgentHandoffCommandRequest,
    chat_id::parse_chat_id,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{AssistantMessage, ChatMessage, UserMessage},
    preambles::ChatPreambleSelection,
};
use garcon_interface::{
    integration::AgentIntegration,
    producer::{AgentProducedRow, AgentProducerEvent},
};
use garcon_js::clock::ManualClock;
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowDraft, LedgerUserInputDetail},
    errors::{LedgerCodecError, TranscriptSinkClosedError},
    producer_lease::ProducerLease,
    service::TranscriptLedgerServiceOptions,
    store::{PinInstalledError, TranscriptLedgerStoreOptions},
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use serde_json::json;
use tokio::{sync::Notify, task::LocalSet};

use crate::catalog_service::AgentCatalogService;
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};

use super::*;

mod recovery;
mod retention;

const CHAT: &str = "1795810498301000";
const AT: &str = "2026-11-28T09:00:00.000Z";
const VIEW: &str = "handoff-view";
const EXECUTOR: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";

impl AgentHandoffService {
    async fn apply_ledger_boundary(
        &self,
        intent: &AgentHandoffIntent,
    ) -> ExecutionOperationResult<()> {
        let recovery = self.capture_recovery(intent, RecoveryStep::LedgerBoundary)?;
        self.install_boundary(&recovery).await
    }

    fn is_pending(&self, intent: &AgentHandoffIntent) -> bool {
        self.deps
            .ownership
            .find_handoff(&intent.chat_id, &intent.client_request_id)
            .is_some_and(|current| current.operation_id == intent.operation_id)
    }
}

#[test]
fn handoff_target_hash_input_retains_lexical_keys_at_the_depth_limit_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let depth = garcon_js::json::MAX_JSON_DEPTH - 2;
            let open = r#"{"nested":"#.repeat(depth);
            let close = "}".repeat(depth);
            let input = format!(r#"{{"2":2,"10":1,"deep":{open}["synthetic",null]{close}}}"#);
            let value = garcon_js::json::parse(&input).unwrap();
            let mut stable = String::new();
            stable_json(&value, &mut stable);
            assert_eq!(
                stable,
                format!(r#"{{"10":1,"2":2,"deep":{open}["synthetic",null]{close}}}"#)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

struct Offline;
impl OwnershipAgentDirectory for Offline {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}
impl ExecutionIntegrationDirectory for Offline {
    fn require_integration(
        &self,
        _: &garcon_contract::executors::AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        Err("Recovery must not contact an executor".into())
    }
    fn known_integration(
        &self,
        _: &garcon_contract::executors::AgentExecutionTarget,
    ) -> Option<Rc<AgentIntegration>> {
        None
    }
    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Err("Recovery must not list integrations".into())
    }
    fn is_ready(&self, _: &str) -> bool {
        false
    }
}

struct LedgerDirectory(Rc<TranscriptLedgerStore>);
#[async_trait(?Send)]
impl OwnershipLedger for LedgerDirectory {
    async fn delete_chat(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.0.delete_chat_for_test(chat_id).await
    }
}

struct Runtime {
    journal: Rc<AgentOwnershipJournal>,
    reopen_failures: Cell<usize>,
    reopen_failure_chat: Cell<Option<&'static str>>,
    reopen_attempts: Cell<usize>,
    hold_reopen: RefCell<Option<tokio::sync::oneshot::Receiver<()>>>,
    hold_for: Cell<Option<&'static str>>,
    reopened: RefCell<Vec<String>>,
    reopen_started: Notify,
    commits: Cell<usize>,
    committed: Notify,
    fail_committed: Cell<bool>,
    journal_writer: Rc<JournalWriter>,
    ledger: Rc<TranscriptLedgerService>,
    producer: RefCell<Option<Rc<ProducerLease>>>,
}

#[derive(Default)]
struct RegistryEvidence {
    confirmed: RefCell<Option<Rc<ChatRegistryEntry>>>,
    failed_after_rename: Cell<Option<bool>>,
    at_phase: RefCell<Option<Rc<ChatRegistryEntry>>>,
    at_removal: RefCell<Option<Rc<ChatRegistryEntry>>>,
}

#[async_trait(?Send)]
impl RegistryWriter for RegistryEvidence {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        self.confirmed.take();
        self.failed_after_rename.set(None);
        let result = RegistryWriter::write(&JsonFileStore::default(), path, snapshot).await;
        match &result {
            Ok(()) => {
                self.confirmed.replace(
                    snapshot
                        .lookup(CHAT)
                        .map(|(_, entry)| Rc::new(entry.clone())),
                );
            }
            Err(error) => self.failed_after_rename.set(Some(error.renamed)),
        }
        result
    }
}

#[derive(Default)]
struct JournalWriter {
    registry: Rc<RegistryEvidence>,
    disk: JsonFileStore,
    discharge: RefCell<Option<(String, usize)>>,
    discharge_attempts: Cell<usize>,
    hold_discharge: RefCell<Option<tokio::sync::oneshot::Receiver<()>>>,
    discharge_held: Notify,
}

#[async_trait(?Send)]
impl OwnershipJournalWriter for JournalWriter {
    async fn write(
        &self,
        path: &Path,
        journal: &AgentOwnershipJournalFileV5,
    ) -> Result<(), RegistryWriteFailure> {
        let discharge = 'check: {
            let mut discharge = self.discharge.borrow_mut();
            if let Some((id, failures)) = discharge.as_mut() {
                let document = serde_json::to_value(journal).unwrap();
                let intents = document["ownershipIntents"].as_array().unwrap();
                if let Some(intent) = intents
                    .iter()
                    .find(|intent| intent["operationId"] == id.as_str())
                {
                    if intent["phase"] == "registry-committed" {
                        self.registry
                            .at_phase
                            .replace(self.registry.confirmed.borrow().clone());
                    }
                } else {
                    self.registry
                        .at_removal
                        .replace(self.registry.confirmed.borrow().clone());
                    self.discharge_attempts
                        .set(self.discharge_attempts.get() + 1);
                    if *failures > 0 {
                        *failures -= 1;
                        break 'check Some(true);
                    }
                    *discharge = None;
                    break 'check Some(false);
                }
            }
            None
        };
        if let Some(should_fail) = discharge {
            let hold = self.hold_discharge.take();
            if let Some(hold) = hold {
                self.discharge_held.notify_one();
                hold.await.unwrap();
            }
            if should_fail {
                return Err(RegistryWriteFailure {
                    renamed: false,
                    cause: std::io::Error::other("Synthetic journal write failure").into(),
                });
            }
        }
        OwnershipJournalWriter::write(&self.disk, path, journal).await
    }
}
#[async_trait(?Send)]
impl CarryOverCompaction for Offline {
    async fn plan_for(
        &self,
        _: CarryOverCompactionInput<'_>,
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        panic!("Recovery must not plan carryover");
    }
}

#[async_trait(?Send)]
impl HandoffRuntimePorts for Runtime {
    async fn reopen_producer(&self, chat: &str) -> ExecutionOperationResult<()> {
        assert!(!self.journal.has_pending(chat));
        self.reopen_attempts.set(self.reopen_attempts.get() + 1);
        self.reopened.borrow_mut().push(chat.into());
        self.reopen_started.notify_one();
        let hold = if self.hold_for.get().is_none_or(|id| id == chat) {
            self.hold_reopen.take()
        } else {
            None
        };
        if let Some(hold) = hold {
            hold.await?;
        }
        if self.reopen_failures.get() > 0
            && self.reopen_failure_chat.get().is_none_or(|id| id == chat)
        {
            self.reopen_failures.set(self.reopen_failures.get() - 1);
            return Err("Synthetic producer reopen failure".into());
        }
        if let Some(current) = self.producer.take() {
            current.close()?;
        }
        self.producer
            .replace(Some(self.ledger.open_producer(chat, "codex")?));
        Ok(())
    }
    async fn on_committed(&self, _: &str) -> ExecutionOperationResult<()> {
        self.commits.set(self.commits.get() + 1);
        self.committed.notify_one();
        if self.fail_committed.get() {
            return Err(DomainError::new_validation("synthetic-private-handoff")
                .with_cause(std::io::Error::other("synthetic-private-notification-cause").into())
                .into());
        }
        Ok(())
    }
}

#[tokio::test]
async fn handoff_notification_warning_excludes_error_chain_details() {
    const CHILD: &str = "GARCON_TEST_REDACTED_HANDOFF_NOTIFICATION";
    if std::env::var_os(CHILD).is_none() {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::handoff_notification_warning_excludes_error_chain_details"
                )
                .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
                .unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(garcon_base::log::LOG_LEVEL_VARIABLE, "warn");
        let output = garcon_cases::child_test::run_passing_child_test(child).await;
        let logs = String::from_utf8_lossy(&output.stderr);
        assert!(logs.contains("stage=notify-committed"), "{logs}");
        assert!(
            logs.contains("class=ValidationDomainError code=VALIDATION_FAILED"),
            "{logs}"
        );
        assert!(!logs.contains("synthetic-private"), "{logs}");
        return;
    }
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, runtime) = service(root.path()).await;
            runtime.fail_committed.set(true);
            service.notify_committed(CHAT).await;
        })
        .await;
}

async fn run_recovery_case(work: impl std::future::Future<Output = ()>) {
    LocalSet::new()
        .run_until(tokio::time::timeout(Duration::from_secs(10), work))
        .await
        .unwrap();
}

async fn service(root: &Path) -> (Rc<AgentHandoffService>, Rc<Runtime>) {
    let (service, runtime, _) = service_with_references(root, root, None).await;
    (service, runtime)
}

async fn service_with_references(
    root: &Path,
    config: &Path,
    executors: Option<RetainReferences>,
) -> (Rc<AgentHandoffService>, Rc<Runtime>, Rc<ApiProviderStore>) {
    let clock = Rc::new(ManualClock::new(1_795_856_400_000));
    let root_ledger = root.join("ledger");
    let path = root_ledger.to_str().unwrap();
    let options = TranscriptLedgerStoreOptions {
        now: Some(Rc::new(|| Ok(AT.into()))),
        ..Default::default()
    };
    let store = Rc::new(TranscriptLedgerStore::new_managed(path, options).unwrap());
    let api_providers = ApiProviderStore::open(config, clock.clone()).await.unwrap();
    let providers = executors.as_ref().map(|_| -> RetainReferences {
        let store = api_providers.clone();
        Rc::new(move |next, current| Ok(store.retain_references(next, current)?))
    });
    let journal_writer = Rc::new(JournalWriter::default());
    let mut options = ChatRegistryOptions {
        retain_executor_references: executors.clone(),
        retain_provider_references: providers.clone(),
        ..Default::default()
    };
    if executors.is_some() {
        options.writer = journal_writer.registry.clone();
        options.save_delay = Duration::from_secs(60);
    }
    let registry = ChatRegistry::open_with_options(root, options)
        .await
        .unwrap();
    for chat in registry.list_chat_ids() {
        store.register_chat_key(&chat).unwrap();
    }
    let ownership = AgentOwnershipJournal::open(
        root,
        registry.clone(),
        Rc::new(Offline),
        Rc::new(LedgerDirectory(store.clone())),
        Rc::new(|_| true),
        OwnershipJournalOptions {
            clock: clock.clone(),
            writer: journal_writer.clone(),
            retain_executor_references: executors,
            retain_provider_references: providers,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    if !root.join("api-provider-assignments.json").exists() {
        ApiProviderAssignmentStore::initialize_fresh_workspace(root)
            .await
            .unwrap();
    }
    let assignments = ApiProviderAssignmentStore::open(root.to_str().unwrap())
        .await
        .unwrap();
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        ApiProviderAccess::new(api_providers.clone(), assignments, Rc::new(|_| true)),
        Rc::new(|_, _| Ok(Vec::new())),
    ));
    let integrations = Rc::new(AgentDirectory::new(Rc::new(Offline)));
    let catalog = Rc::new(AgentCatalogService::new(
        integrations.clone(),
        endpoints.clone(),
    ));
    let resolver = AgentHandoffTargetResolver::new(
        integrations,
        Rc::new(|_, _, _| panic!("Recovery must not inspect a destination project")),
        endpoints,
        catalog,
    );
    let ledger = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        TranscriptLedgerServiceOptions {
            clock: Some(clock),
            ..Default::default()
        },
    ));
    let runtime = Rc::new(Runtime {
        journal: ownership.clone(),
        reopen_failures: Cell::new(0),
        reopen_failure_chat: Cell::default(),
        reopen_attempts: Cell::new(0),
        hold_reopen: RefCell::default(),
        hold_for: Cell::default(),
        reopened: RefCell::default(),
        reopen_started: Notify::new(),
        commits: Cell::new(0),
        committed: Notify::new(),
        fail_committed: Cell::new(false),
        journal_writer,
        ledger: ledger.clone(),
        producer: RefCell::default(),
    });
    (
        AgentHandoffService::new(AgentHandoffOptions {
            chat_mutation_lock: Rc::new(KeyedLock::new()),
            registry,
            resolver,
            ownership,
            ledger,
            store,
            carryover: Rc::new(Offline),
            prepared: Rc::new(PreparedCarryoverStore::default()),
            runtime: runtime.clone(),
            new_ownership_epoch: Some(Rc::new(|| "target-epoch".into())),
        }),
        runtime,
        api_providers,
    )
}

fn notice() -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic diagnostic".into(),
            detail: LedgerNoticeDetail::Other(json!({}).into()),
        },
    }
}

#[test]
fn handoff_operation_id_preserves_the_chat_and_request_digest() {
    let chat = ChatId::parse_str(CHAT).unwrap();
    assert_eq!(
        operation_id(&chat, "fixture"),
        "agent-handoff:d2b9b6e570d4dfca4301dcf8fd6c94df643cfa8489c0ec8a2e0edb9292e7a5fe"
    );
}

async fn decide(svc: &AgentHandoffService) -> AgentHandoffIntent {
    decide_in(svc, CHAT).await
}

async fn decide_in(svc: &AgentHandoffService, chat: &str) -> AgentHandoffIntent {
    add_source(svc, chat).await;
    decide_target(svc, chat, target()).await
}

async fn decide_target(
    svc: &AgentHandoffService,
    chat: &str,
    target: ResolvedAgentHandoffTarget,
) -> AgentHandoffIntent {
    svc.deps
        .ownership
        .decide_handoff(DecideHandoff {
            operation_id: operation_id(&ChatId::parse_str(chat).unwrap(), "fixture"),
            client_request_id: "fixture".into(),
            submitted_target_hash: "a".repeat(64),
            chat_id: chat.into(),
            source: HandoffSource {
                executor_id: svc.deps.registry.get_chat(chat).unwrap().executor_id,
                agent_id: "codex".into(),
                agent_ownership_epoch: "source-epoch".into(),
            },
            target,
            target_agent_ownership_epoch: "target-epoch".into(),
            watermark: JournalWatermark {
                view_id: VIEW.into(),
                ordinal: 1,
            },
        })
        .await
        .unwrap()
}

async fn add_source(svc: &AgentHandoffService, chat: &str) {
    add_configured_source(svc, chat, |_| {}).await;
}

async fn add_configured_source(
    svc: &AgentHandoffService,
    chat: &str,
    configure: impl FnOnce(&mut ChatRegistryEntry),
) {
    let mut entry = NewChatRegistryEntry::new(
        parse_chat_id(&json!(chat)).unwrap(),
        "codex".into(),
        "source-model".into(),
        "/source".into(),
        ChatPreambleSelection {
            revision: 3,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.agent_ownership_epoch = "source-epoch".into();
    entry.entry.agent_session_id = Some("source-native".into());
    configure(&mut entry.entry);
    svc.deps.registry.add_chat(entry).unwrap();
    svc.deps.registry.flush().await.unwrap();
    let _pin = svc.deps.store.pin_chat_for_test(chat).await.unwrap();
    svc.deps
        .store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &[notice()],
            },
        )
        .unwrap();
}

fn target() -> ResolvedAgentHandoffTarget {
    ResolvedAgentHandoffTarget {
        executor_id: OptionalNullable::some(EXECUTOR.into()),
        project_path: Some("/target".into()),
        agent_id: "codex".into(),
        model: "target-model".into(),
        api_provider_id: None,
        model_endpoint_id: None,
        model_protocol: None,
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        agent_settings: AgentSettingsEnvelope {
            owner_id: "codex".into(),
            schema_version: 1,
            values: json!({}).into(),
        },
    }
}

#[tokio::test]
async fn unavailable_routes_describe_the_saved_source_but_cannot_authorize_a_destination() {
    use garcon_contract::{
        api_providers::ApiProtocol, chat_command_contracts::AgentHandoffTarget,
        trimmed_string::NonEmptyTrimmedString,
    };

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            tokio::fs::write(
                root.path().join("api-providers.json"),
                include_bytes!(
                    "../../../garcon-stores/tests/fixtures/api-provider-endpoint-resolver.json"
                ),
            )
            .await
            .unwrap();
            tokio::fs::write(
                root.path().join("api-provider-assignments.json"),
                json!({"version":1,"revision":0,"assignments":{"local":["acme"]}}).to_string(),
            )
            .await
            .unwrap();
            let (service, _runtime) = service(root.path()).await;
            let mut chat = NewChatRegistryEntry::new(
                ChatId::parse_str(CHAT).unwrap(),
                "test".into(),
                "acme-code".into(),
                "/project".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            )
            .entry;
            chat.permission_mode = PermissionMode::ManualBypass;
            chat.model_protocol = Some(ApiProtocol::OpenAiCompatible);
            for (executor, provider, endpoint, revision) in [
                ("local", "acme", "acme_openai", Some(3)),
                (EXECUTOR, "acme", "acme_openai", Some(3)),
                (EXECUTOR, "acme", "removed_endpoint", Some(3)),
                (EXECUTOR, "removed", "acme_openai", None),
            ] {
                chat.executor_id = OptionalNullable::some(executor.into());
                chat.api_provider_id = NonEmptyTrimmedString::new(provider);
                chat.model_endpoint_id = NonEmptyTrimmedString::new(endpoint);
                let predecessor = AgentHandoffTarget {
                    executor_id: Some(executor.into()),
                    project_path: Some(chat.project_path.clone()),
                    agent_id: chat.agent_id.clone(),
                    model: chat.model.clone(),
                    api_provider_id: OptionalNullable::some(provider.into()),
                    model_endpoint_id: OptionalNullable::some(endpoint.into()),
                    model_protocol: chat.model_protocol.into(),
                    permission_mode: Some(chat.permission_mode),
                    thinking_mode: None,
                    agent_settings: None,
                };
                let expected = crate::permission_review::from_chat(&chat, revision);
                assert_eq!(service.permission_source(&chat, None), expected);
                assert_eq!(
                    service.permission_source(&chat, Some(&predecessor)),
                    expected
                );
                assert!(service.permission_destination(&chat, &predecessor).is_err());
            }
        })
        .await;
}

#[tokio::test]
async fn planning_guard_retires_only_its_own_chat_and_generation() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, _runtime) = service(root.path()).await;
            let chat = ChatId::parse_str(CHAT).unwrap();
            let other = ChatId::parse_str("1795810498301001").unwrap();
            let old = service.begin_planning(&chat);
            let current = service.begin_planning(&chat);
            let unrelated = service.begin_planning(&other);
            drop(old);
            service.cancel_preparation(CHAT);
            {
                let active = service.preparations.borrow();
                assert!(active[&chat].token.is_cancelled());
                assert!(!active[&other].token.is_cancelled());
            }
            drop(current);
            assert!(!service.preparations.borrow().contains_key(&chat));
            drop(unrelated);
            assert!(service.preparations.borrow().is_empty());
        })
        .await;
}

fn managed_preparation(service: &Rc<AgentHandoffService>) -> HandoffPreparation {
    let request: AgentHandoffCommandRequest = serde_json::from_value(json!({
        "chatId": CHAT, "clientRequestId": "fixture",
        "handoff": {
            "target": {"agentId": "codex", "executorId": EXECUTOR, "projectPath": "/target", "model": "target-model"},
            "expectedAgentOwnershipEpoch": "source-epoch"
        }
    })).unwrap();
    let chat_id = ChatId::parse_str(CHAT).unwrap();
    HandoffPreparation {
        service: service.clone(),
        operation_id: operation_id(&chat_id, "fixture"),
        submitted_target_hash: "a".repeat(64),
        input: HandoffPreparationInput {
            chat_id,
            client_request_id: "fixture".into(),
            handoff: request.handoff,
            source: service.deps.registry.get_chat(CHAT).unwrap(),
            target: target(),
            command: None,
            guard_decision: None,
        },
    }
}

async fn evict_source(service: &AgentHandoffService) -> LedgerKey {
    let store = &service.deps.store;
    let key = store.capture_chat_key(CHAT).unwrap();
    store.evict_if_idle(&key).await.unwrap();
    assert!(matches!(
        store.pin_installed(&key),
        Err(PinInstalledError::Admission(
            LedgerAdmissionError::NotInstalled
        ))
    ));
    key
}

async fn assert_producer_publishes(service: &AgentHandoffService, runtime: &Runtime, ordinal: u64) {
    runtime
        .producer
        .borrow()
        .as_ref()
        .unwrap()
        .sink()
        .publish(AgentProducerEvent::Rows {
            rows: vec![AgentProducedRow {
                message: ChatMessage::Assistant(AssistantMessage {
                    timestamp: AT.into(),
                    content: "Synthetic output after reopening".into(),
                    questions: None,
                }),
                provider_meta: None,
            }],
        })
        .unwrap();
    assert_eq!(
        service
            .deps
            .store
            .with_pin_for_test(CHAT, |pinned| pinned.high_watermark(CHAT))
            .await
            .unwrap()
            .ordinal,
        ordinal
    );
}

#[tokio::test]
async fn managed_handoff_rollback_preserves_the_primary_error_and_reopens_an_evicted_source() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, runtime) = service(root.path()).await;
            add_source(&service, CHAT).await;
            let original = service.deps.ledger.open_producer(CHAT, "codex").unwrap();
            service.deps.ledger.close_producer(CHAT).unwrap();
            assert!(original.closed());
            let key = evict_source(&service).await;
            let preparation = managed_preparation(&service);
            let primary = "synthetic primary handoff failure";

            runtime.reopen_failures.set(1);
            let error = preparation
                .rollback_closed_producer(key.clone(), primary.into())
                .await;
            assert_eq!(error.to_string(), primary);
            assert!(runtime.producer.borrow().is_none());

            evict_source(&service).await;
            let error = preparation
                .rollback_closed_producer(key, primary.into())
                .await;
            assert_eq!(error.to_string(), primary);
            assert_producer_publishes(&service, &runtime, 2).await;
        })
        .await;
}

#[tokio::test]
async fn managed_background_producer_recovery_reopens_an_evicted_writer() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, runtime) = service(root.path()).await;
            let intent = decide(&service).await;
            let recovery = service
                .ensure_recovery(&intent, RecoveryStep::Producer)
                .unwrap();
            service.apply_ledger_boundary(&intent).await.unwrap();
            service
                .deps
                .ownership
                .apply_handoff_decision(&intent.operation_id)
                .await
                .unwrap();
            service
                .deps
                .ownership
                .complete_handoff(&intent.operation_id)
                .await
                .unwrap();
            evict_source(&service).await;

            service.recover(recovery, 0).await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert!(service.recoveries.borrow().is_empty());
            assert_recovered(&service, 2).await;
            assert_producer_publishes(&service, &runtime, 3).await;
        })
        .await;
}

#[tokio::test]
async fn managed_complete_pending_reopens_the_writer_evicted_during_journal_flush() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, runtime) = service(root.path()).await;
            let intent = decide(&service).await;
            let writer = &runtime.journal_writer;
            writer
                .discharge
                .replace(Some((intent.operation_id.clone(), 0)));
            let (release, hold) = tokio::sync::oneshot::channel();
            writer.hold_discharge.replace(Some(hold));

            let preparation = managed_preparation(&service);
            let token = CancellationToken::new();
            let prepare = preparation.prepare(DirectInputPreparationContext {
                signal: &token,
                assert_admission_active: &|| Ok(()),
            });
            let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(prepare, async {
                    writer.discharge_held.notified().await;
                    evict_source(&service).await;
                    release.send(()).unwrap();
                })
            })
            .await
            .unwrap();
            result.unwrap();
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert_recovered(&service, 2).await;
            assert_producer_publishes(&service, &runtime, 3).await;
        })
        .await;
}

#[tokio::test]
async fn a_registered_reserved_or_retiring_continuation_target_is_a_session_collision() {
    const REGISTERED: &str = "1795810498301001";
    const RESERVED: &str = "1795810498301002";
    const RETIRING: &str = "1795810498301003";
    const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

    #[track_caller]
    fn assert_collision(error: &(dyn Error + 'static), target: &str) {
        let error = as_domain_error(error).unwrap();
        assert_eq!(error.code, ErrorCode::IDEMPOTENCY_CONFLICT);
        assert_eq!(error.status, 409);
        assert_eq!(error.message, format!("Session already exists: {target}"));
    }

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, _) = service(root.path()).await;
            let store = &service.deps.store;
            store.register_chat_key(CHAT).unwrap();

            let _registered = store.register_chat_key(REGISTERED).unwrap();
            let Err(error) = service.reserve_continuation_ledgers(CHAT, REGISTERED).await else {
                panic!("a registered target must not be reserved for a continuation");
            };
            assert_collision(error.as_ref(), REGISTERED);

            let reserved = store.reserve_prospective_chat(RESERVED).await.unwrap();
            let Err(error) = service.reserve_continuation_ledgers(CHAT, RESERVED).await else {
                panic!("a reserved target must not be reserved twice");
            };
            assert_collision(error.as_ref(), RESERVED);
            drop(reserved);

            let retiring = store.register_chat_key(RETIRING).unwrap();
            drop(store.ensure_open_pinned(&retiring).await.unwrap());
            let mut rename = store.hold_next_trash_rename_for_test(RETIRING).unwrap();
            let deleting = tokio::task::spawn_local({
                let store = store.clone();
                async move { store.delete_chat_for_test(RETIRING).await }
            });
            tokio::time::timeout(WAIT, rename.entered())
                .await
                .unwrap()
                .unwrap();
            let Err(error) = service.reserve_continuation_ledgers(CHAT, RETIRING).await else {
                panic!("a retiring target must not be reserved for a continuation");
            };
            assert_collision(error.as_ref(), RETIRING);
            rename.release();
            tokio::time::timeout(WAIT, deleting)
                .await
                .unwrap()
                .unwrap()
                .unwrap();

            let Err(error) = service
                .reserve_continuation_ledgers(CHAT, "not/a/chat")
                .await
            else {
                panic!("an unsafe target name must not be reserved");
            };
            assert!(as_domain_error(error.as_ref()).is_none());
            assert!(matches!(
                error.downcast_ref(),
                Some(LedgerCodecError::Type(_))
            ));
        })
        .await;
}

#[tokio::test]
async fn managed_continuation_removes_a_failed_seed_before_retrying_the_same_chat_id() {
    use crate::fork_chat::tests::{TARGET, assert_seed_batch_failure, seed_batch_failure_fixture};

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (service, _) = service(root.path()).await;
            let ledger_root = root.path().join("ledger");
            let store = &service.deps.store;
            seed_batch_failure_fixture(store, &ledger_root, CHAT, TARGET).await;
            let source_id = ChatId::parse_str(CHAT).unwrap();
            let target_id = ChatId::parse_str(TARGET).unwrap();

            let ledgers = service
                .reserve_continuation_ledgers(CHAT, TARGET)
                .await
                .unwrap();
            let error = service
                .seed_continuation_ledger(&source_id, &target_id, &ledgers, None)
                .await
                .unwrap_err();
            assert_seed_batch_failure(error.as_ref());
            assert!(!ledger_root.join(TARGET).exists());
            drop(ledgers);

            let ledgers = service
                .reserve_continuation_ledgers(CHAT, TARGET)
                .await
                .unwrap();
            let (source, view) = service
                .seed_continuation_ledger(&source_id, &target_id, &ledgers, None)
                .await
                .unwrap();
            assert_eq!(source.ordinal, 501);
            let _pin = store
                .probe_existing_pinned(ledgers.target.key())
                .await
                .unwrap()
                .unwrap();
            let target = store
                .with_pin_for_test(TARGET, |pinned| pinned.high_watermark(TARGET))
                .await
                .unwrap();
            assert_eq!(target.view_id, view);
            assert_eq!(target.ordinal, 501);
        })
        .await;
}

async fn assert_recovered(service: &AgentHandoffService, boundary: u64) {
    let entry = service.deps.registry.get_chat(CHAT).unwrap();
    assert_eq!(entry.executor_id.as_deref(), Some(EXECUTOR));
    assert_eq!(entry.agent_ownership_epoch, "target-epoch");
    assert_eq!(entry.project_path, "/target");
    assert_eq!(entry.preamble_selection.revision, 3);
    assert!(entry.agent_session_id.is_none());
    assert!(!service.deps.ownership.has_pending(CHAT));
    assert_eq!(
        service
            .deps
            .store
            .with_pin_for_test(CHAT, |pinned| pinned.current_view(CHAT))
            .await
            .unwrap()
            .unwrap()
            .content_start_ordinal,
        boundary + 1
    );
    let rows = service
        .deps
        .store
        .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
        .await
        .unwrap()
        .into_iter()
        .filter(|row| row.data.kind() == "agent-switch")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ordinal, boundary);
}

async fn snapshot(service: &AgentHandoffService) -> Value {
    let chat = service.deps.registry.get_chat(CHAT).unwrap();
    let store = &service.deps.store;
    let _pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let view = store.current_view(CHAT).unwrap();
    store.with_stored_rows_through(
        CHAT, &store.high_watermark(CHAT).unwrap(),
        |rows| async move {
            Ok(json!({
                "agentId": chat.agent_id, "agentSessionId": chat.agent_session_id,
                "projectPath": chat.project_path, "agentOwnershipEpoch": chat.agent_ownership_epoch,
                "pending": service.deps.ownership.has_pending(CHAT),
                "view": view, "rows": rows,
            }))
        },
        None,
    ).await.unwrap()
}

#[tokio::test]
async fn handoff_decisions_recover_across_both_implementations_with_identical_stored_rows() {
    LocalSet::new()
        .run_until(async {
            let mut expected = include_str!("../../tests/fixtures/agent-handoff.jsonl")
                .lines()
                .map(|line| garcon_js::json::from_str::<Value>(line).unwrap());
            let root = tempfile::tempdir().unwrap();
            let (first, _) = service(root.path()).await;
            decide(&first).await;
            let pending = expected.next().unwrap();
            assert_eq!(snapshot(&first).await, pending);
            first
                .deps
                .ledger
                .drain_managed_for_shutdown()
                .await
                .unwrap();
            drop(first);

            let (restarted, _) = service(root.path()).await;
            assert_eq!(snapshot(&restarted).await, pending);
            restarted.recover_pending_handoffs().await;
            let recovered = expected.next().unwrap();
            assert_eq!(snapshot(&restarted).await, recovered);
            restarted
                .deps
                .ledger
                .drain_managed_for_shutdown()
                .await
                .unwrap();
            drop(restarted);

            let (reopened, _) = service(root.path()).await;
            assert_eq!(snapshot(&reopened).await, recovered);
        })
        .await;
}

#[tokio::test]
async fn tlv5_handoff_03_rolls_a_persisted_decision_forward_with_both_executors_offline() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (first, _) = service(dir.path()).await;
            decide(&first).await;
            first
                .deps
                .ledger
                .drain_managed_for_shutdown()
                .await
                .unwrap();
            let (restarted, runtime) = service(dir.path()).await;
            assert!(restarted.deps.ownership.has_pending(CHAT));
            restarted.recover_pending_handoffs().await;
            assert_recovered(&restarted, 2).await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn tlv5_handoff_06_adopts_one_existing_marker_after_unrelated_rows_but_fences_duplicates() {
    LocalSet::new()
        .run_until(async {
            for duplicate in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let (service, runtime) = service(dir.path()).await;
                let intent = decide(&service).await;
                let view = transcript_view_id(VIEW).unwrap();
                service
                    .deps
                    .store
                    .with_pin_for_test(CHAT, |pinned| pinned.append(CHAT, &view, &[notice()]))
                    .await
                    .unwrap();
                let detail = LedgerAgentSwitchDetail {
                    from_executor_id: Some("local".into()),
                    to_executor_id: Some(EXECUTOR.into()),
                    from_agent_id: "codex".into(),
                    to_agent_id: "codex".into(),
                    from_model: Some("source-model".into()),
                    to_model: Some("target-model".into()),
                };
                {
                    let _pin = service.deps.store.pin_chat_for_test(CHAT).await.unwrap();
                    service
                        .deps
                        .ledger
                        .append_agent_switch(CHAT, &view, detail.clone())
                        .unwrap();
                }
                if duplicate {
                    {
                        let _pin = service.deps.store.pin_chat_for_test(CHAT).await.unwrap();
                        service
                            .deps
                            .ledger
                            .append_agent_switch(CHAT, &view, detail)
                            .unwrap();
                    }
                }
                let result = service.roll_forward(intent).await;
                if duplicate {
                    assert!(result.unwrap_err().is::<HandoffBoundaryCorruption>());
                    assert!(service.deps.ownership.has_pending(CHAT));
                    assert_eq!(runtime.reopen_attempts.get(), 0);
                } else {
                    result.unwrap();
                    assert_recovered(&service, 3).await;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn copies_a_frozen_conversational_prefix_into_a_target_ledger() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, _) = service(dir.path()).await;
            let target = "1795810498301001";
            let input = LedgerRowData::UserInput {
                detail: LedgerUserInputDetail {
                    client_message_id: None,
                    message: UserMessage {
                        timestamp: AT.into(),
                        content: "Synthetic question".into(),
                        images: None,
                        metadata: None,
                        presentation: None,
                    },
                    attachments: Vec::new(),
                    steer: false,
                    preamble_boundary: None,
                    preamble_prefix_receipt: None,
                },
            };
            let response = LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(AssistantMessage {
                    timestamp: AT.into(),
                    content: "Synthetic answer".into(),
                    questions: None,
                }),
            };
            service
                .deps
                .store
                .seed_view_for_test(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id(VIEW).unwrap()),
                        content_start_ordinal: 1,
                        rows: &[
                            LedgerRowDraft {
                                at: AT.into(),
                                provider_meta: None,
                                data: input.clone(),
                            },
                            notice(),
                            LedgerRowDraft {
                                at: AT.into(),
                                provider_meta: Some(json!({"id": "private"}).into()),
                                data: response.clone(),
                            },
                        ],
                    },
                )
                .await
                .unwrap();
            let ledgers = service
                .reserve_continuation_ledgers(CHAT, target)
                .await
                .unwrap();
            let (watermark, seeded_view) = service
                .seed_continuation_ledger(
                    &ChatId::parse_str(CHAT).unwrap(),
                    &ChatId::parse_str(target).unwrap(),
                    &ledgers,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(watermark.view_id.as_str(), VIEW);
            assert_eq!(watermark.ordinal, 3);
            let view = service
                .deps
                .store
                .with_pin_for_test(target, |pinned| pinned.current_view(target))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(view.view_id, seeded_view);
            assert_eq!(view.content_start_ordinal, 3);
            let rows = service
                .deps
                .store
                .with_pin_for_test(target, |pinned| pinned.current_rows(target))
                .await
                .unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].data, input);
            assert_eq!(rows[1].data, response);
            assert!(rows.iter().all(|row| row.provider_meta.is_none()));
        })
        .await;
}

#[tokio::test]
async fn fences_a_persisted_switch_marker_that_conflicts_with_the_handoff_decision() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            let view_id = transcript_view_id(VIEW).unwrap();
            {
                let _pin = service.deps.store.pin_chat_for_test(CHAT).await.unwrap();
                service
                    .deps
                    .ledger
                    .append_agent_switch(
                        CHAT,
                        &view_id,
                        LedgerAgentSwitchDetail {
                            from_executor_id: Some("local".into()),
                            to_executor_id: Some(EXECUTOR.into()),
                            from_agent_id: "codex".into(),
                            to_agent_id: "codex".into(),
                            from_model: Some("source-model".into()),
                            to_model: Some("unrelated-model".into()),
                        },
                    )
                    .unwrap();
            }

            service.recover_pending_handoffs().await;
            let chat = service.deps.registry.get_chat(CHAT).unwrap();
            assert_eq!(chat.agent_ownership_epoch, "source-epoch");
            assert_eq!(chat.agent_session_id.as_deref(), Some("source-native"));
            assert!(service.deps.ownership.has_pending(CHAT));
            assert_eq!(runtime.reopen_attempts.get(), 0);
            assert_eq!(
                service
                    .deps
                    .store
                    .with_pin_for_test(CHAT, |pinned| pinned.current_view(CHAT))
                    .await
                    .unwrap()
                    .unwrap()
                    .content_start_ordinal,
                1
            );
            assert_eq!(
                service
                    .deps
                    .store
                    .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                    .await
                    .unwrap()
                    .iter()
                    .filter(|row| row.data.kind() == "agent-switch")
                    .count(),
                1
            );
            assert!(
                service.recoveries.borrow()[&intent.operation_id].step.get()
                    == RecoveryStep::Fenced
            );
        })
        .await;
}

#[tokio::test]
async fn handoff_tail_refuses_corruption_after_a_matching_marker_in_an_earlier_page() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, _) = service(dir.path()).await;
            let intent = decide(&service).await;
            let view = transcript_view_id(VIEW).unwrap();
            {
                let _pin = service.deps.store.pin_chat_for_test(CHAT).await.unwrap();
                service
                    .deps
                    .ledger
                    .append_agent_switch(
                        CHAT,
                        &view,
                        LedgerAgentSwitchDetail {
                            from_executor_id: Some("local".into()),
                            to_executor_id: Some(EXECUTOR.into()),
                            from_agent_id: "codex".into(),
                            to_agent_id: "codex".into(),
                            from_model: Some("source-model".into()),
                            to_model: Some("target-model".into()),
                        },
                    )
                    .unwrap();
            }
            service
                .deps
                .store
                .with_pin_for_test(CHAT, |pinned| {
                    pinned.append(CHAT, &view, &vec![notice(); 1000])
                })
                .await
                .unwrap();
            let recovery = service
                .capture_recovery(&intent, RecoveryStep::LedgerBoundary)
                .unwrap();
            let mut boundary = std::pin::pin!(service.execute_step(&recovery));
            assert!(
                futures::poll!(boundary.as_mut()).is_pending(),
                "recovery must yield after its first page"
            );
            let healthy = service
                .deps
                .store
                .seed_view_for_test(
                    "healthy",
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            service
                .deps
                .store
                .with_pin_for_test("healthy", |pinned| {
                    pinned.append("healthy", &healthy.view_id, &[notice()])
                })
                .await
                .unwrap();
            let db = rusqlite::Connection::open(dir.path().join("ledger/healthy/ledger-v4.sqlite"))
                .unwrap();
            assert_eq!(
                db.query_row(
                    "SELECT kind FROM transcript_rows WHERE (id & 4294967295) = 1",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
                "notice"
            );
            let db = rusqlite::Connection::open(
                dir.path()
                    .join("ledger")
                    .join(CHAT)
                    .join("ledger-v4.sqlite"),
            )
            .unwrap();
            db.execute(
                "UPDATE transcript_rows SET payload_json = ? WHERE (id & 4294967295) = 1002",
                [r#"{"providerMeta":null,"value":{}}"#],
            )
            .unwrap();

            let error = boundary.await.unwrap_err();
            assert_eq!(
                garcon_ledger::errors::safe_fence_diagnostic(error.as_ref()).cause_code,
                "UNDECODABLE_LEDGER_ROW"
            );
            assert!(service.is_pending(&intent));
            assert_eq!(
                db.query_row(
                    "SELECT content_start_ordinal FROM transcript_views WHERE status = 'current'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn handoff_tail_cannot_apply_after_its_intent_is_discharged_between_pages() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, _) = service(dir.path()).await;
            let intent = decide(&service).await;
            let view = transcript_view_id(VIEW).unwrap();
            service
                .deps
                .store
                .with_pin_for_test(CHAT, |pinned| {
                    pinned.append(CHAT, &view, &vec![notice(); 1001])
                })
                .await
                .unwrap();
            let mut boundary = std::pin::pin!(service.apply_ledger_boundary(&intent));
            assert!(
                futures::poll!(boundary.as_mut()).is_pending(),
                "tail must yield between pages"
            );
            service
                .deps
                .ownership
                .apply_handoff_decision(&intent.operation_id)
                .await
                .unwrap();
            service
                .deps
                .ownership
                .complete_handoff(&intent.operation_id)
                .await
                .unwrap();

            let error = boundary.await.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::OWNERSHIP_TRANSFER_PENDING
            );
            assert_eq!(
                service
                    .deps
                    .store
                    .with_pin_for_test(CHAT, |pinned| pinned.high_watermark(CHAT))
                    .await
                    .unwrap()
                    .ordinal,
                1002
            );
            assert_eq!(
                service
                    .deps
                    .store
                    .with_pin_for_test(CHAT, |pinned| pinned.current_view(CHAT))
                    .await
                    .unwrap()
                    .unwrap()
                    .content_start_ordinal,
                1
            );
        })
        .await;
}

#[tokio::test]
async fn handoff_tail_cannot_advance_a_replaced_or_recreated_view() {
    LocalSet::new()
        .run_until(async {
            for recreate in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let (service, _) = service(dir.path()).await;
                let intent = decide(&service).await;
                let view = transcript_view_id(VIEW).unwrap();
                let store = &service.deps.store;
                let original_head = store
                    .with_pin_for_test(CHAT, |pinned| {
                        pinned.append(CHAT, &view, &vec![notice(); 1001])?;
                        pinned.high_watermark(CHAT)
                    })
                    .await
                    .unwrap();
                let mut successor = if recreate {
                    None
                } else {
                    Some(
                        store
                            .stage_view_for_test(
                                CHAT,
                                garcon_ledger::store::StageViewInput {
                                    view_id: transcript_view_id("successor").unwrap(),
                                    content_start_ordinal: 1,
                                    rows: &[notice()],
                                },
                            )
                            .await
                            .unwrap(),
                    )
                };

                let recovery = service
                    .capture_recovery(&intent, RecoveryStep::LedgerBoundary)
                    .unwrap();
                let mut boundary = std::pin::pin!(service.execute_step(&recovery));
                assert!(
                    futures::poll!(boundary.as_mut()).is_pending(),
                    "tail must yield between pages"
                );
                let error = if let Some(staged) = &mut successor {
                    let pin = store.pin_chat_for_test(CHAT).await.unwrap();
                    service
                        .deps
                        .ledger
                        .replace_managed_current_view(staged, &pin)
                        .unwrap();
                    drop(pin);
                    boundary.await.unwrap_err()
                } else {
                    let key = store.capture_chat_key(CHAT).unwrap();
                    let mut deletion =
                        std::pin::pin!(service.deps.ledger.delete_managed_chat(&key));
                    assert!(futures::poll!(deletion.as_mut()).is_pending());
                    let error = boundary.await.unwrap_err();
                    deletion.await.unwrap();
                    store
                        .with_pin_for_test(CHAT, |pinned| {
                            pinned.initialize_current_view(
                                CHAT,
                                InitializeViewInput {
                                    view_id: Some(view.clone()),
                                    content_start_ordinal: 1,
                                    rows: &vec![notice(); original_head.ordinal as usize],
                                },
                            )
                        })
                        .await
                        .unwrap();
                    error
                };
                if recreate {
                    assert!(
                        matches!(error.downcast_ref(), Some(LedgerAdmissionError::Retired)),
                        "{error}"
                    );
                } else {
                    assert!(
                        matches!(error.downcast_ref(), Some(LedgerError::StaleView { .. })),
                        "{error}"
                    );
                }
                let (head, current, rows) = store
                    .with_pin_for_test(CHAT, |pinned| {
                        Ok((
                            pinned.high_watermark(CHAT)?,
                            pinned.current_view(CHAT)?.unwrap(),
                            pinned.current_rows(CHAT)?,
                        ))
                    })
                    .await
                    .unwrap();
                if recreate {
                    assert_eq!(head, original_head);
                } else {
                    assert_eq!(head.ordinal, 1);
                }
                assert_eq!(current.content_start_ordinal, 1);
                assert!(
                    !rows
                        .iter()
                        .any(|row| matches!(row.data, LedgerRowData::AgentSwitch { .. }))
                );
            }
        })
        .await;
}

#[tokio::test]
async fn does_not_retry_a_boundary_discharged_during_background_recovery() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            let view = transcript_view_id(VIEW).unwrap();
            let store = &service.deps.store;
            store
                .with_pin_for_test(CHAT, |pinned| {
                    pinned.append(CHAT, &view, &vec![notice(); 1001])
                })
                .await
                .unwrap();
            let recovery = service
                .ensure_recovery(&intent, RecoveryStep::LedgerBoundary)
                .unwrap();
            let mut attempt = std::pin::pin!(service.attempt_recovery(&recovery, 0));
            assert!(futures::poll!(attempt.as_mut()).is_pending());
            service
                .deps
                .ownership
                .apply_handoff_decision(&intent.operation_id)
                .await
                .unwrap();
            service
                .deps
                .ownership
                .complete_handoff(&intent.operation_id)
                .await
                .unwrap();

            attempt.await;
            assert!(
                !recovery.stop.is_cancelled(),
                "discharge did not signal the retry timer"
            );
            assert!(
                !recovery.scheduled.get(),
                "retry armed for a discharged intent"
            );
            assert!(recovery.step.get() == RecoveryStep::Fenced);
            assert_eq!(runtime.reopen_attempts.get(), 0);
            assert_eq!(
                store
                    .with_pin_for_test(CHAT, |pinned| pinned.high_watermark(CHAT))
                    .await
                    .unwrap()
                    .ordinal,
                1002
            );
        })
        .await;
}

#[tokio::test]
async fn rejects_a_resumed_request_whose_target_differs_from_the_durable_decision() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            let request: AgentHandoffCommandRequest = serde_json::from_value(json!({
                "chatId": CHAT,
                "clientRequestId": "fixture",
                "handoff": {
                    "target": {"agentId": "codex", "executorId": EXECUTOR, "projectPath": "/target", "model": "another-model"},
                    "expectedAgentOwnershipEpoch": "source-epoch"
                }
            })).unwrap();
            let mut target = intent.target.execution;
            target.model = "another-model".into();
            let preparation = service.create_preparation(HandoffPreparationInput {
                chat_id: parse_chat_id(&json!(CHAT)).unwrap(), client_request_id: "fixture".into(), handoff: request.handoff,
                source: service.deps.registry.get_chat(CHAT).unwrap(), target,
                command: Some("Continue".into()), guard_decision: None,
            }).unwrap();

            let error = preparation.prepare(DirectInputPreparationContext {
                signal: &CancellationToken::new(), assert_admission_active: &|| Ok(()),
            }).await.unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::IDEMPOTENCY_CONFLICT);
            assert_eq!(error.status, 409);
            assert_eq!(runtime.reopen_attempts.get(), 0);
            assert!(service.deps.ownership.has_pending(CHAT));
            assert_eq!(service.deps.registry.get_chat(CHAT).unwrap().agent_ownership_epoch, "source-epoch");
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn resumes_background_recovery_at_producer_reopen_after_the_journal_is_discharged() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            runtime.reopen_failures.set(REQUEST_ATTEMPTS);
            let error = service.roll_forward(intent).await.unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::OWNERSHIP_TRANSFER_PENDING
            );
            assert_eq!(runtime.reopen_attempts.get(), REQUEST_ATTEMPTS);
            assert_recovered(&service, 2).await;
            runtime.committed.notified().await;
            assert_eq!(runtime.reopen_attempts.get(), REQUEST_ATTEMPTS + 1);
            assert_recovered(&service, 2).await;
        })
        .await;
}

#[tokio::test]
async fn recovery_fences_a_late_provider_row_before_the_handoff_boundary() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            let producer = service.deps.ledger.open_producer(CHAT, "codex").unwrap();
            let sink = producer.sink();
            let recovery = service
                .ensure_recovery(&intent, RecoveryStep::LedgerBoundary)
                .unwrap();
            let mut attempt = Box::pin(service.recover(recovery, 0));
            assert!(futures::poll!(&mut attempt).is_pending());

            let error = sink
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: ChatMessage::Assistant(AssistantMessage {
                            timestamp: AT.into(),
                            content: "Synthetic late source output".into(),
                            questions: None,
                        }),
                        provider_meta: None,
                    }],
                })
                .expect_err("late source output must be rejected before recovery yields");
            assert!(error.is::<TranscriptSinkClosedError>());
            let rows = service
                .deps
                .store
                .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                .await
                .unwrap();
            assert_eq!(rows.len(), 2);
            assert!(matches!(rows[1].data, LedgerRowData::AgentSwitch { .. }));
            assert!(service.is_pending(&intent));
            assert_eq!(runtime.reopen_attempts.get(), 0);

            attempt.await;
            assert_recovered(&service, 2).await;
            runtime.committed.notified().await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bounds_request_path_roll_forward_and_leaves_the_decision_for_background_recovery() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            let writer = &runtime.journal_writer;
            writer
                .discharge
                .replace(Some((intent.operation_id.clone(), REQUEST_ATTEMPTS)));

            let error = service.roll_forward(intent.clone()).await.unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code, ErrorCode::OWNERSHIP_TRANSFER_PENDING);
            assert_eq!(error.status, 409);
            assert!(error.retryable);
            assert_eq!(writer.discharge_attempts.get(), 3);
            assert!(service.is_pending(&intent));
            assert_eq!(runtime.reopen_attempts.get(), 0);
            assert!(
                service.recoveries.borrow()[&intent.operation_id]
                    .scheduled
                    .get()
            );

            runtime.committed.notified().await;
            assert_eq!(writer.discharge_attempts.get(), 4);
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert_recovered(&service, 2).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn treats_a_retry_dispatched_journal_intent_as_complete_in_armed_background_recovery() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            let writer = &runtime.journal_writer;
            writer
                .discharge
                .replace(Some((intent.operation_id.clone(), REQUEST_ATTEMPTS)));
            let first = service.roll_forward(intent.clone()).await.unwrap_err();
            assert_eq!(
                as_domain_error(first.as_ref()).unwrap().code,
                ErrorCode::OWNERSHIP_TRANSFER_PENDING
            );
            let armed = service.recoveries.borrow()[&intent.operation_id].clone();
            assert!(armed.scheduled.get());

            service.roll_forward(intent).await.unwrap();
            service.drain().await;
            assert!(armed.stop.is_cancelled());
            assert_eq!(writer.discharge_attempts.get(), 4);
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert_recovered(&service, 2).await;
        })
        .await;
}

#[tokio::test]
async fn skips_registry_recovery_when_another_actor_already_applied_and_discharged_the_intent() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            service.apply_ledger_boundary(&intent).await.unwrap();
            let recovery = service
                .ensure_recovery(&intent, RecoveryStep::Registry)
                .unwrap();
            service
                .deps
                .ownership
                .apply_handoff_decision(&intent.operation_id)
                .await
                .unwrap();
            service
                .deps
                .ownership
                .complete_handoff(&intent.operation_id)
                .await
                .unwrap();

            service.recover(recovery, 0).await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert!(service.recoveries.borrow().is_empty());
            assert_recovered(&service, 2).await;
        })
        .await;
}

#[tokio::test]
async fn stops_a_displaced_recovery_when_a_discharged_chat_is_then_deleted() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            service.apply_ledger_boundary(&intent).await.unwrap();
            let recovery = service
                .ensure_recovery(&intent, RecoveryStep::Registry)
                .unwrap();
            service
                .deps
                .ownership
                .apply_handoff_decision(&intent.operation_id)
                .await
                .unwrap();
            service
                .deps
                .ownership
                .complete_handoff(&intent.operation_id)
                .await
                .unwrap();
            service.deps.ownership.delete(CHAT).await.unwrap();

            service.recover(recovery.clone(), 0).await;
            assert!(recovery.step.get() == RecoveryStep::Fenced);
            assert!(
                !service
                    .recoveries
                    .borrow()
                    .contains_key(&intent.operation_id)
            );
            assert!(!recovery.scheduled.get());
            assert_eq!(runtime.reopen_attempts.get(), 0);
            assert!(service.deps.registry.get_chat(CHAT).is_none());
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_scheduled_recovery_retry_does_not_keep_the_service_alive() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            runtime.reopen_failures.set(1);
            let recovery = service
                .ensure_recovery(&intent, RecoveryStep::LedgerBoundary)
                .unwrap();
            service.recover(recovery.clone(), 0).await;
            assert!(recovery.scheduled.get());
            let weak = Rc::downgrade(&service);
            drop(service);
            assert!(weak.upgrade().is_none());
            tokio::time::sleep(retry_delay(0) * 2).await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn recovers_later_chats_while_an_earlier_handoff_remains_blocked() {
    LocalSet::new()
        .run_until(async {
            const LATER: &str = "1795810498301001";
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let earlier = decide(&service).await;
            let later = decide_in(&service, LATER).await;
            let (release, held) = tokio::sync::oneshot::channel();
            runtime.hold_for.set(Some(CHAT));
            runtime.hold_reopen.replace(Some(held));

            tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(service.recover_pending_handoffs(), async {
                    while !runtime.reopened.borrow().iter().any(|chat| chat == CHAT) {
                        runtime.reopen_started.notified().await;
                    }
                    runtime.committed.notified().await;
                    assert!(
                        service
                            .recoveries
                            .borrow()
                            .contains_key(&earlier.operation_id)
                    );
                    assert!(
                        !service
                            .recoveries
                            .borrow()
                            .contains_key(&later.operation_id)
                    );
                    assert_eq!(
                        service
                            .deps
                            .registry
                            .get_chat(LATER)
                            .unwrap()
                            .agent_ownership_epoch,
                        "target-epoch"
                    );
                    release.send(()).unwrap();
                });
            })
            .await
            .expect("a blocked producer prevented independent handoff recovery");

            assert!(service.recoveries.borrow().is_empty());
            assert_recovered(&service, 2).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn returns_after_one_failed_recovery_attempt_and_retries_that_operation_independently() {
    LocalSet::new()
        .run_until(async {
            const LATER: &str = "1795810498301001";
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let earlier = decide(&service).await;
            decide_in(&service, LATER).await;
            runtime.reopen_failure_chat.set(Some(CHAT));
            runtime.reopen_failures.set(1);

            service.recover_pending_handoffs().await;
            assert!(
                service.recoveries.borrow()[&earlier.operation_id]
                    .scheduled
                    .get()
            );
            assert_eq!(
                runtime
                    .reopened
                    .borrow()
                    .iter()
                    .filter(|chat| *chat == CHAT)
                    .count(),
                1
            );
            assert!(runtime.reopened.borrow().iter().any(|chat| chat == LATER));
            assert!(!service.deps.ownership.has_pending(LATER));

            service.drain().await;
            assert_eq!(runtime.reopen_attempts.get(), 3);
            assert_eq!(runtime.reopened.borrow().last().unwrap(), CHAT);
            assert!(service.recoveries.borrow().is_empty());
            assert_recovered(&service, 2).await;
        })
        .await;
}
#[tokio::test(start_paused = true)]
async fn cancels_scheduled_recovery_retries_during_shutdown() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            runtime.reopen_failures.set(1);
            service.recover_pending_handoffs().await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert!(
                service.recoveries.borrow()[&intent.operation_id]
                    .scheduled
                    .get()
            );

            service.shutdown();
            service.drain().await;
            tokio::time::advance(retry_delay(0)).await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert!(service.recoveries.borrow().is_empty());
            assert_recovered(&service, 2).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn does_not_schedule_a_retry_when_an_active_recovery_fails_after_shutdown() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            runtime.reopen_failures.set(1);
            let (release, hold) = tokio::sync::oneshot::channel();
            runtime.hold_reopen.replace(Some(hold));
            let recovery = service
                .ensure_recovery(&intent, RecoveryStep::LedgerBoundary)
                .unwrap();

            tokio::join!(service.recover(recovery.clone(), 0), async {
                runtime.reopen_started.notified().await;
                service.shutdown();
                release.send(()).unwrap();
            });
            assert!(!recovery.scheduled.get());
            service.drain().await;
            tokio::time::advance(retry_delay(0)).await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert_recovered(&service, 2).await;
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn stops_decided_handoff_roll_forward_retries_during_shutdown() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (service, runtime) = service(dir.path()).await;
            let intent = decide(&service).await;
            runtime.reopen_failures.set(REQUEST_ATTEMPTS);

            let (outcome, ()) = tokio::join!(service.roll_forward(intent), async {
                runtime.reopen_started.notified().await;
                assert_eq!(runtime.reopen_attempts.get(), 1);
                service.shutdown();
            });
            assert_eq!(
                outcome.unwrap_err().to_string(),
                "Agent handoff service shut down"
            );
            service.drain().await;
            tokio::time::advance(retry_delay(0)).await;
            assert_eq!(runtime.reopen_attempts.get(), 1);
            assert_recovered(&service, 2).await;
        })
        .await;
}
