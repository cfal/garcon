use std::{cell::Cell, path::Path};

use garcon_base::{
    domain_error::as_domain_error, interactive_deadline::interactive_deadline,
    keyed_lock::LockAborted,
};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipJournalOptions,
        OwnershipLedger,
    },
    agent_ownership_journal_format::ResolvedAgentHandoffTarget,
    carryover::{
        compaction::{CarryOverCompaction, CarryOverCompactionInput, CarryOverCompactionOperation},
        outcome::CarryOverOutcome,
        prepared_store::{PreparedCarryoverStore, TakePreparedCarryover},
    },
};
use garcon_contract::{
    chat_command_contracts::{AgentHandoffRequest, parse_agent_handoff_command_request},
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{AssistantMessage, ChatMessage},
    error_codes::ErrorCode,
    preambles::ChatPreambleSelection,
    project_resolution::ProjectResolution,
};
use garcon_execution::{
    agent_handoff_service::{
        AgentHandoffOptions, AgentHandoffService, HandoffPreparationInput, HandoffRuntimePorts,
    },
    agent_handoff_target::{AgentHandoffTargetResolver, ResolveHandoffTarget},
    catalog_service::AgentCatalogService,
    command_project_path::StartProjectUnavailableError,
    types::{DirectInputPreparationContext, ExecutionOperationResult},
};
use garcon_interface::services::AgentLiteralExecution;
use garcon_js::OptionalNullable;
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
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
        let mut target = Rc::into_inner(fixture_integration(None, None, None)).unwrap();
        target.catalog = Rc::new(Catalog);
        target.descriptor.supported_permission_modes = vec![if bypass_only {
            PermissionMode::ManualBypass
        } else {
            PermissionMode::Default
        }];
        target.literal_execution = literal.then(|| AgentLiteralExecution {
            selection_label: "Mode".into(),
            input_format_by_model: json!({}).into(),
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
        Ok(AgentCatalogSnapshot {
            models: vec![],
            default_model: "target-model".into(),
            generation: None,
            requires_strict_model_discovery: false,
        })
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
        self.0.delete_chat(chat_id)
    }
}

struct Planner {
    mode: &'static str,
    target: Rc<Target>,
    calls: RefCell<Vec<(String, String, String)>>,
    started: Notify,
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
            _ => Ok(CarryOverOutcome::NoHistory),
        }
    }
}

#[derive(Default)]
struct Runtime {
    effects: RefCell<Vec<&'static str>>,
}

#[async_trait(?Send)]
impl HandoffRuntimePorts for Runtime {
    async fn reopen_producer(&self, _: &str) -> ExecutionOperationResult<()> {
        self.effects.borrow_mut().push("reopen");
        Ok(())
    }
    async fn on_committed(&self, _: &str) -> ExecutionOperationResult<()> {
        self.effects.borrow_mut().push("commit");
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
}

type ProjectInspection = (String, String, Option<f64>);

impl Fixture {
    async fn new(root: &Path, compaction: &'static str) -> Self {
        let chats = ChatRegistry::open(root).await.unwrap();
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
            TranscriptLedgerStore::new(root.join("ledger").to_str().unwrap(), Default::default())
                .unwrap(),
        );
        store
            .initialize_current_view(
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
        ApiProviderAssignmentStore::initialize_fresh_workspace(root)
            .await
            .unwrap();
        let path = root.to_str().unwrap();
        let endpoints = Rc::new(ApiProviderEndpointResolver::new(
            ApiProviderAccess::new(
                ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
                    .await
                    .unwrap(),
                ApiProviderAssignmentStore::open(path).await.unwrap(),
                Rc::new(|_| true),
            ),
            Rc::new(|_, _| vec![]),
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
                move |path, executor, options| {
                    inspected
                        .borrow_mut()
                        .push((path, executor, options.dispatch_deadline));
                    let reply = if target.available_project.get() {
                        json!({"kind":"available","effectiveProjectKey":"/canonical"})
                    } else {
                        json!({"kind":"unavailable","reason":"not-found"})
                    };
                    Box::pin(async move {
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
        });
        let runtime = Rc::new(Runtime::default());
        let prepared = Rc::new(PreparedCarryoverStore::default());
        let service = AgentHandoffService::new(AgentHandoffOptions {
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
        parse_agent_handoff_command_request(&request)
            .unwrap()
            .handoff
    }

    async fn prepare(
        &self,
        executor: &str,
        id: &str,
        command: Option<&str>,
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
                chat_id: CHAT.into(),
                client_request_id: id.into(),
                handoff,
                source,
                target,
                command: command.map(str::to_owned),
                guard_decision: None,
            })?
            .prepare(DirectInputPreparationContext {
                signal: &signal,
                assert_admission_active: &|| Ok(()),
            })
            .await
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
        assert_eq!(self.store.current_rows(CHAT).unwrap().len(), 1);
    }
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
            assert_eq!(f.store.current_rows(CHAT).unwrap().len(), 3);
        })
        .await;
}
