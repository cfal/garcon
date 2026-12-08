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
    ExecutionAdoption, ExecutionFoundation, ExecutionRuntimeBindings, ExecutionRuntimeHandles,
    ExecutionStartup, ExecutionStores,
};
use garcon_execution::{
    agent_registry::{AdoptionChatRegistry, AdoptionIntegrations},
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

#[path = "execution_composition/claude_admission.rs"]
mod claude_admission;
#[cfg(unix)]
#[path = "execution_composition/controller_crash.rs"]
mod controller_crash;
#[path = "execution_composition/opencode_admission.rs"]
mod opencode_admission;
#[cfg(unix)]
#[path = "support/provider_admission_receipts.rs"]
mod provider_admission_receipts;
#[cfg(unix)]
#[path = "execution_composition/snippet_path_boundary.rs"]
mod snippet_path_boundary;

#[cfg(unix)]
#[tokio::test]
async fn hangup_and_quit_shut_down_the_server_and_reap_its_local_provider() {
    garcon_cases::shutdown_process::assert_signal_shutdown(
        env!("CARGO_BIN_EXE_garcon-server"),
        "server",
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn worker_role_reaps_its_remote_login_process_on_hangup_and_quit() {
    LocalSet::new()
        .run_until(async {
            garcon_cases::shutdown_process::assert_worker_signal_shutdown(
                env!("CARGO_BIN_EXE_garcon-server"),
                async |data, address| {
                    use garcon_link::{
                        link_handshake::LinkRole,
                        websocket_link::{WebSocketLink, WebSocketLinkOptions},
                    };
                    use garcon_remote_client::{
                        executor_manager_ports::{CreateRemoteExecutor, RemoteExecutorFactory},
                        remote_client::RemoteExecutorClientFactory,
                    };

                    let secret = tokio::fs::read_to_string(data.join("executor-secret.json"))
                        .await
                        .unwrap();
                    let secret = garcon_js::json::parse(&secret).unwrap()["secret"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    let executor_id = "22222222-2222-4222-8222-222222222222";
                    let mut options = WebSocketLinkOptions::new(LinkRole::Controller, secret);
                    options.executor_id = Some(executor_id.into());
                    options.no_tls = true;
                    let link = WebSocketLink::new(options).unwrap();
                    let client = RemoteExecutorClientFactory
                        .create(CreateRemoteExecutor {
                            executor_id: executor_id.into(),
                            link: link.clone(),
                            previous_inventory: None,
                            report_setup_error: Rc::new(|error| panic!("executor setup: {error}")),
                            bind_reverse_requests: Rc::new(|_| {}),
                            logger: Rc::new(create_logger("shutdown fixture")),
                        })
                        .unwrap();
                    let changed = Rc::new(tokio::sync::Notify::new());
                    let ready = changed.clone();
                    let _off = client.on_availability_changed(Rc::new(move |_| ready.notify_one()));
                    link.dial(&format!("ws://{address}/executor")).unwrap();
                    while client.availability() != ExecutorAvailability::Ready {
                        changed.notified().await;
                    }
                    let claude = client.get_agent_integration("claude", None).await.unwrap();
                    let login = claude
                        .auth
                        .as_ref()
                        .unwrap()
                        .login_capabilities()
                        .launch_login
                        .unwrap();
                    let result = login.launch_login().await.unwrap();
                    assert_eq!(
                        result.device_auth.unwrap().url,
                        "https://example.test/authorize/synthetic-login"
                    );
                    client.dispose().await.unwrap();
                },
            )
            .await;
        })
        .await;
}

fn unexpected<T>() -> ExecutionOperationResult<T> {
    Err("unexpected fixture operation".into())
}

async fn local_executor(project: &str) -> Executor {
    Executor::start(ExecutorOptions {
        executor_id: "local".into(),
        project_base_path: project.into(),
        terminal_runtime_id: None,
        user_shell: None,
        child_environment: None,
        integrations: None,
    })
    .await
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
        local: Some(local),
        resolve_credential: Rc::new(|_, _, _| Box::pin(async { unexpected() })),
    }
}

async fn assert_retains_executor_references(
    foundation: &ExecutionFoundation,
) -> ExecutionOperationResult<()> {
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
    let retain_chat = foundation.retain_executor_references.clone();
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
    Ok(())
}

async fn bind_stores(
    workspace: &Path,
    foundation: &ExecutionFoundation,
) -> ExecutionOperationResult<ExecutionStores> {
    let fixture = Rc::new(Idle);
    let retain_chat = foundation.retain_executor_references.clone();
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
    let ledger_store = Rc::new(TranscriptLedgerStore::new_managed(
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
        integrations: Rc::new(AdoptionIntegrations::new(foundation.directory.clone())),
        frozen_history: fixture.clone(),
        on_adopted: None,
        logger: None,
        clock: None,
    }));
    Ok(ExecutionStores {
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

async fn build_execution(
    workspace: &Path,
    foundation: &ExecutionFoundation,
    stores: ExecutionStores,
) -> ExecutionRuntimeHandles {
    let settings = SettingsStore::open(workspace.to_str().unwrap(), Default::default())
        .await
        .unwrap();
    let fixture = Rc::new(Idle);
    foundation
        .build_execution(
            "process-instance".into(),
            Rc::new(install_unhandled_rejection_policy(Rc::new(create_logger(
                "test",
            )))),
            stores,
            ExecutionRuntimeBindings {
                preamble_selection: fixture.clone(),
                chat_mutation_lock: Rc::default(),
                launch_context: fixture,
                settings,
                on_settings_committed: None,
                max_sessions: 50.0,
            },
        )
        .unwrap()
}

#[tokio::test]
async fn startup_brings_up_the_manager_before_the_stores_and_uses_process_local_controls() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let root = workspace.path();
            let executor = local_executor(root.to_str().unwrap()).await;
            let local = executor.api();
            let executor_config = ExecutorConfigStore::open(root.to_str().unwrap())
                .await
                .unwrap();
            let instance = local.get_info(None).await.unwrap().instance_id;
            let foundation = ExecutionFoundation::start(
                options(executor_config.clone(), local.clone(), root).await,
            )
            .await
            .unwrap();
            assert!(Rc::ptr_eq(&foundation.manager.config, &executor_config));
            assert_retains_executor_references(&foundation)
                .await
                .unwrap();
            let stores = bind_stores(root, &foundation).await.unwrap();
            let adoption = stores.adoption.clone();
            let registry = stores.chats.clone();
            let store = stores.ledger_store.clone();
            let ledger = stores.ledger.clone();
            let mut handles = build_execution(root, &foundation, stores).await;
            assert!(handles.manager.is_ready("local"));
            assert!(Rc::ptr_eq(&handles.manager.config, &executor_config));
            assert_eq!(
                handles.manager.ready_instance_id("local").unwrap(),
                instance
            );
            assert!(handles.registry.get_running_chat_ids_snapshot().is_empty());
            assert!(Rc::ptr_eq(&handles.adoption, &adoption));
            assert!(Rc::ptr_eq(&handles.catalog, &foundation.catalog));
            assert!(Rc::ptr_eq(&handles.endpoints, &foundation.endpoints));
            let chat_id = "1767225600000000";
            let queries = handles.queries.clone();
            assert!(!queries.owns_execution(chat_id));
            let controls = queries.read_chat_execution_control(chat_id).await.unwrap();
            assert_eq!(controls.server_instance_id, "process-instance");
            assert!(controls.entries.is_empty());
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
                .seed_view_for_test(
                    &session_chat,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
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
