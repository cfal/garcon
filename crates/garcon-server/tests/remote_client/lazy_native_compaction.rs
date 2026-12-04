use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
};

use async_trait::async_trait;
use futures::{StreamExt, future::LocalBoxFuture, stream};
use garcon_base::{
    log::create_logger, unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_chats::{
    carryover::{
        context::CreateCarriedContextInput,
        outcome::{CarryOverNotice, CarryOverOutcome},
    },
    registry_contracts::CarryOverSegmentRef,
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_id::parse_chat_id, chat_types::ChatMessage, executors::AgentExecutionTarget,
    preambles::ChatPreambleSelection,
};
use garcon_execution::{
    agent_registry::{AdoptionChatRegistry, AgentRegistry, AgentRegistryOptions},
    directory::{AgentDirectory, ExecutionIntegrationDirectory},
    file_mentions_port::ResolveFileMentions,
    runtime_router::{
        AgentRuntimeRouterOptions, LaunchContext, OwnerRuntimeLedger, RegisteredTurnRunner,
        RegisteredTurnRunnerOptions, RoutingChat, RuntimeRouterChats,
    },
    session_types::{CompactSessionOptions, PersistedChatExecutionConfig},
    types::ExecutionOperationResult,
};
use garcon_interface::{
    execution::AgentExecutionAdmission,
    execution_v5::{AgentExecutionHandle, AgentResumeRequestV5},
    integration::AgentIntegration,
    native_history::{
        AgentHistoryImport, AgentHistoryImportRequest, AgentHistoryStream,
        AgentImportedTranscriptRow,
    },
    producer::{
        AgentEstablishedSession, AgentProducerEvent, AgentProducerNotification,
        AgentProducerNotificationEvent, AgentRunOutcome,
    },
    resources::{
        AgentInstanceCallOptions, AgentResourceScope, ExecutorCallOptions, ExecutorResult,
    },
    services::AgentCompaction,
};
use garcon_js::{json::Opaque, optional_nullable::OptionalNullable};
use garcon_ledger::{
    adoption::{
        CarryoverQuarantine, TranscriptAdoptionOptions, TranscriptAdoptionService,
        TranscriptFrozenHistory,
    },
    contracts::{LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, TranscriptViewId},
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
    sqlite_operations::LedgerResult,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_runtime::agents::integration_host::{
    IntegrationHostFactory, IntegrationHostFactoryOptions,
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use serde_json::json;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    remote_fault_test,
    support::remote_faults::{
        AGENT, Fixture, Provider, assistant_row, in_both_directions_with_provider,
        turns::new_supervisor,
    },
};

const AT: &str = "2026-09-25T00:00:00.000Z";
const CHAT: &str = "1783725900000500";
const SESSION: &str = "synthetic-current-session";
const LEGACY_HISTORY: &str = "Synthetic legacy history";

struct CompactionProbe {
    compaction: Rc<dyn AgentCompaction>,
    requests: RefCell<Vec<AgentResumeRequestV5>>,
    imports: Cell<usize>,
}

impl CompactionProbe {
    fn install(_: AgentResourceScope, integration: &mut AgentIntegration) -> Rc<Self> {
        let probe = Rc::new(Self {
            compaction: integration.compaction.take().unwrap(),
            requests: RefCell::default(),
            imports: Cell::default(),
        });
        integration.compaction = Some(probe.clone());
        integration.legacy_history_import = Some(probe.clone());
        probe
    }
}

#[async_trait(?Send)]
impl AgentCompaction for CompactionProbe {
    async fn compact(
        &self,
        request: AgentResumeRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.requests.borrow_mut().push(request.clone());
        self.compaction.compact(request, options).await
    }
}

impl AgentHistoryImport for CompactionProbe {
    fn load(
        &self,
        _: AgentHistoryImportRequest,
        _: Option<AgentInstanceCallOptions>,
    ) -> AgentHistoryStream<'_> {
        self.imports.update(|count| count + 1);
        stream::once(async {
            Ok(vec![AgentImportedTranscriptRow {
                message: assistant_row(LEGACY_HISTORY).message,
                provider_meta: None,
            }])
        })
        .boxed_local()
    }
}

struct RegisteredIntegration {
    executor_id: String,
    integration: Rc<AgentIntegration>,
}

impl ExecutionIntegrationDirectory for RegisteredIntegration {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        self.known_integration(target)
            .ok_or_else(|| format!("Unexpected target: {target:?}").into())
    }

    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        (target.executor_id == self.executor_id && target.agent_id == AGENT)
            .then(|| self.integration.clone())
    }

    fn integrations_for(
        &self,
        executor_id: &str,
    ) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        assert_eq!(executor_id, self.executor_id);
        Ok(vec![self.integration.clone()])
    }

    fn is_ready(&self, executor_id: &str) -> bool {
        executor_id == self.executor_id
    }
}

struct RouterChats(Rc<ChatRegistry>);

impl RuntimeRouterChats for RouterChats {
    fn get_chat(&self, chat: &str) -> Option<RoutingChat> {
        let entry = self.0.get_chat(chat)?;
        Some(RoutingChat {
            agent_id: entry.agent_id,
            agent_session_id: entry.agent_session_id,
            native_session: entry.native_session,
            execution: PersistedChatExecutionConfig {
                executor_id: entry.executor_id,
                project_path: Some(entry.project_path),
                model: Some(entry.model),
                permission_mode: Some(entry.permission_mode.as_str().into()),
                thinking_mode: Some(entry.thinking_mode.as_str().into()),
                agent_settings_by_id: Some(entry.agent_settings_by_id),
            },
        })
    }
}

struct NoCarryover;

impl TranscriptFrozenHistory<Vec<CarryOverSegmentRef>> for NoCarryover {
    fn revision(
        &self,
        carryover: &Vec<CarryOverSegmentRef>,
        _: Option<&CarryoverQuarantine>,
    ) -> String {
        assert!(carryover.is_empty());
        String::new()
    }

    fn load_all<'a>(
        &'a self,
        carryover: &'a Vec<CarryOverSegmentRef>,
        _: CancellationToken,
    ) -> LocalBoxFuture<'a, LedgerResult<Vec<ChatMessage>>> {
        assert!(carryover.is_empty());
        Box::pin(async { Ok(vec![]) })
    }
}

#[async_trait(?Send)]
impl LaunchContext for NoCarryover {
    async fn create_carried_context(
        &self,
        _: CreateCarriedContextInput<'_>,
        _: &[u64],
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        unreachable!("compaction does not seed carried context")
    }

    async fn append_carryover_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: CarryOverNotice,
    ) -> ExecutionOperationResult<()> {
        unreachable!("compaction does not append carryover notices")
    }
}

#[async_trait(?Send)]
impl ResolveFileMentions for NoCarryover {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        unreachable!("compaction has no mentions to expand")
    }
}

struct Admission(CancellationToken);

#[async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

async fn check_sources(
    project: &Path,
    integration: Rc<AgentIntegration>,
    provider: &Provider,
    probe: &CompactionProbe,
    remote: Option<&Fixture>,
) {
    let scope = integration.producers.scope().unwrap();
    let directory = Rc::new(AgentDirectory::new(Rc::new(RegisteredIntegration {
        executor_id: scope.executor_id.clone(),
        integration: integration.clone(),
    })));
    let native = Some(garcon_interface::transcript::AgentNativeSessionRef {
        owner_id: AGENT.into(),
        schema_version: 1,
        value: Opaque::from_value(json!({"id":SESSION})),
    });
    let session = AgentEstablishedSession {
        agent_session_id: SESSION.into(),
        native_session: native.clone(),
        native_seed_receipt: None,
    };
    for legacy in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let ledger_path = root.join("ledger");
        let ledger_path = ledger_path.to_str().unwrap();
        let stored_chats = ChatRegistry::open(root).await.unwrap();
        let mut new = NewChatRegistryEntry::new(
            parse_chat_id(&json!(CHAT)).unwrap(),
            AGENT.into(),
            "synthetic-model".into(),
            project.to_str().unwrap().into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        );
        new.entry.executor_id = OptionalNullable::some(scope.executor_id.clone());
        new.entry
            .agent_settings_by_id
            .insert(AGENT.into(), integration.settings.defaults().unwrap());
        if legacy {
            new.entry.agent_session_id = Some(SESSION.into());
            new.entry.native_session = native.clone();
        }
        stored_chats.add_chat(new).unwrap();
        stored_chats.flush().await.unwrap();
        drop(stored_chats);
        if !legacy {
            let seed = TranscriptLedgerStore::new(ledger_path, Default::default()).unwrap();
            seed.initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::Session {
                            detail: session.clone(),
                        },
                    }],
                },
            )
            .unwrap();
        }
        let chats = ChatRegistry::open(root).await.unwrap();
        let store = Rc::new(TranscriptLedgerStore::new(ledger_path, Default::default()).unwrap());
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            Default::default(),
        ));
        assert_eq!(store.existing_current_view(CHAT).unwrap().is_none(), legacy);
        assert_eq!(
            chats.get_chat(CHAT).unwrap().agent_session_id.as_deref(),
            legacy.then_some(SESSION)
        );
        let adoption = Rc::new(TranscriptAdoptionService::new(TranscriptAdoptionOptions {
            store: store.clone(),
            registry: Rc::new(AdoptionChatRegistry::new(chats.clone())),
            integrations: directory.clone(),
            frozen_history: Rc::new(NoCarryover),
            clock: None,
            logger: None,
            on_adopted: None,
        }));
        let logger = Rc::new(create_logger("test"));
        let owners = new_supervisor(root, &chats, &ledger).await;
        let ended = Rc::new(Notify::new());
        let _terminal = ledger.subscribe(Rc::new({
            let (owners, ended) = (owners.clone(), ended.clone());
            move |event| {
                if let TranscriptCommitEvent::RunEnded {
                    chat_id, run_id, ..
                } = event.as_ref()
                {
                    owners.complete_terminal_for_test(chat_id, run_id).unwrap();
                    ended.notify_one();
                }
                TranscriptCommitWork::Complete(Ok(()))
            }
        }));
        let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
            runtime: AgentRuntimeRouterOptions {
                registry: Rc::new(RouterChats(chats.clone())),
                directory: directory.clone(),
                ledger: Rc::new(OwnerRuntimeLedger::new(ledger.clone(), owners)),
                unhandled_rejections: Rc::new(install_unhandled_rejection_policy(logger.clone())),
            },
            directory: directory.clone(),
            get_carry_over_revision: Rc::new(|_| String::new()),
            ownership_transfer_pending: Rc::new(|_| false),
            logger: logger.clone(),
        }));
        ApiProviderAssignmentStore::initialize_fresh_workspace(root)
            .await
            .unwrap();
        let path = root.to_str().unwrap();
        let executor_id = scope.executor_id.clone();
        let access = ApiProviderAccess::new(
            ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
                .await
                .unwrap(),
            ApiProviderAssignmentStore::open(path).await.unwrap(),
            Rc::new(move |id| id == executor_id),
        );
        let runner = RegisteredTurnRunner::new(RegisteredTurnRunnerOptions {
            chats: chats.clone(),
            directory: directory.clone(),
            registry,
            ledger: ledger.clone(),
            store: store.clone(),
            file_mentions: Rc::new(NoCarryover),
            adoption,
            endpoints: Rc::new(ApiProviderEndpointResolver::new(
                access,
                Rc::new(|_, _| vec![]),
            )),
            context: Rc::new(NoCarryover),
            max_sessions: 50.0,
            logger,
            new_id: Rc::new(|| uuid::Uuid::new_v4().to_string()),
        });
        let prior_launches = provider.launches.get();
        assert_eq!(probe.imports.get(), 0);
        runner
            .compact_session(
                CHAT,
                CompactSessionOptions {
                    turn_id: Some("synthetic-compaction".into()),
                    execution_admission: Some(Rc::new(Admission(CancellationToken::new()))),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            provider.launches.get(),
            prior_launches + 1,
            "exactly one compaction and no separate start or resume"
        );
        let requests = probe.requests.take();
        let [request] = requests.as_slice() else {
            panic!("expected one compaction request: {requests:?}")
        };
        assert_eq!(request.agent_session_id, SESSION);
        assert_eq!(request.native_session, native);
        assert_eq!(request.prompt, "/compact");
        assert_eq!(probe.imports.get(), usize::from(legacy));
        assert_eq!(
            chats.get_chat(CHAT).unwrap().agent_session_id.as_deref(),
            Some(SESSION)
        );
        assert!(matches!(store.current_session(CHAT).unwrap().unwrap().data,
            LedgerRowData::Session { detail } if detail == session));
        assert_eq!(store.current_rows(CHAT).unwrap().iter().filter(|row| {
            matches!(&row.data, LedgerRowData::ProviderRow { message: ChatMessage::Assistant(message) } if message.content == LEGACY_HISTORY)
        }).count(), usize::from(legacy));
        assert_eq!(
            ledger.active_run_id(CHAT).as_deref(),
            Some(request.context.run_id.as_str())
        );
        provider.publish(AgentProducerNotification {
            binding: request.context.producer_binding.clone(),
            event: AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                run_id: request.context.run_id.clone(),
                outcome: AgentRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: None,
            }),
        });
        if let Some(remote) = remote {
            remote.round_trip().await;
        }
        ended.notified().await;
        assert!(ledger.active_run_id(CHAT).is_none());
        let reopened = TranscriptLedgerStore::new(ledger_path, Default::default()).unwrap();
        assert!(matches!(
            reopened.current_rows(CHAT).unwrap().last().unwrap().data,
            LedgerRowData::RunEnded {
                outcome: RunOutcome::Finished,
                origin: RunOrigin::Provider,
                ..
            }
        ));
        chats.flush().await.unwrap();
    }
}

remote_fault_test! {
async fn cold_compaction_initializes_ledger_and_legacy_authority() {
    let project = tempfile::tempdir().unwrap();
    let host = IntegrationHostFactory::new(IntegrationHostFactoryOptions {
        workspace_dir: project.path().to_str().unwrap().into(),
        executor_id: None,
        instance_id: None,
        resolve_credential: Rc::new(|_| Box::pin(async { panic!("unexpected credential lookup") })),
        read_environment: None,
        logger_factory: None,
    }).for_agent(AGENT).unwrap();
    let scope = host.scope.clone();
    let local = Rc::new(Provider::new(host));
    let mut integration = local.integration();
    let probe = CompactionProbe::install(scope, &mut integration);
    tokio::task::LocalSet::new()
        .run_until(check_sources(project.path(), Rc::new(integration), &local, &probe, None))
        .await;

    in_both_directions_with_provider(CompactionProbe::install, async |fixture, probe| {
        check_sources(Path::new(&fixture.project), fixture.integration().await, &fixture.provider, &probe, Some(fixture)).await;
    }).await;
}
}
