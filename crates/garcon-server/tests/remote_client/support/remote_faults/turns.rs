//! Controller launch fixture with the production registry, ledger and turn runner.

use std::{path::Path, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{
    domain_error::DomainError, log::create_logger, subscription::Subscription,
    unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
    },
    carryover::{
        context::CreateCarriedContextInput,
        outcome::{CarryOverNotice, CarryOverOutcome},
    },
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_id::ChatId, error_codes::ErrorCode, executors::AgentExecutionTarget,
    preambles::ChatPreambleSelection,
};
use garcon_execution::{
    agent_registry::{AgentRegistry, AgentRegistryOptions},
    chat_owner::ChatSupervisor,
    command_ledger::CommandLedger,
    directory::{AgentDirectory, ExecutionIntegrationDirectory},
    executor_manager_ports::ManagedRemoteExecutor,
    file_mentions_port::ResolveFileMentions,
    runtime_router::{
        AgentRuntimeRouterOptions, LaunchContext, OwnerRuntimeLedger, RegisteredTurnRunner,
        RegisteredTurnRunnerOptions, RoutingChat, RuntimeRouterChats,
    },
    session_types::{PersistedChatExecutionConfig, StartSessionOptions},
    types::ExecutionOperationResult,
};
use garcon_interface::{
    execution::AgentExecutionAdmission,
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    producer::AgentRunFailureDetail,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::{OptionalNullable, SystemClock};
use garcon_ledger::{
    contracts::{LedgerRowData, RunOrigin, RunOutcome, TranscriptView, TranscriptViewId},
    service::{TranscriptCommitWork, TranscriptLedgerService, TranscriptLedgerServiceOptions},
    sqlite_operations::LedgerResult,
    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use tokio::{sync::Notify, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::{AGENT, Fixture, mark};

pub const CHAT: &str = "1783725900000000";

pub fn start_options() -> StartSessionOptions {
    StartSessionOptions {
        on_context_preparation: None,
        raw_command: None,
        images: None,
        model: None,
        permission_mode: None,
        thinking_mode: None,
        agent_settings: None,
        project_path: None,
        client_request_id: None,
        client_message_id: None,
        turn_id: None,
        command_type: None,
        execution_admission: None,
        api_provider_id: OptionalNullable::ABSENT,
        model_endpoint_id: OptionalNullable::ABSENT,
        dispatch_deadline: None,
    }
}

pub struct Turns {
    runner: RegisteredTurnRunner,
    chats: Rc<ChatRegistry>,
    registry: Rc<AgentRegistry>,
    ledger: Rc<TranscriptLedgerService>,
    owners: Rc<ChatSupervisor>,
    store: Rc<TranscriptLedgerStore>,
    changed: Rc<Notify>,
    _subscriptions: Vec<Subscription>,
}

impl Turns {
    pub async fn new(fixture: &Fixture) -> Rc<Self> {
        Self::with_ledger_options(fixture, Default::default()).await
    }

    pub async fn with_ledger_options(
        fixture: &Fixture,
        ledger_options: TranscriptLedgerServiceOptions,
    ) -> Rc<Self> {
        mark("opening the chat registry");
        let root = Path::new(&fixture.project);
        let chats = ChatRegistry::open(root).await.unwrap();
        let mut entry = NewChatRegistryEntry::new(
            ChatId::parse_str(CHAT).unwrap(),
            AGENT.into(),
            "fixture".into(),
            fixture.project.clone(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        entry.entry.executor_id = OptionalNullable::some(fixture.client.id().into());
        assert!(chats.add_chat(entry).unwrap());
        mark("initializing the transcript ledger");
        let store = Rc::new(
            TranscriptLedgerStore::new(root.join("ledger").to_str().unwrap(), Default::default())
                .unwrap(),
        );
        store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
        let ledger = Rc::new(TranscriptLedgerService::new(store.clone(), ledger_options));
        let ports = Rc::new(Ports {
            chats: chats.clone(),
            integration: fixture.integration().await,
            client: fixture.client.clone(),
        });
        let directory = Rc::new(AgentDirectory::new(ports.clone()));
        let logger = Rc::new(create_logger("remote-turn-test"));
        let owners = new_supervisor(root, &chats, &ledger).await;
        let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
            runtime: AgentRuntimeRouterOptions {
                registry: ports,
                directory: directory.clone(),
                ledger: Rc::new(OwnerRuntimeLedger::new(ledger.clone(), owners.clone())),
                unhandled_rejections: Rc::new(install_unhandled_rejection_policy(logger.clone())),
            },
            directory: directory.clone(),
            get_carry_over_revision: Rc::new(|_| "synthetic".into()),
            ownership_transfer_pending: Rc::new(|_| false),
            logger: logger.clone(),
        }));
        mark("opening provider configuration");
        ApiProviderAssignmentStore::initialize_fresh_workspace(root)
            .await
            .unwrap();
        let endpoints = Rc::new(ApiProviderEndpointResolver::new(
            ApiProviderAccess::new(
                ApiProviderStore::open(&fixture.project, Rc::new(SystemClock))
                    .await
                    .unwrap(),
                ApiProviderAssignmentStore::open(&fixture.project)
                    .await
                    .unwrap(),
                Rc::new(|_| true),
            ),
            Rc::new(|_, _| vec![]),
        ));
        let runner = RegisteredTurnRunner::new(RegisteredTurnRunnerOptions {
            chats: chats.clone(),
            directory,
            file_mentions: Rc::new(EmptyInputs),
            registry: registry.clone(),
            ledger: ledger.clone(),
            store: store.clone(),
            adoption: Rc::new(CurrentView(store.clone())),
            endpoints,
            context: Rc::new(EmptyInputs),
            max_sessions: 0.0,
            logger,
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
        });
        let changed = Rc::new(Notify::new());
        let subscriptions = vec![
            registry.bind_transcript_commits(
                &ledger,
                Rc::new(CommandLedger::new(Default::default(), Rc::new(SystemClock)).unwrap()),
            ),
            ledger.subscribe(Rc::new({
                let changed = changed.clone();
                let owners = owners.clone();
                move |event| {
                    if let garcon_ledger::service::TranscriptCommitEvent::RunEnded {
                        chat_id,
                        run_id,
                        ..
                    } = event.as_ref()
                    {
                        // This fixture exercises link and owner settlement, not browser fanout.
                        owners.complete_terminal_for_test(chat_id, run_id).unwrap();
                    }
                    changed.notify_one();
                    TranscriptCommitWork::Complete(Ok(()))
                }
            })),
            Subscription::new(fixture.client.on_availability_changed(Rc::new({
                let (registry, id) = (registry.clone(), fixture.client.id().to_owned());
                move |state| match state {
                    ExecutorAvailability::Ready => registry.execution_session_resumed(&id),
                    ExecutorAvailability::Offline => registry.execution_session_lost(&id),
                    _ => {}
                }
            }))),
        ];
        Rc::new(Self {
            runner,
            chats,
            registry,
            ledger,
            owners,
            store,
            changed,
            _subscriptions: subscriptions,
        })
    }

    pub fn registry(&self) -> &AgentRegistry {
        &self.registry
    }

    pub fn ledger(&self) -> &TranscriptLedgerService {
        &self.ledger
    }

    pub fn owners(&self) -> &ChatSupervisor {
        &self.owners
    }

    pub async fn start(&self, options: StartSessionOptions) -> ExecutionOperationResult<()> {
        self.start_chat(CHAT, options).await
    }

    pub async fn start_chat(
        &self,
        chat: &str,
        options: StartSessionOptions,
    ) -> ExecutionOperationResult<()> {
        mark("starting the turn through the controller");
        self.runner
            .start_session(chat, "Synthetic input", options)
            .await
    }

    pub fn add_chat(&self, fixture: &Fixture, chat: &str) {
        let mut entry = NewChatRegistryEntry::new(
            ChatId::parse_str(chat).unwrap(),
            AGENT.into(),
            "fixture".into(),
            fixture.project.clone(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        entry.entry.executor_id = OptionalNullable::some(fixture.client.id().into());
        assert!(self.chats.add_chat(entry).unwrap());
        self.store
            .initialize_current_view(
                chat,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap();
    }

    pub fn lease(&self, chat: &str) -> Rc<garcon_ledger::producer_lease::ProducerLease> {
        self.registry.runtime_sessions().producer(chat).unwrap()
    }

    pub fn spawn_start(
        self: &Rc<Self>,
        options: StartSessionOptions,
    ) -> JoinHandle<ExecutionOperationResult<()>> {
        let turns = self.clone();
        tokio::task::spawn_local(async move { turns.start(options).await })
    }

    pub async fn stop(&self) {
        self.stop_chat(CHAT).await;
    }

    pub async fn stop_chat(&self, chat: &str) {
        assert!(self.stop_result(chat).await);
    }

    pub async fn stop_result(&self, chat: &str) -> bool {
        self.registry
            .runtime_sessions()
            .abort_session(chat)
            .await
            .unwrap()
    }

    pub async fn drain_commits(&self) {
        mark("draining transcript commit notifications");
        self.ledger.drain_commit_notifications().await;
        assert!(self.registry.events().get_active_turn(CHAT).is_none());
    }

    pub fn running(&self) -> bool {
        self.registry.is_chat_running(CHAT)
    }

    pub fn run_id(&self) -> String {
        self.ledger.active_run_id(CHAT).unwrap()
    }

    pub fn rows(&self) -> Vec<LedgerRowData> {
        self.rows_for(CHAT)
    }

    pub fn rows_for(&self, chat: &str) -> Vec<LedgerRowData> {
        self.store
            .current_rows(chat)
            .unwrap()
            .into_iter()
            .map(|row| row.data)
            .collect()
    }

    pub fn reopen_producer(&self) {
        self.registry
            .runtime_sessions()
            .reopen_producer(CHAT)
            .unwrap();
    }

    pub fn ends(&self) -> Vec<(RunOutcome, RunOrigin, Option<AgentRunFailureDetail>)> {
        self.rows()
            .into_iter()
            .filter_map(|row| match row {
                LedgerRowData::RunEnded {
                    outcome,
                    origin,
                    error,
                } => Some((outcome, origin, error)),
                _ => None,
            })
            .collect()
    }

    pub async fn wait_for_ends(&self, count: usize) {
        self.wait_for_ends_for(CHAT, count).await;
    }

    pub async fn wait_for_ends_for(&self, chat: &str, count: usize) {
        mark(format!("waiting for {count} run-ended ledger rows"));
        loop {
            let ended = self
                .rows_for(chat)
                .iter()
                .filter(|row| matches!(row, LedgerRowData::RunEnded { .. }))
                .count();
            if ended >= count {
                assert_eq!(ended, count);
                return;
            }
            self.changed.notified().await;
        }
    }
}

pub async fn new_supervisor(
    root: &Path,
    chats: &Rc<ChatRegistry>,
    ledger: &Rc<TranscriptLedgerService>,
) -> Rc<ChatSupervisor> {
    Rc::new(ChatSupervisor::new(
        chats.clone(),
        AgentOwnershipJournal::open(
            root,
            chats.clone(),
            Rc::new(EmptyInputs),
            Rc::new(EmptyInputs),
            Rc::new(|_| true),
            Default::default(),
        )
        .await
        .unwrap(),
        ledger.take_ledger_writer().unwrap(),
    ))
}

struct Ports {
    chats: Rc<ChatRegistry>,
    integration: Rc<AgentIntegration>,
    client: Rc<dyn ManagedRemoteExecutor>,
}

impl RuntimeRouterChats for Ports {
    fn get_chat(&self, chat_id: &str) -> Option<RoutingChat> {
        let chat = self.chats.get_chat(chat_id)?;
        Some(RoutingChat {
            agent_id: chat.agent_id,
            agent_session_id: chat.agent_session_id,
            native_session: chat.native_session,
            execution: PersistedChatExecutionConfig {
                executor_id: chat.executor_id,
                project_path: Some(chat.project_path),
                model: Some(chat.model),
                permission_mode: Some(chat.permission_mode.as_str().into()),
                thinking_mode: Some(chat.thinking_mode.as_str().into()),
                agent_settings_by_id: Some(chat.agent_settings_by_id),
            },
        })
    }
}

impl ExecutionIntegrationDirectory for Ports {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        if self.client.availability() != ExecutorAvailability::Offline
            && let Some(found) = self.known_integration(target)
        {
            return Ok(found);
        }
        Err(DomainError::new(
            ErrorCode::EXECUTOR_UNAVAILABLE,
            "Executor is unavailable",
            503,
            true,
        )
        .into())
    }

    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        (target.executor_id == self.client.id() && target.agent_id == AGENT)
            .then(|| self.integration.clone())
    }

    fn integrations_for(&self, executor_id: &str) -> ExecutorResult<Vec<Rc<AgentIntegration>>> {
        assert_eq!(executor_id, self.client.id());
        Ok(vec![self.integration.clone()])
    }

    fn is_ready(&self, executor_id: &str) -> bool {
        executor_id == self.client.id() && self.client.availability() == ExecutorAvailability::Ready
    }
}

struct CurrentView(Rc<TranscriptLedgerStore>);

impl TranscriptViewAdoption for CurrentView {
    fn ensure<'a>(
        &'a self,
        chat: &'a str,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(async move {
            if let Some(signal) = signal {
                signal.check()?;
            }
            Ok(self.0.current_view(chat)?.unwrap())
        })
    }
}

struct EmptyInputs;

impl OwnershipAgentDirectory for EmptyInputs {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for EmptyInputs {
    async fn delete_chat(&self, _: &str) -> ExecutorResult<()> {
        Err("unexpected ownership deletion in a remote turn fixture".into())
    }
}

#[async_trait(?Send)]
impl ResolveFileMentions for EmptyInputs {
    async fn resolve(
        &self,
        content: &str,
        _: &str,
        _: Option<&str>,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        Ok(content.into())
    }
}

#[async_trait(?Send)]
impl LaunchContext for EmptyInputs {
    async fn create_carried_context(
        &self,
        _: CreateCarriedContextInput<'_>,
        _: &[u64],
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        Ok(CarryOverOutcome::NoHistory)
    }

    async fn append_carryover_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: CarryOverNotice,
    ) -> ExecutionOperationResult<()> {
        panic!("unexpected carryover")
    }
}

#[derive(Default)]
pub struct Admission(pub CancellationToken);

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}
