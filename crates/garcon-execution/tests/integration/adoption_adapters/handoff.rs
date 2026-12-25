use std::{cell::Cell, collections::HashSet, path::Path, time::Duration};

use garcon_base::{
    interactive_deadline::{
        INTERACTIVE_EXECUTOR_WAIT_MS, SENT_READ_GRACE_MS, interactive_deadline,
    },
    json_file_store::JsonFileStore,
    keyed_lock::LockAborted,
};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, DecideHandoff, OwnershipAgent, OwnershipAgentDirectory,
        OwnershipJournalOptions, OwnershipLedger,
    },
    agent_ownership_journal_format::{
        AgentHandoffIntent, HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark,
    },
    carryover::{
        compaction::{CarryOverCompaction, CarryOverCompactionInput, CarryOverCompactionOperation},
        outcome::CarryOverOutcome,
        prepared_store::{PreparedCarryoverStore, TakePreparedCarryover},
    },
    registry_contracts::ChatRegistrySnapshot,
    store::{ChatRegistryOptions, RegistryWriteFailure, RegistryWriter},
};
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    api_providers::ApiProtocol,
    chat_command_contracts::{AgentHandoffCommandRequest, AgentHandoffRequest},
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{AssistantMessage, ChatMessage},
    error_codes::ErrorCode,
    preambles::{ChatPreambleSelection, PendingPreambleBoundary},
    project_resolution::ProjectResolution,
    transcript_seed::CarriedContext,
};
use garcon_execution::{
    agent_handoff_command::assert_agent_handoff_idle,
    agent_handoff_service::{
        AgentHandoffOptions, AgentHandoffService, DecideHandoffWork, HandoffDecisionGuard,
        HandoffPreparationInput, HandoffRuntimePorts,
    },
    agent_handoff_target::{AgentHandoffTargetResolver, ResolveHandoffTarget},
    catalog_service::AgentCatalogService,
    chat_execution_control_repository::{
        ChatExecutionControlRepository, InMemoryChatExecutionControlRepository,
    },
    chat_execution_control_transitions::{TransitionContext, enqueue_control_input},
    command_project_path::StartProjectUnavailableError,
    control_state::StoredControlInput,
    session_commands::CommandExecutionControlError,
    types::{DirectInputPreparationContext, ExecutionOperationResult},
};
use garcon_interface::{
    domain_error::as_domain_error,
    producer::{AgentProducedRow, AgentProducerEvent},
    services::{AgentEndpoints, AgentLiteralExecution},
};
use garcon_js::OptionalNullable;
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    errors::{LedgerError, TranscriptSinkClosedError},
    service::TranscriptLedgerService,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::*;

const VIEW: &str = "handoff-test-view";
const AT: &str = "2026-01-01T00:00:00.000Z";

struct Target {
    integration: RefCell<Rc<AgentIntegration>>,
    lookups: RefCell<Vec<AgentExecutionTarget>>,
    available_project: Cell<bool>,
}

impl Target {
    fn integration(literal: bool, bypass_only: bool) -> Rc<AgentIntegration> {
        let mut target = Rc::into_inner(fixture_integration(None, None)).unwrap();
        target.catalog = Rc::new(Catalog);
        target.descriptor.supported_permission_modes = vec![if bypass_only {
            PermissionMode::ManualBypass
        } else {
            PermissionMode::Default
        }];
        target.literal_execution = literal.then(|| AgentLiteralExecution {
            selection_label: "Mode".into(),
            input_format_by_model: json!({}).into(),
            command_models: Vec::new(),
        });
        Rc::new(target)
    }

    fn lookup(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        self.lookups.borrow_mut().push(target.clone());
        (target.agent_id == "test").then(|| self.integration.borrow().clone())
    }
}

struct Catalog;

#[async_trait(?Send)]
impl AgentCatalog for Catalog {
    async fn snapshot(&self, _: AgentCatalogRequest) -> ExecutorResult<AgentCatalogSnapshot> {
        Ok(catalog_snapshot())
    }
}

fn catalog_snapshot() -> AgentCatalogSnapshot {
    AgentCatalogSnapshot {
        models: vec![],
        default_model: "target-model".into(),
        generation: None,
        requires_strict_model_discovery: false,
    }
}

#[derive(Default)]
struct Budget {
    reads: RefCell<Vec<(&'static str, ExecutorCallOptions)>>,
}

impl Budget {
    async fn check(&self, operation: &'static str, options: ExecutorCallOptions) {
        self.reads.borrow_mut().push((operation, options));
        tokio::time::advance(Duration::from_secs(5)).await;
    }
}

#[async_trait(?Send)]
impl AgentCatalog for Budget {
    async fn snapshot(&self, request: AgentCatalogRequest) -> ExecutorResult<AgentCatalogSnapshot> {
        self.check(
            "catalog",
            ExecutorCallOptions {
                signal: Some(request.signal),
                dispatch_deadline: request.dispatch_deadline,
                timeout_ms: request.timeout_ms,
            },
        )
        .await;
        Ok(catalog_snapshot())
    }
}

#[async_trait(?Send)]
impl AgentEndpoints for Budget {
    async fn validate(
        &self,
        _: AgentEndpointSelection,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.check("validate", options.unwrap()).await;
        Ok(())
    }
}

impl ExecutionIntegrationDirectory for Target {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        self.lookup(target)
            .ok_or_else(|| "Unknown fixture integration".into())
    }
    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        self.lookup(target)
    }
    fn integrations_for(&self, _: &str) -> ExecutorResult<Vec<Rc<AgentIntegration>>> {
        unused()
    }
    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

impl OwnershipAgentDirectory for Target {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

struct LedgerPort(Rc<TranscriptLedgerStore>);

#[async_trait(?Send)]
impl OwnershipLedger for LedgerPort {
    async fn delete_chat(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.0.delete_chat_for_test(chat_id).await
    }
}

struct Planner {
    mode: &'static str,
    target: Rc<Target>,
    calls: RefCell<Vec<(String, String, String)>>,
    started: Notify,
    before_plan: RefCell<Option<Box<dyn Fn()>>>,
}

#[async_trait(?Send)]
impl CarryOverCompaction for Planner {
    async fn plan_for(
        &self,
        input: CarryOverCompactionInput<'_>,
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        assert!(input.operation == CarryOverCompactionOperation::AgentSwitch);
        assert_eq!(input.chat_id, CHAT);
        self.calls.borrow_mut().push((
            input.destination.agent_id,
            input.destination.model,
            input.destination.prompt.unwrap(),
        ));
        let signal = input.signal.unwrap();
        assert!(!signal.is_cancelled());
        if let Some(check) = self.before_plan.borrow().as_ref() {
            check();
            assert!(input.messages.iter().any(|message| matches!(
                message,
                ChatMessage::Assistant(message) if message.content == "Fixture result"
            )));
        }
        self.started.notify_one();
        match self.mode {
            "fail" => Err("compaction failed".into()),
            "cancel" => {
                signal.cancelled().await;
                Err(LockAborted.into())
            }
            "literal" => {
                self.target
                    .integration
                    .replace(Target::integration(true, false));
                Ok(CarryOverOutcome::NoHistory)
            }
            "compacted" => Ok(CarryOverOutcome::Compacted {
                context: CarriedContext {
                    prefix: "Prepared context".into(),
                    summary_truncated: None,
                },
                summary: "Prepared summary".into(),
            }),
            _ => Ok(CarryOverOutcome::NoHistory),
        }
    }
}

#[derive(Default)]
struct Runtime {
    effects: RefCell<Vec<&'static str>>,
    inspect: RefCell<Option<RuntimeProbe>>,
}

type RuntimeProbe = Box<dyn Fn(&str)>;

#[derive(Default)]
struct RegistryProbe {
    disk: JsonFileStore,
    before_write: RefCell<Option<Box<dyn Fn()>>>,
}

#[async_trait(?Send)]
impl RegistryWriter for RegistryProbe {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        if let Some(check) = self.before_write.borrow_mut().take() {
            check();
        }
        RegistryWriter::write(&self.disk, path, snapshot).await
    }
}

impl Runtime {
    fn publish(&self, effect: &'static str) {
        self.effects.borrow_mut().push(effect);
        if let Some(inspect) = self.inspect.borrow().as_ref() {
            inspect(effect);
        }
    }
}

#[async_trait(?Send)]
impl HandoffRuntimePorts for Runtime {
    async fn reopen_producer(&self, _: &str) -> ExecutionOperationResult<()> {
        self.publish("reopen");
        Ok(())
    }
    async fn on_committed(&self, _: &str) -> ExecutionOperationResult<()> {
        self.publish("commit");
        Ok(())
    }
}

struct Fixture {
    target: Rc<Target>,
    chats: Rc<ChatRegistry>,
    ownership: Rc<AgentOwnershipJournal>,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    planner: Rc<Planner>,
    runtime: Rc<Runtime>,
    prepared: Rc<PreparedCarryoverStore>,
    service: Rc<AgentHandoffService>,
    inspected: Rc<RefCell<Vec<ProjectInspection>>>,
    budget: Option<Rc<Budget>>,
    registry_write: Rc<RegistryProbe>,
}

type ProjectInspection = (String, String, Option<f64>);

impl Fixture {
    async fn new(root: &Path, compaction: &'static str) -> Self {
        let registry_write = Rc::new(RegistryProbe::default());
        let chats = ChatRegistry::open_with_options(
            root,
            ChatRegistryOptions {
                writer: registry_write.clone(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let mut source = NewChatRegistryEntry::new(
            parse_chat_id(&json!(CHAT)).unwrap(),
            "test".into(),
            "source-model".into(),
            "/source".into(),
            ChatPreambleSelection {
                revision: 1,
                ordered_preamble_ids: vec![],
            },
        );
        source.entry.agent_ownership_epoch = "source".into();
        source.entry.agent_session_id = Some("old-session".into());
        chats.add_chat(source).unwrap();
        chats.flush().await.unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(
                root.join("ledger").to_str().unwrap(),
                Default::default(),
            )
            .unwrap(),
        );
        store
            .seed_view_for_test(
                CHAT,
                InitializeViewInput {
                    view_id: Some(transcript_view_id(VIEW).unwrap()),
                    content_start_ordinal: 1,
                    rows: &[LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::ProviderRow {
                            message: ChatMessage::Assistant(AssistantMessage {
                                timestamp: AT.into(),
                                content: "Fixture result".into(),
                                questions: None,
                            }),
                        },
                    }],
                },
            )
            .await
            .unwrap();
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            Default::default(),
        ));
        let target = Rc::new(Target {
            integration: RefCell::new(Target::integration(false, false)),
            lookups: RefCell::default(),
            available_project: Cell::new(true),
        });
        let ownership = AgentOwnershipJournal::open(
            root,
            chats.clone(),
            target.clone(),
            Rc::new(LedgerPort(store.clone())),
            Rc::new(|_| true),
            OwnershipJournalOptions::default(),
        )
        .await
        .unwrap();
        let budget = (compaction == "budget").then(|| Rc::new(Budget::default()));
        if let Some(budget) = &budget {
            let mut integration = Rc::into_inner(Target::integration(false, false)).unwrap();
            integration.endpoints = Some(budget.clone());
            integration.catalog = budget.clone();
            target.integration.replace(Rc::new(integration));
            std::fs::write(
                root.join("api-providers.json"),
                include_bytes!(
                    "../../../../garcon-stores/tests/fixtures/api-provider-endpoint-resolver.json"
                ),
            )
            .unwrap();
            std::fs::write(
                root.join("api-provider-assignments.json"),
                json!({"version":1, "revision":0, "assignments":{(REMOTE):["acme"]}}).to_string(),
            )
            .unwrap();
        } else {
            ApiProviderAssignmentStore::initialize_fresh_workspace(root)
                .await
                .unwrap();
        }
        let path = root.to_str().unwrap();
        let endpoints = Rc::new(ApiProviderEndpointResolver::new(
            ApiProviderAccess::new(
                ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
                    .await
                    .unwrap(),
                ApiProviderAssignmentStore::open(path).await.unwrap(),
                Rc::new(|_| true),
            ),
            Rc::new(|_, _| Ok(vec![ApiProtocol::OpenAiCompatible])),
        ));
        let integrations = Rc::new(AgentDirectory::new(target.clone()));
        let catalog = Rc::new(AgentCatalogService::new(
            integrations.clone(),
            endpoints.clone(),
        ));
        let inspected = Rc::new(RefCell::new(Vec::new()));
        let resolver = AgentHandoffTargetResolver::new(
            integrations,
            Rc::new({
                let target = target.clone();
                let inspected = inspected.clone();
                let budget = budget.clone();
                move |path, executor, options| {
                    inspected
                        .borrow_mut()
                        .push((path, executor, options.dispatch_deadline));
                    let reply = if target.available_project.get() {
                        json!({"kind":"available","effectiveProjectKey":"/canonical"})
                    } else {
                        json!({"kind":"unavailable","reason":"not-found"})
                    };
                    let budget = budget.clone();
                    Box::pin(async move {
                        if let Some(budget) = budget {
                            budget.check("inspect", options).await;
                        }
                        Ok(serde_json::from_value::<ProjectResolution>(reply).unwrap())
                    })
                }
            }),
            endpoints,
            catalog,
        );
        let planner = Rc::new(Planner {
            mode: compaction,
            target: target.clone(),
            calls: RefCell::default(),
            started: Notify::new(),
            before_plan: RefCell::default(),
        });
        let runtime = Rc::new(Runtime::default());
        let prepared = Rc::new(PreparedCarryoverStore::default());
        let service = AgentHandoffService::new(AgentHandoffOptions {
            chat_mutation_lock: Rc::new(garcon_base::keyed_lock::KeyedLock::new()),
            registry: chats.clone(),
            resolver,
            ownership: ownership.clone(),
            ledger: ledger.clone(),
            store: store.clone(),
            carryover: planner.clone(),
            prepared: prepared.clone(),
            runtime: runtime.clone(),
            new_ownership_epoch: None,
        });
        Self {
            target,
            chats,
            ownership,
            store,
            ledger,
            planner,
            runtime,
            prepared,
            service,
            inspected,
            budget,
            registry_write,
        }
    }

    fn handoff(
        &self,
        agent: &str,
        executor: &str,
        thinking: Option<ThinkingMode>,
    ) -> AgentHandoffRequest {
        let mut request = json!({
            "chatId":CHAT,"clientRequestId":"fixture",
            "handoff": {
                "expectedAgentOwnershipEpoch": self.chats.get_chat(CHAT).unwrap().agent_ownership_epoch,
                "target":{"agentId":agent,"executorId":executor,"projectPath":"/destination","model":"target-model"}
            }
        });
        if let Some(thinking) = thinking {
            request["handoff"]["target"]["thinkingMode"] = json!(thinking);
        }
        serde_json::from_value::<AgentHandoffCommandRequest>(request)
            .unwrap()
            .handoff
    }

    async fn prepare(
        &self,
        executor: &str,
        id: &str,
        command: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        self.prepare_with_guard(executor, id, command, None, &|| Ok(()))
            .await
    }

    async fn prepare_with_guard(
        &self,
        executor: &str,
        id: &str,
        command: Option<&str>,
        guard_decision: Option<Rc<dyn HandoffDecisionGuard>>,
        assert_admission_active: &dyn Fn() -> ExecutionOperationResult<()>,
    ) -> ExecutionOperationResult<()> {
        let source = self.chats.get_chat(CHAT).unwrap();
        let handoff = self.handoff("test", executor, None);
        let target = ResolvedAgentHandoffTarget {
            executor_id: OptionalNullable::some(executor.into()),
            project_path: Some("/canonical".into()),
            agent_id: "test".into(),
            model: "target-model".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            agent_settings: self
                .target
                .integration
                .borrow()
                .settings
                .defaults()
                .unwrap(),
        };
        let signal = CancellationToken::new();
        self.service
            .create_preparation(HandoffPreparationInput {
                chat_id: parse_chat_id(&json!(CHAT)).unwrap(),
                client_request_id: id.into(),
                handoff,
                source,
                target,
                command: command.map(str::to_owned),
                guard_decision,
            })?
            .prepare(DirectInputPreparationContext {
                signal: &signal,
                assert_admission_active,
            })
            .await
            .map(|_| ())
    }

    async fn resolve(
        &self,
        handoff: &AgentHandoffRequest,
        require_explicit_bypass: bool,
        deadline: f64,
    ) -> ExecutionOperationResult<ResolvedAgentHandoffTarget> {
        self.service
            .resolve_target(ResolveHandoffTarget {
                chat: &self.chats.get_chat(CHAT).unwrap(),
                handoff,
                require_explicit_bypass,
                deadline,
                signal: None,
            })
            .await
    }

    fn check_not_decided(&self) {
        let source = self.chats.get_chat(CHAT).unwrap();
        assert_eq!(source.agent_ownership_epoch, "source");
        assert_eq!(source.agent_session_id.as_deref(), Some("old-session"));
        assert!(self.ownership.pending_handoffs().is_empty());
        assert_eq!(
            self.store
                .with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                .unwrap()
                .len(),
            1
        );
    }
}

struct InspectDecision {
    before: Box<dyn Fn()>,
    after: Box<dyn Fn(&AgentHandoffIntent)>,
}

struct WaitForControl {
    repository: InMemoryChatExecutionControlRepository,
    reached: Notify,
    proceed: Notify,
}

#[async_trait(?Send)]
impl HandoffDecisionGuard for WaitForControl {
    async fn decide(
        &self,
        work: DecideHandoffWork<'_>,
    ) -> ExecutionOperationResult<AgentHandoffIntent> {
        self.reached.notify_one();
        self.proceed.notified().await;
        assert_agent_handoff_idle(&self.repository.load(CHAT), false)?;
        work().await
    }
}

#[tokio::test]
async fn preserves_delayed_control_input_on_the_source_when_it_arrives_before_a_promptless_decision()
 {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "fail").await;
            let producer = f.ledger.open_producer(CHAT, "test").unwrap();
            let guard = Rc::new(WaitForControl {
                repository: InMemoryChatExecutionControlRepository::new("server".into()),
                reached: Notify::new(),
                proceed: Notify::new(),
            });
            let input = StoredControlInput {
                content: "Synthetic delayed result".into(),
                transcript_view_id: VIEW.into(),
                created_at: AT.into(),
                receipt: None,
                inter_agent_message: None,
            };
            let check = || Ok(());
            let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    f.prepare_with_guard(REMOTE, "fixture", None, Some(guard.clone()), &check),
                    async {
                        guard.reached.notified().await;
                        assert!(producer.closed());
                        f.check_not_decided();
                        let next = enqueue_control_input(
                            &guard.repository.load(CHAT),
                            &input,
                            &TransitionContext {
                                now: AT,
                                new_id: &|| "delayed-control".into(),
                                unsettled_queue_receipt_keys: &HashSet::new,
                            },
                        );
                        assert!(next.changed);
                        guard.repository.save(CHAT, Rc::new(next.next)).unwrap();
                        guard.proceed.notify_one();
                    }
                )
            })
            .await
            .unwrap();
            let error = result.unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<CommandExecutionControlError>()
                    .unwrap()
                    .validation
                    .code,
                ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE
            );
            f.check_not_decided();
            assert!(f.planner.calls.borrow().is_empty());
            assert_eq!(*f.runtime.effects.borrow(), ["reopen"]);
            let pending = &guard.repository.load(CHAT).control_entries;
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].input, input);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn bounds_its_executor_checks_by_one_interactive_deadline() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "budget").await;
            let mut request = f.handoff("test", REMOTE, None);
            request.target.model = "acme-code".into();
            request.target.api_provider_id = OptionalNullable::some("acme".into());
            request.target.model_endpoint_id = OptionalNullable::some("acme_openai".into());
            let deadline = interactive_deadline();
            let token = CancellationToken::new();
            let target = f
                .service
                .resolve_target(ResolveHandoffTarget {
                    chat: &f.chats.get_chat(CHAT).unwrap(),
                    handoff: &request,
                    require_explicit_bypass: false,
                    deadline,
                    signal: Some(&token),
                })
                .await
                .unwrap();
            assert_eq!(target.model, "acme-code");
            let reads = f.budget.as_ref().unwrap().reads.borrow();
            assert_eq!(reads.len(), 3);
            for ((operation, options), (expected, elapsed)) in reads.iter().zip([
                ("inspect", 0.0),
                ("catalog", 5_000.0),
                ("validate", 10_000.0),
            ]) {
                assert_eq!(*operation, expected);
                assert_eq!(options.dispatch_deadline, Some(deadline));
                assert_eq!(
                    options.timeout_ms,
                    Some(INTERACTIVE_EXECUTOR_WAIT_MS - elapsed + SENT_READ_GRACE_MS)
                );
                assert!(
                    options
                        .signal
                        .as_ref()
                        .is_some_and(|signal| !signal.is_cancelled())
                );
            }
            f.check_not_decided();
        })
        .await;
}

#[tokio::test]
async fn recovers_durable_handoffs_even_when_the_destination_now_requires_literal_execution() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "fail").await;
            let target = f
                .resolve(
                    &f.handoff("test", REMOTE, None),
                    false,
                    interactive_deadline(),
                )
                .await
                .unwrap();
            f.ownership
                .decide_handoff(DecideHandoff {
                    operation_id: "fixture-decision".into(),
                    client_request_id: "fixture".into(),
                    submitted_target_hash: "a".repeat(64),
                    chat_id: CHAT.into(),
                    source: HandoffSource {
                        executor_id: OptionalNullable::ABSENT,
                        agent_id: "test".into(),
                        agent_ownership_epoch: "source".into(),
                    },
                    target,
                    target_agent_ownership_epoch: "target".into(),
                    watermark: TranscriptWatermark {
                        view_id: VIEW.into(),
                        ordinal: 1,
                    },
                })
                .await
                .unwrap();
            f.target.lookups.borrow_mut().clear();
            f.target
                .integration
                .replace(Target::integration(true, false));
            f.service.recover_pending_handoffs().await;
            assert!(f.target.lookups.borrow().is_empty());
            assert!(f.ownership.pending_handoffs().is_empty());
            let current = f.chats.get_chat(CHAT).unwrap();
            assert_eq!(current.executor_id.as_deref(), Some(REMOTE));
            assert_eq!(current.agent_ownership_epoch, "target");
            assert_eq!(*f.runtime.effects.borrow(), ["reopen", "commit"]);
            assert!(matches!(
                f.store
                    .with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                    .unwrap()[1]
                    .data,
                LedgerRowData::AgentSwitch { .. }
            ));
        })
        .await;
}

#[async_trait(?Send)]
impl HandoffDecisionGuard for InspectDecision {
    async fn decide(
        &self,
        work: DecideHandoffWork<'_>,
    ) -> ExecutionOperationResult<AgentHandoffIntent> {
        (self.before)();
        let intent = work().await?;
        (self.after)(&intent);
        Ok(intent)
    }
}

#[tokio::test]
async fn closes_checkpoints_decides_and_rolls_ownership_forward_in_order() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "compacted").await;
            let producer = f.ledger.open_producer(CHAT, "test").unwrap();
            let old_sink = producer.sink();
            let events = Rc::new(RefCell::new(Vec::new()));
            let database = root.path().join("ledger").join(CHAT).join("ledger-v4.sqlite");
            let immutable = format!("{}?immutable=1", url::Url::from_file_path(database).unwrap());
            let durable_rows = move || {
                rusqlite::Connection::open_with_flags(
                    &immutable,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
                )
                .and_then(|db| db.query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get::<_, u32>(0)))
                .ok()
            };
            assert_ne!(durable_rows(), Some(1), "fixture row is already checkpointed");
            f.planner.before_plan.replace(Some(Box::new({
                let events = events.clone();
                let old_sink = old_sink.clone();
                move || {
                    assert!(producer.closed());
                    assert!(
                        old_sink
                            .publish(AgentProducerEvent::Notice {
                                run_id: "old-run".into(),
                                content: "Late source notice".into(),
                                title: None,
                            })
                            .unwrap_err()
                            .is::<TranscriptSinkClosedError>()
                    );
                    assert_eq!(durable_rows(), Some(1));
                    events.borrow_mut().push("plan");
                }
            })));
            let guard = Rc::new(InspectDecision {
                before: Box::new({
                    let (events, ownership) = (events.clone(), f.ownership.clone());
                    move || {
                        assert!(ownership.pending_handoffs().is_empty());
                        events.borrow_mut().push("before-decision");
                    }
                }),
                after: Box::new({
                    let (events, ownership, registry, store) = (
                        events.clone(), f.ownership.clone(), f.chats.clone(), f.store.clone()
                    );
                    move |intent| {
                        assert_eq!(intent.chat_id, CHAT);
                        assert_eq!(intent.operation_id, "agent-handoff:01735cd172522423998f0a4590f2fcd87b22f684bfbf8a95f5e45dc4bacf3031");
                        assert_eq!(intent.watermark.view_id, VIEW);
                        assert_eq!(intent.watermark.ordinal, 1);
                        assert_eq!(ownership.pending_handoffs()[0].operation_id, intent.operation_id);
                        assert_eq!(registry.get_chat(CHAT).unwrap().agent_ownership_epoch, "source");
                        assert_eq!(store.with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT)).unwrap().len(), 1);
                        events.borrow_mut().push("decided");
                    }
                }),
            });
            f.registry_write.before_write.replace(Some(Box::new({
                let (events, ownership, store) = (
                    events.clone(), f.ownership.clone(), f.store.clone()
                );
                move || {
                    assert!(ownership.has_pending(CHAT));
                    assert!(matches!(store.with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT)).unwrap()[1].data, LedgerRowData::AgentSwitch { .. }));
                    assert_eq!(store.with_installed_pin_for_test(CHAT, |pinned| pinned.current_view(CHAT)).unwrap().unwrap().content_start_ordinal, 3);
                    events.borrow_mut().push("registry");
                }
            })));
            f.runtime.inspect.replace(Some(Box::new({
                let (ownership, registry, store, prepared) = (
                    f.ownership.clone(), f.chats.clone(), f.store.clone(), f.prepared.clone()
                );
                move |phase| {
                    let current = registry.get_chat(CHAT).unwrap();
                    let epoch = &current.agent_ownership_epoch;
                    assert_ne!(epoch, "source");
                    assert!(current.agent_session_id.is_none());
                    assert!(matches!(current.pending_preamble_boundary, Some(PendingPreambleBoundary::AgentSwitch { ownership_epoch, .. }) if ownership_epoch == *epoch));
                    assert!(!ownership.has_pending(CHAT));
                    assert!(matches!(store.with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT)).unwrap()[1].data, LedgerRowData::AgentSwitch { .. }));
                    assert_eq!(store.with_installed_pin_for_test(CHAT, |pinned| pinned.current_view(CHAT)).unwrap().unwrap().content_start_ordinal, 3);
                    let prepared = prepared.take(TakePreparedCarryover {
                        chat_id: CHAT,
                        transcript_view_id: VIEW,
                        target_agent_id: "test",
                        target_executor_id: Some(REMOTE),
                        target_ownership_epoch: Some(epoch),
                        client_request_id: Some("fixture"),
                    });
                    if phase == "reopen" {
                        assert!(prepared.is_none());
                    } else {
                        assert!(matches!(prepared, Some(CarryOverOutcome::Compacted { summary, .. }) if summary == "Prepared summary"));
                    }
                }
            })));
            let check = || {
                events.borrow_mut().push("check-admission");
                Ok(())
            };

            f.prepare_with_guard(REMOTE, "fixture", Some("continue"), Some(guard), &check).await.unwrap();
            assert!(
                old_sink
                    .publish(AgentProducerEvent::Notice {
                        run_id: "old-run".into(),
                        content: "Late source notice after cutover".into(),
                        title: None,
                    })
                    .unwrap_err()
                    .is::<TranscriptSinkClosedError>()
            );
            assert_eq!(*events.borrow(), ["check-admission", "check-admission", "check-admission", "plan", "before-decision", "check-admission", "decided", "registry"]);
            assert_eq!(*f.runtime.effects.borrow(), ["reopen", "commit"]);
        })
        .await;
}

#[tokio::test]
async fn tlv5_handoff_01_a_blocked_checkpoint_cannot_reach_the_decision_and_retry_checks_admission()
{
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "compacted").await;
            let first_checkpoint = f.store.checkpoint_for_test(CHAT).await.unwrap();
            let producer = f.ledger.open_producer(CHAT, "test").unwrap();
            let database = root
                .path()
                .join("ledger")
                .join(CHAT)
                .join("ledger-v4.sqlite");
            let reader = rusqlite::Connection::open(&database).unwrap();
            reader.execute_batch("BEGIN").unwrap();
            let read_count = || {
                let count = reader
                    .query_row("SELECT count(*) FROM transcript_rows", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .unwrap();
                u64::try_from(count).unwrap()
            };
            assert_eq!(read_count(), first_checkpoint.ordinal);
            producer
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: ChatMessage::Assistant(AssistantMessage {
                            timestamp: AT.into(),
                            content: "Synthetic row after the WAL reader began".into(),
                            questions: None,
                        }),
                        provider_meta: None,
                    }],
                })
                .unwrap();
            let held_rows = f
                .store
                .with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                .unwrap();
            let expected_ordinal = first_checkpoint.ordinal + 1;
            assert_eq!(held_rows.len() as u64, expected_ordinal);
            assert_eq!(read_count(), first_checkpoint.ordinal);

            let decision_checks = Rc::new(Cell::new(0));
            let guard = Rc::new(InspectDecision {
                before: Box::new({
                    let checks = decision_checks.clone();
                    move || checks.set(checks.get() + 1)
                }),
                after: Box::new(move |intent| {
                    assert_eq!(intent.watermark.view_id, VIEW);
                    assert_eq!(intent.watermark.ordinal, expected_ordinal);
                }),
            });
            let admission_checks = Cell::new(0);
            let blocked = f
                .prepare_with_guard(
                    REMOTE,
                    "checkpoint",
                    Some("continue"),
                    Some(guard.clone()),
                    &|| {
                        assert!(!producer.closed());
                        admission_checks.set(admission_checks.get() + 1);
                        Ok(())
                    },
                )
                .await
                .unwrap_err();
            assert!(
                matches!(
                    blocked.downcast_ref::<LedgerError>(),
                    Some(LedgerError::IncompleteCheckpoint { .. })
                ),
                "{blocked}"
            );
            assert!(producer.closed());
            assert_eq!(admission_checks.get(), 2);
            assert_eq!(decision_checks.get(), 0);
            assert!(f.planner.calls.borrow().is_empty());
            assert!(f.ownership.pending_handoffs().is_empty());
            assert_eq!(
                f.chats.get_chat(CHAT).unwrap().agent_ownership_epoch,
                "source"
            );
            assert_eq!(
                f.store
                    .with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                    .unwrap(),
                held_rows
            );
            assert_eq!(f.runtime.effects.borrow().as_slice(), ["reopen"]);

            reader.execute_batch("ROLLBACK").unwrap();
            let retry_producer = f.ledger.open_producer(CHAT, "test").unwrap();
            let retry_start = admission_checks.get();
            f.prepare_with_guard(REMOTE, "checkpoint", Some("continue"), Some(guard), &|| {
                assert_eq!(
                    retry_producer.closed(),
                    admission_checks.get() - retry_start >= 2
                );
                admission_checks.set(admission_checks.get() + 1);
                Ok(())
            })
            .await
            .unwrap();
            assert_eq!(admission_checks.get(), retry_start + 4);
            assert_eq!(decision_checks.get(), 1);
            assert_eq!(f.planner.calls.borrow().len(), 1);
            assert!(f.ownership.pending_handoffs().is_empty());
            assert_ne!(
                f.chats.get_chat(CHAT).unwrap().agent_ownership_epoch,
                "source"
            );
            let rows = f
                .store
                .with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                .unwrap();
            assert_eq!(&rows[..held_rows.len()], &held_rows);
            assert!(matches!(
                rows[held_rows.len()].data,
                LedgerRowData::AgentSwitch { .. }
            ));
        })
        .await;
}

#[tokio::test]
async fn does_not_persist_an_ownership_decision_when_the_ledger_is_write_fenced() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "fail").await;
            let producer = f.ledger.open_producer(CHAT, "test").unwrap();
            let db = rusqlite::Connection::open(root.path().join("ledger").join(CHAT).join("ledger-v4.sqlite")).unwrap();
            db.execute_batch("CREATE TRIGGER fail_append BEFORE INSERT ON transcript_rows BEGIN SELECT RAISE(FAIL, 'fixture write failed'); END;").unwrap();
            let rows = [LedgerRowDraft {
                at: AT.into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow {
                    message: ChatMessage::Assistant(AssistantMessage {
                        timestamp: AT.into(), content: "Rejected row".into(), questions: None,
                    }),
                },
            }];
            let err = f.store.with_installed_pin_for_test(CHAT, |pinned| pinned.append(CHAT, &transcript_view_id(VIEW).unwrap(), &rows)).unwrap_err();
            assert!(matches!(err.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { .. })));
            assert_eq!(f.store.with_installed_pin_for_test(CHAT, |pinned| pinned.high_watermark(CHAT)).unwrap().ordinal, 1);

            let err = f.prepare(REMOTE, "fixture", Some("continue")).await.unwrap_err();
            assert!(matches!(err.downcast_ref::<LedgerError>(), Some(LedgerError::Fenced { .. })));
            assert!(producer.closed());
            assert_eq!(*f.runtime.effects.borrow(), ["reopen"]);
            assert!(f.planner.calls.borrow().is_empty());
            f.check_not_decided();
        })
        .await;
}

#[tokio::test]
async fn validates_only_the_destination_without_mutating_source_ownership() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "normal").await;
            let request = f.handoff("test", REMOTE, Some(ThinkingMode::None));
            let target = f.resolve(&request, false, 20_000.0).await.unwrap();
            assert_eq!(target.executor_id.as_deref(), Some(REMOTE));
            assert_eq!(target.project_path.as_deref(), Some("/canonical"));
            assert_eq!(target.thinking_mode, ThinkingMode::None);
            assert_eq!(
                f.inspected.borrow().as_slice(),
                [("/destination".into(), REMOTE.into(), Some(20_000.0))]
            );
            assert!(
                f.target
                    .lookups
                    .borrow()
                    .iter()
                    .all(|target| target.executor_id == REMOTE)
            );

            let unsupported = f
                .resolve(&f.handoff("unsupported", REMOTE, None), false, 20_000.0)
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(unsupported.as_ref()).unwrap().code,
                ErrorCode::UNSUPPORTED_AGENT
            );
            f.target.available_project.set(false);
            let unavailable = f.resolve(&request, false, 20_000.0).await.unwrap_err();
            assert_eq!(
                unavailable
                    .downcast_ref::<StartProjectUnavailableError>()
                    .unwrap()
                    .validation
                    .status,
                404
            );
            f.target.available_project.set(true);
            f.target
                .integration
                .replace(Target::integration(true, false));
            let literal = f.resolve(&request, false, 20_000.0).await.unwrap_err();
            let literal = as_domain_error(literal.as_ref()).unwrap();
            assert_eq!(literal.code, ErrorCode::VALIDATION_FAILED);
            assert_eq!(literal.status, 422);
            f.check_not_decided();
        })
        .await;
}

#[tokio::test]
async fn requires_an_explicit_target_bypass_mode_under_the_cli_fallback_policy() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "normal").await;
            f.target
                .integration
                .replace(Target::integration(false, true));
            let mut handoff = f.handoff("test", REMOTE, None);
            let error = f
                .resolve(&handoff, true, interactive_deadline())
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::EXPLICIT_BYPASS_REQUIRED
            );
            handoff.target.permission_mode = Some(PermissionMode::ManualBypass);
            assert_eq!(
                f.resolve(&handoff, true, interactive_deadline())
                    .await
                    .unwrap()
                    .permission_mode,
                PermissionMode::ManualBypass
            );
        })
        .await;
}

#[tokio::test]
async fn fences_a_destination_that_becomes_literal_before_preparation_or_during_compaction() {
    LocalSet::new()
        .run_until(async {
            for before in [true, false] {
                let root = tempfile::tempdir().unwrap();
                let f = Fixture::new(root.path(), "literal").await;
                if before {
                    f.target
                        .integration
                        .replace(Target::integration(true, false));
                }
                let producer = f.ledger.open_producer(CHAT, "test").unwrap();
                let error = f
                    .prepare(REMOTE, "fixture", Some("continue"))
                    .await
                    .unwrap_err();
                assert_eq!(
                    as_domain_error(error.as_ref()).unwrap().code,
                    ErrorCode::VALIDATION_FAILED
                );
                f.check_not_decided();
                assert_eq!(producer.closed(), !before);
                assert_eq!(f.planner.calls.borrow().len(), usize::from(!before));
                assert_eq!(
                    f.runtime.effects.borrow().as_slice(),
                    if before { &[][..] } else { &["reopen"][..] }
                );
            }
        })
        .await;
}

#[tokio::test]
async fn reopens_the_producer_and_leaves_ownership_untouched_when_planning_fails() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "fail").await;
            let producer = f.ledger.open_producer(CHAT, "test").unwrap();
            let error = f
                .prepare(REMOTE, "fixture", Some("continue"))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "compaction failed");
            assert!(producer.closed());
            assert_eq!(*f.runtime.effects.borrow(), ["reopen"]);
            f.check_not_decided();
        })
        .await;
}

#[tokio::test]
async fn cancels_active_carryover_planning_without_deciding_ownership() {
    LocalSet::new()
        .run_until(async {
            for (stop_first, expected) in [
                (true, "Turn interrupted by the user"),
                (false, "Agent handoff service shut down"),
            ] {
                let root = tempfile::tempdir().unwrap();
                let f = Fixture::new(root.path(), "cancel").await;
                let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    tokio::join!(f.prepare(REMOTE, "fixture", Some("continue")), async {
                        f.planner.started.notified().await;
                        if stop_first {
                            f.service.cancel_preparation(CHAT);
                            f.service.shutdown();
                        } else {
                            f.service.shutdown();
                            f.service.cancel_preparation(CHAT);
                        }
                    })
                })
                .await
                .expect("handoff did not reach the carryover planner");
                assert_eq!(result.unwrap_err().to_string(), expected);
                assert_eq!(*f.runtime.effects.borrow(), ["reopen"]);
                f.check_not_decided();
            }
        })
        .await;
}

#[tokio::test]
async fn commits_promptless_switches_and_a_switch_back_without_planning_or_caching_carryover() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let f = Fixture::new(root.path(), "fail").await;
            let mut previous = "source".to_owned();
            for (id, executor) in [("to-remote", REMOTE), ("to-local", "local")] {
                f.prepare(executor, id, None).await.unwrap();
                let row = f.chats.get_chat(CHAT).unwrap();
                assert_eq!(
                    garcon_contract::executors::effective_executor_id(row.executor_id.as_deref()),
                    executor
                );
                assert_ne!(row.agent_ownership_epoch, previous);
                assert!(row.agent_session_id.is_none());
                assert!(f.ownership.pending_handoffs().is_empty());
                assert!(
                    f.prepared
                        .take(TakePreparedCarryover {
                            chat_id: CHAT,
                            transcript_view_id: VIEW,
                            target_agent_id: "test",
                            target_executor_id: Some(executor),
                            target_ownership_epoch: Some(&row.agent_ownership_epoch),
                            client_request_id: Some(id)
                        })
                        .is_none()
                );
                previous = row.agent_ownership_epoch;
            }
            assert!(f.planner.calls.borrow().is_empty());
            assert_eq!(
                *f.runtime.effects.borrow(),
                ["reopen", "commit", "reopen", "commit"]
            );
            assert_eq!(
                f.store
                    .with_installed_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                    .unwrap()
                    .len(),
                3
            );
        })
        .await;
}

#[tokio::test]
async fn refuses_a_legacy_only_ledger_before_closing_the_producer_or_deciding() {
    const LEGACY_CHAT: &str = "1783725900000201";
    LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(30), async {
                let root = tempfile::tempdir().unwrap();
                let f = Fixture::new(root.path(), "fail").await;
                let mut source = NewChatRegistryEntry::new(
                    parse_chat_id(&json!(LEGACY_CHAT)).unwrap(),
                    "test".into(),
                    "source-model".into(),
                    "/source".into(),
                    ChatPreambleSelection {
                        revision: 1,
                        ordered_preamble_ids: vec![],
                    },
                );
                source.entry.agent_ownership_epoch = "source".into();
                source.entry.agent_session_id = Some("old-session".into());
                f.chats.add_chat(source).unwrap();
                f.chats.flush().await.unwrap();
                let directory = root.path().join("ledger").join(LEGACY_CHAT);
                std::fs::create_dir_all(&directory).unwrap();
                let legacy = rusqlite::Connection::open(directory.join("ledger.sqlite")).unwrap();
                garcon_ledger::connection_setup::create_legacy_schema(&legacy).unwrap();
                legacy
                    .execute(
                        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                         VALUES (?, 'current', ?, 1)",
                        rusqlite::params![VIEW, AT],
                    )
                    .unwrap();
                legacy
                    .execute(
                        "INSERT INTO transcript_rows(view_id, ordinal, kind, at, client_message_id, payload_json)
                         VALUES (?, 1, 'provider-row', ?, NULL, ?)",
                        rusqlite::params![
                            VIEW,
                            AT,
                            json!({"providerMeta": null, "value": {
                                "type": "assistant-message", "timestamp": AT, "content": "Fixture result"
                            }})
                            .to_string()
                        ],
                    )
                    .unwrap();
                legacy.close().unwrap();
                let before = std::fs::read(directory.join("ledger.sqlite")).unwrap();
                let key = f.store.register_chat_key(LEGACY_CHAT).unwrap();
                let pin = f.store.probe_existing_pinned(&key).await.unwrap().unwrap();
                let producer = f.ledger.open_producer(LEGACY_CHAT, "test").unwrap();
                drop(pin);

                let agent_settings = f.target.integration.borrow().settings.defaults().unwrap();
                let mut handoff = f.handoff("test", REMOTE, None);
                handoff.expected_agent_ownership_epoch = "source".into();
                let error = f
                    .service
                    .create_preparation(HandoffPreparationInput {
                        chat_id: parse_chat_id(&json!(LEGACY_CHAT)).unwrap(),
                        client_request_id: "legacy".into(),
                        handoff,
                        source: f.chats.get_chat(LEGACY_CHAT).unwrap(),
                        target: ResolvedAgentHandoffTarget {
                            executor_id: OptionalNullable::some(REMOTE.into()),
                            project_path: Some("/canonical".into()),
                            agent_id: "test".into(),
                            model: "target-model".into(),
                            api_provider_id: None,
                            model_endpoint_id: None,
                            model_protocol: None,
                            permission_mode: PermissionMode::Default,
                            thinking_mode: ThinkingMode::None,
                            agent_settings,
                        },
                        command: None,
                        guard_decision: None,
                    })
                    .unwrap()
                    .prepare(DirectInputPreparationContext {
                        signal: &CancellationToken::new(),
                        assert_admission_active: &|| Ok(()),
                    })
                    .await
                    .unwrap_err();
                let domain = as_domain_error(error.as_ref()).unwrap();
                assert_eq!(domain.code, ErrorCode::TRANSCRIPT_UNAVAILABLE);
                assert_eq!((domain.status, domain.retryable), (422, false));
                assert!(
                    std::iter::successors(Some(error.as_ref()), |error| error.source()).any(
                        |error| matches!(
                            error.downcast_ref::<LedgerError>(),
                            Some(LedgerError::LegacyLedgerReadOnly { .. })
                        )
                    ),
                    "{error}"
                );
                assert!(!producer.closed());
                assert!(f.runtime.effects.borrow().is_empty());
                assert!(f.ownership.pending_handoffs().is_empty());
                let unchanged = f.chats.get_chat(LEGACY_CHAT).unwrap();
                assert_eq!(unchanged.agent_ownership_epoch, "source");
                assert_eq!(unchanged.agent_session_id.as_deref(), Some("old-session"));
                assert_eq!(std::fs::read(directory.join("ledger.sqlite")).unwrap(), before);
            })
            .await
            .expect("the legacy handoff refusal did not settle");
        })
        .await;
}
