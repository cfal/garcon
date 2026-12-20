mod commands;
mod title;

pub use commands::ExecutionHandles;
pub(crate) use commands::{CommandSurface, HandoffSurface};

use std::{collections::HashSet, rc::Rc};

use async_trait::async_trait;
use garcon_base::performance_clock::performance_now_ms;
use garcon_base::{
    detached_failures::DetachedFailures,
    keyed_lock::KeyedLock,
    log::{Logger, create_logger},
    reference_retention::RetainReferences,
    subscription::Subscription,
};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    store::{ChatRegistry, ChatRegistryPatch, RegistryEvent},
};
use garcon_contract::trimmed_string::NonEmptyTrimmedString;
use garcon_contract::{agents::AgentExecutionPolicy, executors::effective_executor_id};
use garcon_execution::{
    agent_registry::{AgentRegistry, AgentRegistryOptions, RegistryCarryOverRevision},
    attachment_admission::QueuedAttachmentAdmission,
    catalog_service::AgentCatalogService,
    chat_execution_control_repository::InMemoryChatExecutionControlRepository,
    chat_execution_coordinator::{
        ChatExecutionCoordinator, ChatExecutionCoordinatorHost, ChatExecutionCoordinatorOptions,
        ChatExecutionDispatchDeps, ChatExecutionStartup,
    },
    command_ledger::{CommandLedger, CommandLedgerOptions},
    control_state::StoredControlInputEntry,
    executor_availability_wiring::{
        ExecutorAvailabilityChats, ExecutorAvailabilityObservers, ExecutorAvailabilityQueue,
        recover_executor_queue, wire_executor_availability_observers,
    },
    executor_config_guards::executor_config_guards,
    project_admission::ProjectAdmission,
    queued_steer_delivery::QueuedSteerContent,
    registered_execution_commands::{append_control_receipt, chat_execution_policy},
    registered_input::{InputPreambleSelection, RegisteredInputTranscript},
    registered_working_directory::RegisteredWorkingDirectory,
    runtime_router::{
        AgentRuntimeRouterOptions, LaunchContext, RegisteredTurnRunner,
        RegisteredTurnRunnerOptions, RoutingChat, RuntimeRouterChats, RuntimeTranscriptLedger,
        session_lifecycle::OwnershipTransferPending,
    },
    session_settings_service::{
        AgentSessionSettingsService, AgentSessionSettingsServiceOptions, SettingsCommitCallback,
    },
    session_types::{
        PersistedChatExecutionConfig, RunAgentTurnOptions, require_chat_execution_config,
    },
    steer_file_context::{QueuedSteerContentResolver, SteerFileContext},
    title_generator::TitleGenerator,
    types::{ChatExecutionQueries, ExecutionOperationResult},
    working_directory_settlement::WorkingDirectorySettler,
};
#[cfg(any(test, feature = "test-support"))]
use garcon_interface::execution_runtime::ExecutionRuntimeApi;
use garcon_js::clock::SystemClock;
use garcon_ledger::{
    adoption::TranscriptAdoptionService, contracts::LedgerRowData,
    service::TranscriptLedgerService, store::TranscriptLedgerStore,
};
use garcon_link::websocket_link::WebSocketLink;
use garcon_remote_client::{
    directory::AgentDirectory,
    executor_manager::{ExecutorManager, ExecutorManagerOptions, ResolveExecutorCredential},
    remote_client::RemoteExecutorClientFactory,
};
use garcon_stores::{
    api_providers::{access::ApiProviderAccess, endpoint_resolver::ApiProviderEndpointResolver},
    executors::config_store::ExecutorConfigStore,
    settings::SettingsStore,
};

pub enum LocalExecutor {
    Managed(Rc<WebSocketLink>),
    #[cfg(any(test, feature = "test-support"))]
    TestDouble(Rc<dyn ExecutionRuntimeApi>),
}

pub struct ExecutionStartup {
    pub executor_config: Rc<ExecutorConfigStore>,
    pub provider_access: Rc<ApiProviderAccess>,
    pub local: Option<LocalExecutor>,
    pub resolve_credential: ResolveExecutorCredential,
}

pub struct ExecutionFoundation {
    pub manager: Rc<ExecutorManager>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub retain_executor_references: RetainReferences,
}

pub type ExecutionAdoption = TranscriptAdoptionService;

pub struct ExecutionStores {
    pub chats: Rc<ChatRegistry>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub ledger_store: Rc<TranscriptLedgerStore>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub adoption: Rc<ExecutionAdoption>,
    pub get_carry_over_revision: Rc<RegistryCarryOverRevision>,
    pub selection_admission_lock: Rc<KeyedLock>,
    pub publish_executor_processing: Rc<dyn Fn(&str)>,
}

pub struct ExecutionRuntimeBindings {
    pub preamble_selection: Rc<dyn InputPreambleSelection>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub launch_context: Rc<dyn LaunchContext>,
    pub settings: Rc<SettingsStore>,
    pub on_settings_committed: Option<Rc<SettingsCommitCallback>>,
    pub max_sessions: usize,
}

pub struct ExecutionRuntimeHandles {
    pub manager: Rc<ExecutorManager>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub registry: Rc<AgentRegistry>,
    pub queries: Rc<dyn ChatExecutionQueries>,
    pub adoption: Rc<ExecutionAdoption>,
    pub retain_executor_references: RetainReferences,
    pub coordinator: Rc<ChatExecutionCoordinator>,
    pub command_ledger: Rc<CommandLedger>,
    pub turn_runner: Rc<RegisteredTurnRunner>,
    pub title_generator: Rc<TitleGenerator>,
    pub session_settings: Rc<AgentSessionSettingsService>,
    availability_tasks: tokio_util::task::TaskTracker,
    subscriptions: Vec<Subscription>,
}

impl ExecutionRuntimeHandles {
    pub async fn drain_availability(&self) {
        self.availability_tasks.close();
        self.availability_tasks.wait().await;
    }

    pub fn unsubscribe(&mut self) {
        while let Some(subscription) = self.subscriptions.pop() {
            drop(subscription);
        }
    }
}

fn subscribe_availability(
    manager: &Rc<ExecutorManager>,
    registry: &Rc<AgentRegistry>,
    coordinator: &Rc<ChatExecutionCoordinator>,
    chats: Rc<ChatRegistry>,
    ownership: Rc<AgentOwnershipJournal>,
    publish_processing: Rc<dyn Fn(&str)>,
    tasks: tokio_util::task::TaskTracker,
) -> Subscription {
    let logger: Rc<dyn Logger> = Rc::new(create_logger("server-events"));
    let queue = Rc::downgrade(coordinator);
    let on_ready = Rc::new({
        let logger = logger.clone();
        let chats: Rc<dyn ExecutorAvailabilityChats> = chats;
        let tasks = tasks.clone();
        move |id: &str| {
            if let Some(coordinator) = queue.upgrade() {
                coordinator.resume_queued_handoffs_for_executor(id);
                let coordinator: Rc<dyn ExecutorAvailabilityQueue> = coordinator;
                recover_executor_queue(id, &chats, &coordinator, &logger, &tasks);
            }
        }
    });
    wire_executor_availability_observers(ExecutorAvailabilityObservers {
        executors: manager.clone(),
        sessions: registry.clone(),
        ownership,
        publish_processing,
        on_ready,
        logger,
        tasks,
    })
}

impl ExecutionFoundation {
    pub async fn start(options: ExecutionStartup) -> ExecutionOperationResult<Self> {
        let manager_options = ExecutorManagerOptions {
            config: options.executor_config,
            remote_factory: Rc::new(RemoteExecutorClientFactory),
            resolve_credential: options.resolve_credential,
            logger: Rc::new(create_logger("executors")),
        };
        let manager = match options.local {
            Some(LocalExecutor::Managed(link)) => {
                ExecutorManager::start_with_managed_local(manager_options, link).await?
            }
            #[cfg(any(test, feature = "test-support"))]
            Some(LocalExecutor::TestDouble(local)) => {
                ExecutorManager::start_with_test_local(manager_options, local).await?
            }
            None => ExecutorManager::start_without_local(manager_options).await?,
        };
        let directory = Rc::new(AgentDirectory::new(manager.clone()));
        let endpoints = Rc::new(ApiProviderEndpointResolver::new(
            options.provider_access,
            Rc::new({
                let manager = manager.clone();
                move |agent_id, executor_id| manager.known_endpoint_protocols(agent_id, executor_id)
            }),
        ));
        let catalog = Rc::new(AgentCatalogService::new(
            directory.clone(),
            endpoints.clone(),
        ));
        Ok(Self {
            manager: manager.clone(),
            directory,
            catalog,
            endpoints,
            retain_executor_references: manager.retain_references(),
        })
    }

    pub async fn dispose_after_failed_start(&self) {
        if let Err(error) = self.manager.dispose().await {
            create_logger("executors")
                .warn(&format!("Executor disposal after startup failed: {error}"));
        }
    }

    pub fn build_execution(
        &self,
        server_instance_id: String,
        detached_failures: Rc<DetachedFailures>,
        stores: ExecutionStores,
        runtime: ExecutionRuntimeBindings,
    ) -> ExecutionOperationResult<ExecutionRuntimeHandles> {
        let ownership_transfer_pending: Rc<OwnershipTransferPending> = Rc::new({
            let ownership = stores.ownership.clone();
            move |chat_id| ownership.has_pending(chat_id)
        });
        let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
            runtime: AgentRuntimeRouterOptions {
                registry: Rc::new(RouterChats(stores.chats.clone())),
                directory: self.directory.clone(),
                ledger: Rc::new(RuntimeTranscriptLedger(stores.ledger.clone())),
                detached_failures: detached_failures.clone(),
            },
            directory: self.directory.clone(),
            get_carry_over_revision: stores.get_carry_over_revision,
            ownership_transfer_pending: ownership_transfer_pending.clone(),
            logger: Rc::new(create_logger("agents")),
        }));
        let command_ledger = Rc::new(CommandLedger::new(
            CommandLedgerOptions::default(),
            Rc::new(SystemClock),
        )?);
        let unsubscribe_session_cache = stores.ledger.subscribe_session_committed(Rc::new({
            let chats = stores.chats.clone();
            move |event| {
                let LedgerRowData::Session { detail } = &event.row.data else {
                    return Err("Session commit notification does not contain a session row".into());
                };
                chats.update_chat(
                    event.chat_id,
                    ChatRegistryPatch {
                        agent_session_id: Some(Some(detail.agent_session_id.clone())),
                        native_session: Some(detail.native_session.clone()),
                        native_seed_receipt: Some(detail.native_seed_receipt.clone()),
                        ..Default::default()
                    },
                )?;
                Ok(())
            }
        }));
        let unsubscribe_transcript =
            registry.bind_transcript_commits(&stores.ledger, command_ledger.clone());
        let startup = ChatExecutionStartup::new(
            Rc::new(InMemoryChatExecutionControlRepository::new(
                server_instance_id,
            )),
            {
                let ledger = stores.ledger.clone();
                move |chat_id| ledger.is_run_active(chat_id, None)
            },
            || uuid::Uuid::new_v4().to_string(),
        );
        let queries = startup.queries();
        self.manager.set_guards(executor_config_guards(
            stores.chats.clone(),
            queries.clone(),
            stores.ownership.clone(),
        ));
        let (title_generator, unsubscribe_title) = title::title_generator(self, runtime.settings);
        let turn_runner = Rc::new(RegisteredTurnRunner::new(RegisteredTurnRunnerOptions {
            chats: stores.chats.clone(),
            directory: self.directory.clone(),
            registry: registry.clone(),
            ledger: stores.ledger.clone(),
            store: stores.ledger_store.clone(),
            file_mentions: self.manager.clone(),
            adoption: stores.adoption.clone(),
            endpoints: self.endpoints.clone(),
            context: runtime.launch_context.clone(),
            max_sessions: runtime.max_sessions as f64,
            logger: Rc::new(create_logger("agents:runtime-router")),
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
        }));
        let chat_mutation_lock = runtime.chat_mutation_lock;
        let selection_admission_lock = stores.selection_admission_lock;
        let chats = stores.chats;
        let coordinator = startup.bind(
            ChatExecutionDispatchDeps {
                turn_runner: turn_runner.clone(),
                input_transcript: Rc::new(RegisteredInputTranscript {
                    chats: chats.clone(),
                    directory: self.directory.clone(),
                    registry: registry.clone(),
                    ownership_pending: ownership_transfer_pending.clone(),
                    service: stores.ledger.clone(),
                    store: stores.ledger_store.clone(),
                    adoption: stores.adoption.clone(),
                    preambles: runtime.preamble_selection,
                    selection_admission_lock: selection_admission_lock.clone(),
                }),
                get_drain_options: Rc::new({
                    let chats = chats.clone();
                    move |chat_id| queue_drain_options(&chats, chat_id)
                }),
                options: ChatExecutionCoordinatorOptions {
                    project_admission: Rc::new(ProjectAdmission::new(
                        chats.clone(),
                        self.manager.clone(),
                    )),
                    attachment_admission: Rc::new(QueuedAttachmentAdmission::new(
                        chats.clone(),
                        self.directory.clone(),
                        self.catalog.clone(),
                    )),
                    working_directory_settlement: Some(Rc::new(WorkingDirectorySettler::new(
                        Rc::new(RegisteredWorkingDirectory {
                            chats: chats.clone(),
                            executors: self.manager.clone(),
                            ledger: stores.ledger_store.clone(),
                            notices: stores.ledger.clone(),
                        }),
                        chat_mutation_lock.clone(),
                    ))),
                    host: Rc::new(CoordinatorHost {
                        steer: QueuedSteerContentResolver {
                            chats: chats.clone(),
                            context: SteerFileContext::new(
                                self.manager.clone(),
                                Rc::new(create_logger("commands:steer")),
                            ),
                        },
                        chats: chats.clone(),
                        directory: self.directory.clone(),
                        manager: self.manager.clone(),
                        agents: registry.clone(),
                        ledger: stores.ledger_store,
                        command_ledger: command_ledger.clone(),
                        transcript: stores.ledger.clone(),
                    }),
                    selection_admission_lock: selection_admission_lock.clone(),
                    detached_failures: detached_failures.clone(),
                },
            },
            Rc::new(SystemClock),
            performance_now_ms,
        );
        let unsubscribe_turn_started = coordinator.on_turn_started({
            let ledger = command_ledger.clone();
            move |chat, turn| {
                ledger.observe_turn_started(chat, turn);
                Ok(())
            }
        });
        let unsubscribe_run_ended =
            coordinator.subscribe_run_ended_committed(stores.ledger.as_ref());
        let unsubscribe_settings = chats.subscribe(Rc::new({
            let recovery = registry.settings_recovery().clone();
            let coordinator = Rc::downgrade(&coordinator);
            move |event| {
                match event {
                    RegistryEvent::ChatRemoved(chat, _) => recovery.clear(chat.as_str()),
                    RegistryEvent::ChatDurabilityConfirmed(chat) => {
                        if let Some(owner) = coordinator.upgrade() {
                            owner.settings_refreshed(chat.as_str());
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
        }));
        let session_settings = Rc::new(AgentSessionSettingsService::new(
            AgentSessionSettingsServiceOptions {
                recovery: registry.settings_recovery().clone(),
                registry: chats.clone(),
                directory: self.directory.clone(),
                endpoint_resolver: self.endpoints.clone(),
                ownership_transfer_pending,
                get_execution: Rc::new({
                    let coordinator = coordinator.clone();
                    move || coordinator.clone()
                }),
                has_admitted_provider_turn: Rc::new({
                    let runner = turn_runner.clone();
                    move |chat| runner.has_admitted_provider_turn(chat)
                }),
                chat_mutation_lock,
                selection_admission_lock,
                on_committed: Some(Rc::new({
                    let coordinator = Rc::downgrade(&coordinator);
                    let notify = runtime.on_settings_committed;
                    move |chat| {
                        if let Some(owner) = coordinator.upgrade() {
                            owner.settings_refreshed(chat);
                        }
                        notify.as_ref().map_or(Ok(()), |callback| callback(chat))
                    }
                })),
                detached_failures,
            },
        ));
        let availability_tasks = tokio_util::task::TaskTracker::new();
        let weak_coordinator = Rc::downgrade(&coordinator);
        let executor_changes = self.manager.on_changed(Rc::new(move || {
            if let Some(coordinator) = weak_coordinator.upgrade() {
                coordinator.resume_queued_handoffs_for_retired_executors();
            }
        }));
        let availability = subscribe_availability(
            &self.manager,
            &registry,
            &coordinator,
            chats,
            stores.ownership,
            stores.publish_executor_processing,
            availability_tasks.clone(),
        );
        Ok(ExecutionRuntimeHandles {
            manager: self.manager.clone(),
            directory: self.directory.clone(),
            catalog: self.catalog.clone(),
            endpoints: self.endpoints.clone(),
            registry,
            queries,
            adoption: stores.adoption,
            retain_executor_references: self.retain_executor_references.clone(),
            command_ledger,
            coordinator,
            turn_runner,
            title_generator,
            session_settings,
            availability_tasks,
            subscriptions: vec![
                unsubscribe_session_cache,
                unsubscribe_settings,
                unsubscribe_transcript,
                availability,
                executor_changes,
                unsubscribe_title,
                unsubscribe_turn_started,
                unsubscribe_run_ended,
            ],
        })
    }
}

struct RouterChats(Rc<ChatRegistry>);

impl RuntimeRouterChats for RouterChats {
    fn get_chat(&self, chat_id: &str) -> Option<RoutingChat> {
        let chat = self.0.get_chat(chat_id)?;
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

struct CoordinatorHost {
    chats: Rc<ChatRegistry>,
    directory: Rc<AgentDirectory>,
    manager: Rc<ExecutorManager>,
    agents: Rc<AgentRegistry>,
    ledger: Rc<TranscriptLedgerStore>,
    command_ledger: Rc<CommandLedger>,
    transcript: Rc<TranscriptLedgerService>,
    steer: QueuedSteerContentResolver,
}

#[async_trait(?Send)]
impl ChatExecutionCoordinatorHost for CoordinatorHost {
    fn chat_exists(&self, chat_id: &str) -> bool {
        self.chats.has_chat(chat_id)
    }

    fn capture_queue_drain(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<Option<garcon_execution::queue_drainer::QueueDrainLedger>> {
        self.chats
            .has_chat(chat_id)
            .then(|| {
                garcon_execution::queue_drainer::QueueDrainLedger::capture(
                    self.ledger.clone(),
                    chat_id,
                )
            })
            .transpose()
    }

    async fn wait_for_transcript_commit_dispatch(&self, chat_id: &str) {
        self.transcript
            .capture_after_commit_dispatch(chat_id, || ())
            .await;
    }

    async fn wait_for_terminal_enqueue(&self, chat_id: &str, run_id: &str) {
        self.agents
            .wait_for_terminal_enqueue(&self.transcript, chat_id, run_id)
            .await;
    }

    fn queue_settings_current(&self, chat_id: &str) -> bool {
        self.agents
            .settings_recovery()
            .assert_dispatch_current(chat_id, &self.chats)
            .is_ok()
    }

    fn can_dispatch(&self, chat_id: &str) -> bool {
        let chat = self.chats.get_chat(chat_id);
        self.manager.is_ready(&effective_executor_id(
            chat.as_ref().and_then(|chat| chat.executor_id.as_deref()),
        ))
    }

    fn is_control_input_view_current(
        &self,
        chat_id: &str,
        view_id: &str,
    ) -> ExecutionOperationResult<bool> {
        Ok(self.chats.has_chat(chat_id)
            && self
                .ledger
                .existing_current_view(chat_id)?
                .is_some_and(|view| view.view_id.as_str() == view_id))
    }

    fn execution_policy(&self, chat_id: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        chat_execution_policy(&self.chats, &self.directory, chat_id)
    }

    fn unsettled_queue_receipt_keys(&self, chat_id: &str) -> HashSet<String> {
        self.command_ledger
            .unsettled_queue_receipt_keys(chat_id)
            .into_iter()
            .collect()
    }

    fn append_control_receipt(
        &self,
        chat_id: &str,
        entry: &StoredControlInputEntry,
    ) -> ExecutionOperationResult<()> {
        append_control_receipt(self.transcript.as_ref(), chat_id, entry)
    }

    async fn resolve_steer_content(
        &self,
        input: QueuedSteerContent<'_>,
    ) -> ExecutionOperationResult<String> {
        self.steer.resolve(input).await
    }
}

fn queue_drain_options(
    chats: &ChatRegistry,
    chat_id: &str,
) -> ExecutionOperationResult<RunAgentTurnOptions> {
    let chat = chats.get_chat(chat_id);
    let config = chat.as_ref().map(|chat| PersistedChatExecutionConfig {
        executor_id: chat.executor_id.clone(),
        project_path: Some(chat.project_path.clone()),
        model: Some(chat.model.clone()),
        permission_mode: Some(chat.permission_mode.as_str().into()),
        thinking_mode: Some(chat.thinking_mode.as_str().into()),
        agent_settings_by_id: Some(chat.agent_settings_by_id.clone()),
    });
    let entry = require_chat_execution_config(chat_id, config.as_ref())?;
    let chat = chat.expect("required config belongs to a chat");
    Ok(RunAgentTurnOptions {
        permission_mode: Some(entry.permission_mode),
        thinking_mode: Some(entry.thinking_mode),
        agent_settings: entry.agent_settings_by_id.get(&chat.agent_id).cloned(),
        model: Some(entry.model),
        api_provider_id: chat
            .api_provider_id
            .map(NonEmptyTrimmedString::into_string)
            .into(),
        model_endpoint_id: chat
            .model_endpoint_id
            .map(NonEmptyTrimmedString::into_string)
            .into(),
        model_protocol: chat.model_protocol.into(),
        ..Default::default()
    })
}
