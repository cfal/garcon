use std::{path::Path, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{
    detached_failures::DetachedFailures, log::create_logger, subscription::Subscription,
};
use garcon_chats::{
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
    command_ledger::CommandLedger,
    file_mentions_port::ResolveFileMentions,
    runtime_router::{
        AgentRuntimeRouterOptions, LaunchContext, RegisteredTurnRunner,
        RegisteredTurnRunnerOptions, RoutingChat, RuntimeRouterChats, RuntimeTranscriptLedger,
    },
    session_types::{PersistedChatExecutionConfig, StartSessionOptions},
    types::ExecutionOperationResult,
};
use garcon_interface::{
    domain_error::DomainError,
    execution::AgentExecutionAdmission,
    execution_runtime::ExecutorAvailability,
    integration::AgentIntegration,
    producer::AgentRunFailureDetail,
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::{OptionalNullable, SystemClock};
use garcon_ledger::{
    contracts::{
        LedgerRow, LedgerRowData, RunOrigin, RunOutcome, TranscriptView, TranscriptViewId,
    },
    service::{TranscriptCommitWork, TranscriptLedgerService, TranscriptNoticeInput},
    sqlite_operations::LedgerResult,
    store::{InitializeViewInput, LedgerKey, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use garcon_remote_client::{
    directory::{AgentDirectory, ExecutionIntegrationDirectory},
    executor_manager_ports::ManagedRemoteExecutor,
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use tokio::{sync::Notify, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::{AGENT, Fixture, mark};

pub(crate) const CHAT: &str = "1783725900000000";

pub(crate) fn start_options() -> StartSessionOptions {
    StartSessionOptions {
        on_context_preparation: None,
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
        workflow_input: None,
        managed_script_origin: false,
        script_control_guard: None,
        script_profile: garcon_contract::script_permissions::ScriptTurnProfile::Unattended,
    }
}

pub(crate) struct Turns {
    runner: RegisteredTurnRunner,
    registry: Rc<AgentRegistry>,
    ledger: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    key: LedgerKey,
    changed: Rc<Notify>,
    _subscriptions: Vec<Subscription>,
}

impl Turns {
    pub(crate) async fn new(fixture: &Fixture) -> Rc<Self> {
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
            TranscriptLedgerStore::new_managed(
                root.join("ledger").to_str().unwrap(),
                garcon_ledger::store::TranscriptLedgerStoreOptions {
                    connection_cache_size: Some(1),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let key = store.register_chat_key(CHAT).unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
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
        drop(pin);
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            Default::default(),
        ));
        let ports = Rc::new(Ports {
            chats: chats.clone(),
            integration: fixture.integration().await,
            client: fixture.client.clone(),
        });
        let directory = Rc::new(AgentDirectory::new(ports.clone()));
        let logger = Rc::new(create_logger("remote-turn-test"));
        let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
            runtime: AgentRuntimeRouterOptions {
                registry: ports,
                directory: directory.clone(),
                ledger: Rc::new(RuntimeTranscriptLedger(ledger.clone())),
                detached_failures: Rc::new(DetachedFailures::new(logger.clone())),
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
            Rc::new(|_, _| Ok(vec![])),
        ));
        let runner = RegisteredTurnRunner::new(RegisteredTurnRunnerOptions {
            chats,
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
                move |_| {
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
            registry,
            ledger,
            store,
            key,
            changed,
            _subscriptions: subscriptions,
        })
    }

    pub(crate) async fn start(&self, options: StartSessionOptions) -> ExecutionOperationResult<()> {
        mark("starting the turn through the controller");
        self.runner
            .start_session(CHAT, "Synthetic input", options)
            .await
    }

    pub(crate) fn spawn_start(
        self: &Rc<Self>,
        options: StartSessionOptions,
    ) -> JoinHandle<ExecutionOperationResult<()>> {
        let turns = self.clone();
        tokio::task::spawn_local(async move { turns.start(options).await })
    }

    pub(crate) fn stop(&self) {
        assert!(
            self.registry
                .runtime_sessions()
                .abort_session(CHAT)
                .unwrap()
        );
    }

    pub(crate) async fn drain_commits(&self) {
        mark("draining transcript commit notifications");
        self.ledger.drain_commit_notifications().await;
        assert!(self.registry.events().get_active_turn(CHAT).is_none());
    }

    pub(crate) fn running(&self) -> bool {
        self.registry.is_chat_running(CHAT)
    }

    pub(crate) fn run_id(&self) -> String {
        self.ledger.active_run_id(CHAT).unwrap()
    }

    pub(crate) async fn rows(&self) -> Vec<LedgerRowData> {
        self.ledger_rows()
            .await
            .into_iter()
            .map(|row| row.data)
            .collect()
    }

    pub(crate) async fn ledger_rows(&self) -> Vec<LedgerRow> {
        let _pin = self
            .store
            .probe_existing_pinned(&self.key)
            .await
            .unwrap()
            .expect("the fixture's original ledger must exist");
        self.store.current_rows(self.key.chat_id()).unwrap()
    }

    pub(crate) fn interrupt(&self) {
        assert!(self.ledger.interrupt_run(CHAT).unwrap().is_some());
    }

    pub(crate) async fn append_notice(&self, content: &str) -> LedgerRow {
        let _pin = self
            .store
            .probe_existing_pinned(&self.key)
            .await
            .unwrap()
            .expect("the fixture's original ledger must exist");
        let view = self.store.current_view(CHAT).unwrap().unwrap().view_id;
        let notice = TranscriptNoticeInput {
            title: None,
            content,
            detail: None,
            at: None,
        };
        self.ledger.append_notice(CHAT, &view, notice).unwrap()
    }

    pub(crate) fn store(&self) -> &Rc<TranscriptLedgerStore> {
        &self.store
    }

    pub(crate) fn reopen_producer(&self) {
        self.registry
            .runtime_sessions()
            .reopen_producer(CHAT)
            .unwrap();
    }

    pub(crate) async fn ends(&self) -> Vec<(RunOutcome, RunOrigin, Option<AgentRunFailureDetail>)> {
        self.rows()
            .await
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

    pub(crate) async fn wait_for_ends(&self, count: usize) {
        mark(format!("waiting for {count} run-ended ledger rows"));
        loop {
            let ended = self.ends().await.len();
            if ended >= count {
                assert_eq!(ended, count);
                return;
            }
            self.changed.notified().await;
        }
    }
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
        key: &'a LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(async move {
            if let Some(signal) = signal {
                signal.check()?;
            }
            let _pin = self.0.probe_existing_pinned(key).await?.unwrap();
            Ok(self.0.current_view(&key.chat_id)?.unwrap())
        })
    }
}

struct EmptyInputs;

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
pub(crate) struct Admission(pub CancellationToken);

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}
