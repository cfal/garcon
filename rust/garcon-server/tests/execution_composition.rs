use std::{path::Path, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::{
    keyed_lock::KeyedLock, log::create_logger,
    unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_chats::agent_ownership_journal::{
    AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipJournalOptions,
    OwnershipLedger,
};
use garcon_chats::{
    carryover::{
        context::CreateCarriedContextInput,
        outcome::{CarryOverNotice, CarryOverOutcome},
    },
    registry_contracts::{CarryOverSegmentRef, ChatRegistryEntry},
    store::{ChatRegistry, ChatRegistryOptions, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_id::parse_chat_id,
    chat_types::ChatMessage,
    preambles::{ChatPreambleSelection, Preamble},
};
use garcon_controller::execution::{
    ExecutionAdoption, ExecutionFoundation, ExecutionReadBindings, ExecutionRuntimeBindings,
    ExecutionStartup, start_execution, start_execution_reads,
};
use garcon_execution::{
    agent_registry::AdoptionChatRegistry,
    registered_input::InputPreambleSelection,
    runtime_router::LaunchContext,
    types::{ChatExecutionCommands, ExecutionOperationResult},
};
use garcon_executor::{Executor, ExecutorOptions};
use garcon_interface::{
    execution_runtime::{ExecutionRuntimeApi, ExecutorAvailability},
    producer::{AgentEstablishedSession, AgentProducerEvent},
};
use garcon_ledger::{
    adoption::{CarryoverQuarantine, TranscriptAdoptionOptions, TranscriptFrozenHistory},
    contracts::TranscriptViewId,
    service::TranscriptLedgerService,
    sqlite_operations::LedgerResult,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_stores::{
    api_providers::{
        access::ApiProviderAccess, assignments::ApiProviderAssignmentStore, store::ApiProviderStore,
    },
    executors::config_store::ExecutorConfigStore,
    settings::SettingsStore,
};
use serde_json::json;
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

fn unexpected<T>() -> ExecutionOperationResult<T> {
    Err("unexpected fixture operation".into())
}

fn local_executor(project: &str) -> Executor {
    Executor::start(ExecutorOptions {
        executor_id: "local".into(),
        project_base_path: project.into(),
        terminal_runtime_id: None,
        user_shell: None,
        child_environment: None,
        integrations: None,
    })
    .unwrap()
}

struct Idle;

impl TranscriptFrozenHistory<Vec<CarryOverSegmentRef>> for Idle {
    fn revision(&self, _: &Vec<CarryOverSegmentRef>, _: Option<&CarryoverQuarantine>) -> String {
        "synthetic".into()
    }
    fn load_all<'a>(
        &'a self,
        _: &'a Vec<CarryOverSegmentRef>,
        _: CancellationToken,
    ) -> LocalBoxFuture<'a, LedgerResult<Vec<ChatMessage>>> {
        Box::pin(async { unexpected() })
    }
}

impl OwnershipAgentDirectory for Idle {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

#[async_trait(?Send)]
impl OwnershipLedger for Idle {
    async fn delete_chat(&self, _: &str) -> ExecutionOperationResult<()> {
        unexpected()
    }
}

impl InputPreambleSelection for Idle {
    fn resolve(&self, _: &ChatRegistryEntry) -> Vec<Preamble> {
        panic!("unexpected preamble resolution")
    }

    fn assert_composition(&self, _: &str, _: &[Preamble]) -> ExecutionOperationResult<()> {
        unexpected()
    }
}

#[async_trait(?Send)]
impl LaunchContext for Idle {
    async fn create_carried_context(
        &self,
        _: CreateCarriedContextInput<'_>,
        _: &[u64],
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        unexpected()
    }

    async fn append_carryover_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: CarryOverNotice,
    ) -> ExecutionOperationResult<()> {
        unexpected()
    }
}

async fn options(
    executor_config: Rc<ExecutorConfigStore>,
    local: Rc<dyn ExecutionRuntimeApi>,
    root: &Path,
) -> ExecutionStartup {
    ApiProviderAssignmentStore::initialize_fresh_workspace(root)
        .await
        .unwrap();
    let path = root.to_str().unwrap();
    let provider_access = ApiProviderAccess::new(
        ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
            .await
            .unwrap(),
        ApiProviderAssignmentStore::open(path).await.unwrap(),
        Rc::new(|id| id == "local"),
    );
    ExecutionStartup {
        executor_config,
        provider_access,
        server_instance_id: "process-instance".into(),
        local,
        resolve_credential: Rc::new(|_, _, _| Box::pin(async { unexpected() })),
        unhandled_rejections: Rc::new(install_unhandled_rejection_policy(Rc::new(create_logger(
            "test",
        )))),
    }
}

async fn bind_stores(
    workspace: &Path,
    foundation: ExecutionFoundation,
) -> ExecutionOperationResult<ExecutionReadBindings> {
    let fixture = Rc::new(Idle);
    let id = foundation
        .manager
        .create(
            json!({"label":"Offline", "direction":"executor-connects"}),
            None,
            None,
        )
        .await?
        .id;
    assert!(!foundation.directory.is_ready(Some(&id)));
    let retain_chat = foundation.retain_chat_executor_references();
    let release = retain_chat(std::slice::from_ref(&id), &[])?;
    let error = foundation
        .manager
        .remove(id.clone(), None)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("A reference to this executor is being saved")
    );
    drop(release);
    foundation.manager.remove(id, None).await?;
    let chats = ChatRegistry::open_with_options(
        workspace,
        ChatRegistryOptions {
            retain_executor_references: Some(retain_chat.clone()),
            ..Default::default()
        },
    )
    .await?;
    let ownership = AgentOwnershipJournal::open(
        workspace,
        chats.clone(),
        fixture.clone(),
        fixture.clone(),
        Rc::new(|_| false),
        OwnershipJournalOptions {
            retain_executor_references: Some(retain_chat),
            ..Default::default()
        },
    )
    .await?;
    let ledger_dir = workspace.join("ledger");
    let ledger_store = Rc::new(TranscriptLedgerStore::new(
        ledger_dir.to_str().unwrap(),
        Default::default(),
    )?);
    let ledger = Rc::new(TranscriptLedgerService::new(
        ledger_store.clone(),
        Default::default(),
    ));
    let adoption = Rc::new(ExecutionAdoption::new(TranscriptAdoptionOptions {
        store: ledger_store.clone(),
        registry: Rc::new(AdoptionChatRegistry::new(chats.clone())),
        integrations: foundation.directory,
        frozen_history: fixture.clone(),
        on_adopted: None,
        logger: None,
        clock: None,
    }));
    Ok(ExecutionReadBindings {
        chats,
        ownership,
        ledger,
        ledger_store,
        adoption,
        get_carry_over_revision: Rc::new(|_| "synthetic".into()),
        selection_admission_lock: Rc::new(KeyedLock::new()),
        publish_executor_processing: Rc::new(|_| {}),
    })
}

#[tokio::test]
async fn startup_brings_up_the_manager_before_the_stores_and_uses_process_local_controls() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let root = workspace.path();
            let executor = local_executor(root.to_str().unwrap());
            let local = executor.api();
            let executor_config = ExecutorConfigStore::open(root.to_str().unwrap())
                .await
                .unwrap();
            let instance = local.get_info(None).await.unwrap().instance_id;
            let mut provider_services = None;
            let mut transcript_stores = None;
            let reads = start_execution_reads(
                options(executor_config.clone(), local.clone(), root).await,
                |foundation| {
                    assert!(Rc::ptr_eq(&foundation.manager.config, &executor_config));
                    provider_services =
                        Some((foundation.catalog.clone(), foundation.endpoints.clone()));
                    let transcript_stores = &mut transcript_stores;
                    async move {
                        let bindings = bind_stores(root, foundation).await?;
                        *transcript_stores = Some((
                            bindings.chats.clone(),
                            bindings.ledger_store.clone(),
                            bindings.ledger.clone(),
                        ));
                        Ok(bindings)
                    }
                },
            )
            .await
            .unwrap();
            assert!(reads.manager.is_ready("local"));
            assert!(Rc::ptr_eq(&reads.manager.config, &executor_config));
            assert_eq!(reads.manager.ready_instance_id("local").unwrap(), instance);
            let chat_id = "1767225600000000";
            assert!(reads.registry.get_running_chat_ids_snapshot().is_empty());
            let queries = reads.queries.clone();
            assert!(!queries.owns_execution(chat_id));
            let controls = queries.read_chat_execution_control(chat_id).await.unwrap();
            assert_eq!(controls.server_instance_id, "process-instance");
            assert!(controls.entries.is_empty());
            let adoption = reads.adoption.clone();
            let (catalog, endpoints) = provider_services.unwrap();
            assert!(Rc::ptr_eq(&reads.catalog, &catalog));
            assert!(Rc::ptr_eq(&reads.endpoints, &endpoints));
            let (registry, store, ledger) = transcript_stores.unwrap();
            let session_chat = parse_chat_id(&json!("1767225600000001")).unwrap();
            registry
                .add_chat(NewChatRegistryEntry::new(
                    session_chat.clone(),
                    "synthetic".into(),
                    "synthetic-model".into(),
                    root.to_str().unwrap().into(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                ))
                .unwrap();
            store
                .initialize_current_view(
                    &session_chat,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            let producer = ledger.open_producer(&session_chat, "synthetic").unwrap();
            producer
                .sink()
                .publish(AgentProducerEvent::Session {
                    session: AgentEstablishedSession {
                        agent_session_id: "synthetic-session".into(),
                        native_session: None,
                        native_seed_receipt: None,
                    },
                })
                .unwrap();
            assert_eq!(
                registry
                    .get_chat(&session_chat)
                    .unwrap()
                    .agent_session_id
                    .as_deref(),
                Some("synthetic-session")
            );
            let settings = SettingsStore::open(root.to_str().unwrap(), Default::default())
                .await
                .unwrap();
            let mut handles = reads
                .bind_runtime(Box::new({
                    let adoption = adoption.clone();
                    move |registry, _command_ledger, runtime_adoption| {
                        assert!(Rc::ptr_eq(&runtime_adoption, &adoption));
                        assert!(registry.get_running_chat_ids_snapshot().is_empty());
                        let fixture = Rc::new(Idle);
                        Ok(ExecutionRuntimeBindings {
                            preamble_selection: fixture.clone(),
                            chat_mutation_lock: Rc::default(),
                            launch_context: fixture,
                            settings,
                            on_settings_committed: None,
                            max_sessions: 50.0,
                        })
                    }
                }))
                .await
                .unwrap();
            assert!(Rc::ptr_eq(&handles.adoption, &adoption));
            assert!(Rc::ptr_eq(&handles.queries, &queries));
            assert!(Rc::ptr_eq(&handles.catalog, &catalog));
            assert!(Rc::ptr_eq(&handles.endpoints, &endpoints));
            let reservation = handles
                .coordinator
                .reserve_transcript_snapshot(chat_id)
                .unwrap();
            assert!(queries.owns_execution(chat_id));
            assert!(!queries.is_chat_turn_reserved(chat_id));
            handles
                .coordinator
                .release_transcript_snapshot(&reservation)
                .await
                .unwrap();
            assert!(!queries.owns_execution(chat_id));
            handles.unsubscribe();
            handles.manager.dispose().await.unwrap();
            assert_eq!(local.availability(), ExecutorAvailability::Disposed);
        })
        .await;
}

#[tokio::test]
async fn a_store_binding_failure_disposes_the_started_local_runtime() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let executor = local_executor(workspace.path().to_str().unwrap());
            let local = executor.api();
            let executor_config = ExecutorConfigStore::open(workspace.path().to_str().unwrap())
                .await
                .unwrap();
            let result = start_execution(
                options(executor_config, local.clone(), workspace.path()).await,
                |_| async { Err("synthetic store failure".into()) },
            )
            .await;
            assert_eq!(result.err().unwrap().to_string(), "synthetic store failure");
            assert_eq!(local.availability(), ExecutorAvailability::Disposed);
        })
        .await;
}
