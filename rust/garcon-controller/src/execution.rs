//! Composes controller execution on the startup LocalSet. The binary supplies
//! the Local runtime; only the shell calls this module. Required runtime
//! bindings are not substituted by fallbacks while their owners are ported.

mod commands;
mod title;

pub use commands::ExecutionHandles;
pub(crate) use commands::{CommandSurface, HandoffSurface};

use std::{
    cell::OnceCell,
    collections::HashSet,
    future::Future,
    ops::Deref,
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_base::{
    keyed_lock::KeyedLock,
    log::{Logger, create_logger},
    unhandled_rejection_policy::UnhandledRejectionPolicy,
};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    registry_contracts::CarryOverSegmentRef,
    store::{ChatRegistry, ChatRegistryPatch, ReferenceLease, RetainReferences},
};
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
    directory::AgentDirectory,
    executor_availability_wiring::{
        ExecutorAvailabilityChats, ExecutorAvailabilityObservers, ExecutorAvailabilityQueue,
        recover_executor_queue, wire_executor_availability_observers,
    },
    executor_config_guards::executor_config_guards,
    executor_manager::{ExecutorManager, ExecutorManagerOptions, ResolveExecutorCredential},
    project_admission::ProjectAdmission,
    queued_steer_delivery::QueuedSteerContent,
    reference_writes::RetainExecutorReferences,
    registered_execution_commands::{append_control_receipt, chat_execution_policy},
    registered_input::{InputPreambleSelection, RegisteredInputTranscript},
    registered_working_directory::RegisteredWorkingDirectory,
    remote_client::RemoteExecutorClientFactory,
    runtime_router::{
        AgentRuntimeRouterOptions, LaunchContext, RegisteredTurnRunner,
        RegisteredTurnRunnerOptions, RoutingChat, RuntimeRouterChats, RuntimeTranscriptLedger,
    },
    session_settings_service::{
        AgentSessionSettingsService, AgentSessionSettingsServiceOptions, SettingsCommitCallback,
    },
    session_types::{
        PersistedChatExecutionConfig, RunAgentTurnOptions, require_chat_execution_config,
    },
    steer_file_context::{QueuedSteerContentResolver, SteerFileContext},
    title_generator::TitleGenerator,
    transcript_notice_writer::AppendTranscriptNotice,
    types::{ChatExecutionQueries, ExecutionOperationResult},
    working_directory_settlement::WorkingDirectorySettler,
};
use garcon_interface::execution_runtime::ExecutionRuntimeApi;
use garcon_js::clock::{SystemClock, performance_now_ms};
use garcon_ledger::{
    adoption::TranscriptAdoptionService, contracts::LedgerRowData,
    service::TranscriptLedgerService, store::TranscriptLedgerStore,
};
use garcon_stores::{
    api_providers::{access::ApiProviderAccess, endpoint_resolver::ApiProviderEndpointResolver},
    executors::config_store::ExecutorConfigStore,
    settings::SettingsStore,
};

pub struct ExecutionStartup {
    /// The shell opens this once for provider authority and the connection route.
    pub executor_config: Rc<ExecutorConfigStore>,
    pub provider_access: Rc<ApiProviderAccess>,
    pub server_instance_id: String,
    pub local: Rc<dyn ExecutionRuntimeApi>,
    pub resolve_credential: ResolveExecutorCredential,
    pub unhandled_rejections: Rc<UnhandledRejectionPolicy>,
}

/// Allows the other stores to open with the manager's real executor reference
/// guard, before constructing the registry and coordinator that need those stores.
#[derive(Clone)]
pub struct ExecutionFoundation {
    pub manager: Rc<ExecutorManager>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub retain_executor_references: RetainExecutorReferences,
}

impl ExecutionFoundation {
    pub fn retain_chat_executor_references(&self) -> RetainReferences {
        let retain = self.retain_executor_references.clone();
        Rc::new(move |next, current| {
            let next: Vec<_> = next.iter().map(|id| Some(id.as_str())).collect();
            let current: Vec<_> = current.iter().map(|id| Some(id.as_str())).collect();
            Ok(ReferenceLease::new(retain(&next, &current)?))
        })
    }
}

pub type BindExecutionRuntime = dyn FnOnce(
    Rc<AgentRegistry>,
    Rc<CommandLedger>,
    Rc<ExecutionAdoption>,
) -> ExecutionOperationResult<ExecutionRuntimeBindings>;

pub type ExecutionAdoption = TranscriptAdoptionService<Vec<CarryOverSegmentRef>>;

pub struct ExecutionBindings {
    pub reads: ExecutionReadBindings,
    pub bind_runtime: Box<BindExecutionRuntime>,
}

pub struct ExecutionReadBindings {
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
    pub max_sessions: f64,
}

/// Startup's read phase. Neither a coordinator nor a command facet is
/// exposed until the required runtime bindings have been installed.
pub struct ExecutionReadHandles {
    pub manager: Rc<ExecutorManager>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub endpoints: Rc<ApiProviderEndpointResolver>,
    pub registry: Rc<AgentRegistry>,
    pub queries: Rc<dyn ChatExecutionQueries>,
    command_ledger: Rc<CommandLedger>,
    pub adoption: Rc<ExecutionAdoption>,
    pub retain_executor_references: RetainExecutorReferences,
    subscriptions: Vec<Box<dyn FnOnce()>>,
    dispatch: Option<PendingDispatch>,
}

struct PendingDispatch {
    startup: ChatExecutionStartup,
    chats: Rc<ChatRegistry>,
    ownership: Rc<AgentOwnershipJournal>,
    ledger: Rc<TranscriptLedgerService>,
    ledger_store: Rc<TranscriptLedgerStore>,
    selection_admission_lock: Rc<KeyedLock>,
    unhandled_rejections: Rc<UnhandledRejectionPolicy>,
    queue: Rc<OnceCell<Weak<ChatExecutionCoordinator>>>,
}

pub struct ExecutionRuntimeHandles {
    pub reads: ExecutionReadHandles,
    pub coordinator: Rc<ChatExecutionCoordinator>,
    pub command_ledger: Rc<CommandLedger>,
    pub turn_runner: Rc<RegisteredTurnRunner>,
    pub title_generator: Rc<TitleGenerator>,
    pub session_settings: Rc<AgentSessionSettingsService>,
}

impl Deref for ExecutionRuntimeHandles {
    type Target = ExecutionReadHandles;

    fn deref(&self) -> &Self::Target {
        &self.reads
    }
}

impl ExecutionRuntimeHandles {
    pub fn unsubscribe(&mut self) {
        self.reads.unsubscribe();
    }
}

impl ExecutionReadHandles {
    /// Stops event delivery before the caller tears down execution and stores.
    pub fn unsubscribe(&mut self) {
        for unsubscribe in self.subscriptions.drain(..).rev() {
            unsubscribe();
        }
    }

    pub async fn bind_runtime(
        mut self,
        bind: Box<BindExecutionRuntime>,
    ) -> ExecutionOperationResult<ExecutionRuntimeHandles> {
        let runtime = match bind(
            self.registry.clone(),
            self.command_ledger.clone(),
            self.adoption.clone(),
        ) {
            Ok(runtime) => runtime,
            Err(error) => {
                self.unsubscribe();
                dispose_after_failed_start(&self.manager).await;
                return Err(error);
            }
        };
        // INFALLIBLE: only this consuming method takes the startup state.
        let dispatch = self.dispatch.take().expect("unbound execution startup");
        let (title_generator, unsubscribe_title) = title::title_generator(&self, runtime.settings);
        self.subscriptions.push(Box::new(unsubscribe_title));
        let turn_runner = Rc::new(RegisteredTurnRunner::new(RegisteredTurnRunnerOptions {
            chats: dispatch.chats.clone(),
            directory: self.directory.clone(),
            registry: self.registry.clone(),
            ledger: dispatch.ledger.clone(),
            store: dispatch.ledger_store.clone(),
            file_mentions: self.manager.clone(),
            adoption: self.adoption.clone(),
            endpoints: self.endpoints.clone(),
            context: runtime.launch_context.clone(),
            max_sessions: runtime.max_sessions,
            logger: Rc::new(create_logger("agents:runtime-router")),
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
        }));
        let chat_mutation_lock = runtime.chat_mutation_lock;
        let selection_admission_lock = dispatch.selection_admission_lock;
        let unhandled_rejections = dispatch.unhandled_rejections;
        let chats = dispatch.chats;
        let coordinator = dispatch.startup.bind(
            ChatExecutionDispatchDeps {
                turn_runner: turn_runner.clone(),
                input_transcript: Rc::new(RegisteredInputTranscript {
                    chats: chats.clone(),
                    directory: self.directory.clone(),
                    registry: self.registry.clone(),
                    ownership_pending: Rc::new(move |chat_id| {
                        dispatch.ownership.has_pending(chat_id)
                    }),
                    service: dispatch.ledger.clone(),
                    store: dispatch.ledger_store.clone(),
                    adoption: self.adoption.clone(),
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
                            ledger: dispatch.ledger_store.clone(),
                            notices: dispatch.ledger.clone(),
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
                        ledger: dispatch.ledger_store,
                        command_ledger: self.command_ledger.clone(),
                        notices: dispatch.ledger.clone(),
                    }),
                    selection_admission_lock: selection_admission_lock.clone(),
                    unhandled_rejections: unhandled_rejections.clone(),
                },
            },
            Rc::new(SystemClock),
            performance_now_ms,
        );
        self.subscriptions
            .push(dispatch.ledger.subscribe_run_ended_committed(Rc::new({
                let coordinator = Rc::downgrade(&coordinator);
                move |run| {
                    if let Some(coordinator) = coordinator.upgrade() {
                        coordinator.mark_run_terminal_committed(&run.chat_id, &run.run_id);
                    }
                    Ok(())
                }
            })));
        // INFALLIBLE: the queue slot is new and only this consuming bind writes it.
        assert!(dispatch.queue.set(Rc::downgrade(&coordinator)).is_ok());
        let session_settings = Rc::new(AgentSessionSettingsService::new(
            AgentSessionSettingsServiceOptions {
                registry: chats,
                directory: self.directory.clone(),
                endpoint_resolver: self.endpoints.clone(),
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
                on_committed: runtime.on_settings_committed,
                unhandled_rejections,
            },
        ));
        Ok(ExecutionRuntimeHandles {
            command_ledger: self.command_ledger.clone(),
            reads: self,
            coordinator,
            turn_runner,
            title_generator,
            session_settings,
        })
    }
}

impl Drop for ExecutionReadHandles {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}

pub async fn start_execution<Fut>(
    options: ExecutionStartup,
    bind: impl FnOnce(ExecutionFoundation) -> Fut,
) -> ExecutionOperationResult<ExecutionRuntimeHandles>
where
    Fut: Future<Output = ExecutionOperationResult<ExecutionBindings>>,
{
    let (reads, runtime) = start_reads(options, |foundation| async {
        let bindings = bind(foundation).await?;
        Ok((bindings.reads, bindings.bind_runtime))
    })
    .await?;
    reads.bind_runtime(runtime).await
}

pub async fn start_execution_reads<Fut>(
    options: ExecutionStartup,
    bind: impl FnOnce(ExecutionFoundation) -> Fut,
) -> ExecutionOperationResult<ExecutionReadHandles>
where
    Fut: Future<Output = ExecutionOperationResult<ExecutionReadBindings>>,
{
    let (reads, ()) = start_reads(options, |foundation| async {
        Ok((bind(foundation).await?, ()))
    })
    .await?;
    Ok(reads)
}

async fn start_reads<T, Fut>(
    options: ExecutionStartup,
    bind: impl FnOnce(ExecutionFoundation) -> Fut,
) -> ExecutionOperationResult<(ExecutionReadHandles, T)>
where
    Fut: Future<Output = ExecutionOperationResult<(ExecutionReadBindings, T)>>,
{
    let manager = ExecutorManager::start(ExecutorManagerOptions {
        local: options.local,
        config: options.executor_config,
        remote_factory: Rc::new(RemoteExecutorClientFactory),
        resolve_credential: options.resolve_credential,
        logger: Rc::new(create_logger("executors")),
    })
    .await?;
    let directory = Rc::new(AgentDirectory::new(manager.clone()));
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        options.provider_access,
        Rc::new({
            let directory = directory.clone();
            move |agent_id, executor_id| {
                directory
                    .get(agent_id, Some(executor_id))
                    .map(|agent| agent.descriptor.supported_endpoint_protocols.clone())
                    .unwrap_or_default()
            }
        }),
    ));
    let catalog = Rc::new(AgentCatalogService::new(
        directory.clone(),
        endpoints.clone(),
    ));
    let foundation = ExecutionFoundation {
        manager: manager.clone(),
        directory,
        catalog,
        endpoints,
        retain_executor_references: manager.retain_references(),
    };
    let bindings = bind(foundation.clone()).await;
    let result = bindings.and_then(|(bindings, runtime)| {
        let handles = finish_reads(
            options.server_instance_id,
            options.unhandled_rejections,
            foundation,
            bindings,
        )?;
        Ok((handles, runtime))
    });
    if result.is_err() {
        dispose_after_failed_start(&manager).await;
    }
    result
}

async fn dispose_after_failed_start(manager: &Rc<ExecutorManager>) {
    if let Err(error) = manager.dispose().await {
        create_logger("executors")
            .warn(&format!("Executor disposal after startup failed: {error}"));
    }
}

fn finish_reads(
    server_instance_id: String,
    unhandled_rejections: Rc<UnhandledRejectionPolicy>,
    foundation: ExecutionFoundation,
    bindings: ExecutionReadBindings,
) -> ExecutionOperationResult<ExecutionReadHandles> {
    let ExecutionFoundation {
        manager,
        directory,
        catalog,
        endpoints,
        retain_executor_references,
    } = foundation;
    let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
        runtime: AgentRuntimeRouterOptions {
            registry: Rc::new(RouterChats(bindings.chats.clone())),
            directory: directory.clone(),
            ledger: Rc::new(RuntimeTranscriptLedger(bindings.ledger.clone())),
            unhandled_rejections: unhandled_rejections.clone(),
        },
        directory: directory.clone(),
        get_carry_over_revision: bindings.get_carry_over_revision,
        ownership_transfer_pending: Rc::new({
            let ownership = bindings.ownership.clone();
            move |chat_id| ownership.has_pending(chat_id)
        }),
        logger: Rc::new(create_logger("agents")),
    }));
    let command_ledger = Rc::new(CommandLedger::new(
        CommandLedgerOptions::default(),
        Rc::new(SystemClock),
    )?);
    let unsubscribe_session_cache = bindings.ledger.subscribe_session_committed(Rc::new({
        let chats = bindings.chats.clone();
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
        registry.bind_transcript_commits(&bindings.ledger, command_ledger.clone());
    let startup = ChatExecutionStartup::new(
        Rc::new(InMemoryChatExecutionControlRepository::new(
            server_instance_id,
        )),
        {
            let ledger = bindings.ledger.clone();
            move |chat_id| ledger.is_run_active(chat_id, None)
        },
        || uuid::Uuid::new_v4().to_string(),
    );
    let queries = startup.queries();
    manager.set_guards(executor_config_guards(
        bindings.chats.clone(),
        queries.clone(),
        bindings.ownership.clone(),
    ));
    let logger: Rc<dyn Logger> = Rc::new(create_logger("server-events"));
    let queue = Rc::new(OnceCell::<Weak<ChatExecutionCoordinator>>::new());
    let unsubscribe_availability =
        wire_executor_availability_observers(ExecutorAvailabilityObservers {
            executors: manager.clone(),
            sessions: registry.clone(),
            ownership: bindings.ownership.clone(),
            publish_processing: bindings.publish_executor_processing,
            on_ready: Rc::new({
                let (queue, logger) = (queue.clone(), logger.clone());
                let chats: Rc<dyn ExecutorAvailabilityChats> = bindings.chats.clone();
                move |id| {
                    if let Some(coordinator) = queue.get().and_then(Weak::upgrade) {
                        let coordinator: Rc<dyn ExecutorAvailabilityQueue> = coordinator;
                        recover_executor_queue(id, &chats, &coordinator, &logger);
                    }
                }
            }),
            logger,
        });
    Ok(ExecutionReadHandles {
        manager,
        directory,
        catalog,
        endpoints,
        registry,
        queries,
        command_ledger,
        adoption: bindings.adoption,
        retain_executor_references,
        subscriptions: vec![
            unsubscribe_session_cache,
            unsubscribe_transcript,
            unsubscribe_availability,
        ],
        dispatch: Some(PendingDispatch {
            startup,
            chats: bindings.chats,
            ownership: bindings.ownership,
            ledger: bindings.ledger,
            ledger_store: bindings.ledger_store,
            selection_admission_lock: bindings.selection_admission_lock,
            unhandled_rejections,
            queue,
        }),
    })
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
    ledger: Rc<TranscriptLedgerStore>,
    command_ledger: Rc<CommandLedger>,
    notices: Rc<dyn AppendTranscriptNotice>,
    steer: QueuedSteerContentResolver,
}

#[async_trait(?Send)]
impl ChatExecutionCoordinatorHost for CoordinatorHost {
    fn chat_exists(&self, chat_id: &str) -> bool {
        self.chats.has_chat(chat_id)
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
        append_control_receipt(self.notices.as_ref(), chat_id, entry)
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
    // INFALLIBLE: requiring the projected config succeeded only for an existing chat.
    let chat = chat.expect("required config belongs to a chat");
    Ok(RunAgentTurnOptions {
        permission_mode: Some(entry.permission_mode),
        thinking_mode: Some(entry.thinking_mode),
        agent_settings: entry.agent_settings_by_id.get(&chat.agent_id).cloned(),
        model: Some(entry.model),
        api_provider_id: chat.api_provider_id.into(),
        model_endpoint_id: chat.model_endpoint_id.into(),
        model_protocol: chat.model_protocol.into(),
        ..Default::default()
    })
}
