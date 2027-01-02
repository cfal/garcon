use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc, time::Duration};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::keyed_lock::KeyedLock;
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory, OwnershipLedger,
    },
    chat_list_projector::{ChatListProjector, ChatListProjectorDeps, ChatListSettings},
    chat_tag_mutation_service::ChatTagMutationService,
    metadata_store::{MetadataIndex, ledger_transcript_source::LedgerMetadataSource},
    registry_entry_codec::normalize_chat_registry_entry,
    store::{ChatRegistry, ChatRegistryPatch, ChatRegistryProjectPathUpdate, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_command_contracts::CommandRoutingOverrides,
    chat_id::{ChatId, parse_chat_id},
    chat_modes::PermissionMode,
    chat_types::parse_chat_message,
    error_codes::ErrorCode,
    executors::AgentExecutionTarget,
    project_resolution::ProjectResolution,
    trimmed_string::NonEmptyTrimmedString,
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_execution::{
    catalog_service::AgentCatalogService,
    command_chat_projection::CommandChatProjection,
    command_ledger::{CommandLedger, command_ledger_key},
    command_project_path::ManagedProjectInspector,
    command_support::CommandSupport,
    command_validation_error::CommandValidationError,
    control_input_delivery::ControlInputSignal,
    control_state::StoredChatExecutionControlState,
    fork_chat::{ForkChatService, ForkSessionRequest, ForkSessions},
    fork_commands::ForkCommands,
    fork_native_history_reader::ForkNativeHistoryInput,
    managed_operation::{
        ManagedAttemptFence, ManagedAttemptFenced, ManagedCheckpoint, ManagedDispatchError,
        ManagedForkSettings, ManagedPointFork, ManagedSignalIntake, ManagedStopOutcome,
        ManagedTurnEvent, ManagedTurnEvidence, ManagedTurnKey,
        dispatch::{classify_dispatch_failure, classify_point_fork_failure},
        observer::ManagedTurnObserver,
    },
    session_commands::SessionCommands,
    session_types::{ForkedAgentSessionOutcome, NativeForkCleanup, StartedAgentSession},
    turn_identity::TurnIdentity,
    types::{ChatExecutionCommands, ExecutionOperationResult},
    workflow_control::{
        WorkflowChatControls, WorkflowControlActor, WorkflowControlFence, WorkflowControlIdentity,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    integration::AgentIntegration,
    resources::{AgentResourceScope, ExecutorCallOptions},
    services::AgentLiteralExecution,
};
use garcon_js::{OptionalNullable, clock::ManualClock, json::Opaque};
use garcon_ledger::{
    contracts::{
        LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, TranscriptView, TranscriptViewStatus,
        transcript_view_id,
    },
    service::TranscriptLedgerService,
    store::{InitializeViewInput, LedgerKey, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};
use garcon_stores::settings::SettingsStore;
use serde_json::{Value, json};
use tokio::{sync::Notify, task::LocalSet};
use tokio_util::sync::CancellationToken;

use super::{ChatExecutionCoordinator, Ports, fixture, identity};

const SOURCE: &str = "1783725900000100";
const CHILD: &str = "1783725900000101";
const SOURCE_VIEW: &str = "source-view";
const TURN: &str = "managed-first-turn";
const AT: &str = "2026-12-01T09:00:00.000Z";

struct Directory(Rc<AgentIntegration>);

impl ExecutionIntegrationDirectory for Directory {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        Ok(self.0.clone())
    }

    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        Some(self.0.clone())
    }

    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![self.0.clone()])
    }

    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

#[derive(Default)]
struct Gate {
    armed: std::cell::Cell<bool>,
    parked: Notify,
    released: Notify,
}

impl Gate {
    async fn pass(&self) {
        if self.armed.replace(false) {
            self.parked.notify_one();
            self.released.notified().await;
        }
    }
}

struct GatedAdoption(Rc<Gate>);

impl TranscriptViewAdoption for GatedAdoption {
    fn ensure<'a>(
        &'a self,
        _: &'a LedgerKey,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        Box::pin(async move {
            self.0.pass().await;
            Ok(TranscriptView {
                view_id: transcript_view_id(SOURCE_VIEW)?,
                status: TranscriptViewStatus::Current,
                created_at: AT.into(),
                content_start_ordinal: 1,
            })
        })
    }
}

#[derive(Default)]
struct NativeForks {
    resolution: RefCell<Option<ProjectResolution>>,
    calls: RefCell<Vec<Value>>,
    projects: RefCell<Vec<String>>,
    copied: RefCell<Option<Box<dyn FnOnce()>>>,
    lose_reply: std::cell::Cell<bool>,
}

#[async_trait(?Send)]
impl ForkSessions for NativeForks {
    async fn fork(
        &self,
        request: ForkSessionRequest<'_>,
    ) -> ExecutionOperationResult<Option<ForkedAgentSessionOutcome>> {
        if let Some(expected) = request.expected_project_path {
            let path = &request.source.project_path;
            let resolution =
                self.resolution
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| ProjectResolution::Available {
                        effective_project_key: path.clone(),
                    });
            garcon_interface::native_fork::validate_fork_project(path, expected, resolution)?;
        }
        self.projects
            .borrow_mut()
            .push(request.source.project_path.clone());
        self.calls.borrow_mut().push(json!({
            "fork": request.point.as_ref().map(|point| point.ordinal),
            "providerMeta": request.point.and_then(|point| point.provider_meta).map(Opaque::as_value),
        }));
        if self.lose_reply.get() {
            return Err(Box::new(garcon_interface::errors::AgentCallError::new(
                garcon_interface::errors::AgentDeliveryOutcome::Unknown,
                "Synthetic lost fork reply",
            )));
        }
        if let Some(copied) = self.copied.take() {
            copied();
        }
        let session = StartedAgentSession {
            agent_session_id: "child-native-session".into(),
            native_session: None,
            native_seed_receipt: None,
        };
        Ok(Some(ForkedAgentSessionOutcome::Materialized {
            cleanup: Box::new(NativeForkCleanup {
                scope: AgentResourceScope {
                    executor_id: "local".into(),
                    instance_id: "managed-fixture".into(),
                    integration_id: "test".into(),
                },
                session: session.clone(),
            }),
            session,
        }))
    }

    async fn discard(&self, cleanup: &NativeForkCleanup) -> ExecutionOperationResult<()> {
        self.calls
            .borrow_mut()
            .push(json!({"discard": cleanup.session.agent_session_id}));
        Ok(())
    }

    async fn read_history(
        &self,
        _: ForkNativeHistoryInput<'_>,
    ) -> ExecutionOperationResult<Option<Vec<LedgerRowDraft>>> {
        Ok(None)
    }
}

#[derive(Default)]
struct Projects(RefCell<HashMap<String, String>>, std::cell::Cell<usize>);

#[async_trait(?Send)]
impl ManagedProjectInspector for Projects {
    async fn inspect(
        &self,
        executor_id: &str,
        path: &str,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<ProjectResolution> {
        assert_eq!(executor_id, "local");
        self.1.set(self.1.get() + 1);
        let aliases = self.0.borrow();
        Ok(ProjectResolution::Available {
            effective_project_key: aliases.get(path).map_or(path, String::as_str).to_owned(),
        })
    }
}

struct NoAgents;

impl OwnershipAgentDirectory for NoAgents {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

struct Ledger(Rc<TranscriptLedgerStore>);

#[async_trait(?Send)]
impl OwnershipLedger for Ledger {
    async fn delete_chat(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.0.delete_chat_for_test(chat_id).await
    }
}

struct Lists;

impl ChatListSettings for Lists {
    fn pinned_chat_ids(&self) -> Vec<String> {
        vec![]
    }

    fn normal_chat_ids(&self) -> Vec<String> {
        vec![]
    }

    fn archived_chat_ids(&self) -> Vec<String> {
        vec![]
    }

    fn chat_name(&self, _: &ChatId) -> Option<String> {
        None
    }
}

struct Harness {
    queue: Rc<ChatExecutionCoordinator>,
    ports: Rc<Ports>,
    forks: Rc<NativeForks>,
    projects: Rc<Projects>,
    gate: Rc<Gate>,
    chats: Rc<ChatRegistry>,
    commands: Rc<ForkCommands>,
    observer: Rc<ManagedTurnObserver>,
    transcripts: Rc<TranscriptLedgerService>,
    lock: Rc<KeyedLock>,
}

fn id(value: &str) -> ChatId {
    parse_chat_id(&json!(value)).unwrap()
}

fn checkpoint() -> ManagedCheckpoint {
    ManagedCheckpoint {
        route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
            agent_id: "test".into(),
            selection: garcon_contract::start_selection::ResolvedModelSelection {
                model: "test-model".into(),
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
            },
        }),
        source: ManagedTurnKey {
            chat_id: id(SOURCE),
            turn_id: "source-turn".into(),
        },
        transcript_view_id: SOURCE_VIEW.into(),
        ordinal: 2,
        anchor_ordinal: 1,
        agent_ownership_epoch: "owner".into(),
    }
}

fn request(fence: &ManagedAttemptFence) -> ManagedPointFork {
    ManagedPointFork {
        permission_policy:
            garcon_execution::managed_operation::ManagedForkPermissionPolicy::SourceCeiling,
        checkpoint: checkpoint(),
        child_agent_id: "test".into(),
        script_profile: Default::default(),
        script_permissions: None,
        executor_id: "local".into(),
        project_path: "/project".into(),
        requested_project_path: "/project".into(),
        chat_id: id(CHILD),
        client_request_id: "managed-request".into(),
        client_message_id: "managed-message".into(),
        turn_id: TURN.into(),
        command: "Revise the synthetic draft".into(),
        settings: ManagedForkSettings {
            permission_mode: None,
            thinking_mode: None,
            agent_settings: None,
            model: None,
            routing: CommandRoutingOverrides {
                api_provider_id: OptionalNullable::ABSENT,
                model_endpoint_id: OptionalNullable::ABSENT,
                model_protocol: OptionalNullable::ABSENT,
            },
        },
        fence: fence.clone(),
    }
}

fn child_turn() -> TurnIdentity {
    TurnIdentity {
        turn_id: Some(TURN.into()),
        client_request_id: None,
    }
}

async fn harness(root: &Path, scenario: &str) -> Harness {
    let (queue, ports) = fixture(scenario);
    let chats = ChatRegistry::open(root).await.unwrap();
    let row = json!({
        "agentId": "test", "model": "test-model", "agentOwnershipEpoch": "owner",
        "projectPath": "/project", "agentSessionId": "source-native-session",
        "agentSettingsById": {"test": {"ownerId": "test", "schemaVersion": 1, "values": {}}},
        "carryOverSegments": [], "carryOverMigrationQuarantine": null, "nativeSeedReceipt": null,
        "parentChatId": null, "lineage": null,
    });
    chats
        .add_chat(NewChatRegistryEntry {
            id: id(SOURCE),
            entry: normalize_chat_registry_entry(row.as_object().unwrap(), SOURCE).unwrap(),
        })
        .unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.to_str().unwrap(), Default::default()).unwrap(),
    );
    store
        .seed_view_for_test(
            SOURCE,
            InitializeViewInput {
                view_id: Some(transcript_view_id(SOURCE_VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &[
                    LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: Some(json!({"position": "source-reply"}).into()),
                        data: LedgerRowData::ProviderRow {
                            message: parse_chat_message(&json!({
                                "type": "assistant-message", "timestamp": AT,
                                "content": "Synthetic source reply",
                            }))
                            .unwrap()
                            .unwrap(),
                        },
                    },
                    LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::RunEnded {
                            outcome: RunOutcome::Finished,
                            origin: RunOrigin::Provider,
                            error: None,
                        },
                    },
                ],
            },
        )
        .await
        .unwrap();
    let settings = SettingsStore::open(root.to_str().unwrap(), Default::default())
        .await
        .unwrap();
    let metadata = MetadataIndex::open(
        chats.clone(),
        Rc::new(LedgerMetadataSource::new(store.clone())),
        Default::default(),
    )
    .await;
    let ownership = AgentOwnershipJournal::open(
        root,
        chats.clone(),
        Rc::new(NoAgents),
        Rc::new(Ledger(store.clone())),
        Rc::new(|id| id == "local"),
        Default::default(),
    )
    .await
    .unwrap();
    let mut integration = crate::adoption_adapters::fixture_integration(None, None);
    Rc::get_mut(&mut integration).unwrap().literal_execution = Some(AgentLiteralExecution {
        selection_label: "Synthetic command mode".into(),
        input_format_by_model: json!({ "command-model": "plain" }).into(),
        command_models: vec!["command-model".into()],
    });
    let directory = Rc::new(AgentDirectory::new(Rc::new(Directory(integration))));
    let gate = Rc::new(Gate::default());
    let lock = Rc::new(KeyedLock::new());
    let session = Rc::new(SessionCommands {
        endpoints: super::session_commands::test_endpoints(root).await,
        support: CommandSupport {
            chats: chats.clone(),
            adoption: Rc::new(GatedAdoption(gate.clone())),
            transcripts: store.clone(),
            chat_mutation_lock: lock.clone(),
            now: Rc::new(|| 0.0),
            tasks: Default::default(),
        },
        queue: queue.clone(),
        ledger: Rc::new(
            CommandLedger::new(Default::default(), Rc::new(ManualClock::new(60_123))).unwrap(),
        ),
        catalog: Rc::new(AgentCatalogService::new(
            directory.clone(),
            Rc::new(super::session_commands::Unused),
        )),
        directory,
        tags: ChatTagMutationService::new(
            chats.clone(),
            lock.clone(),
            Rc::new(super::session_commands::Unused),
            Rc::new(super::session_commands::Unused),
        ),
        transcripts: store.clone(),
        new_id: Rc::new(|| "unmanaged-turn".into()),
        ownership_transfer_pending: Rc::new(|_| false),
        deletion_guard: Rc::new(|_| Ok(())),
    });
    let forks = Rc::new(NativeForks::default());
    let projects = Rc::new(Projects::default());
    let projector = Rc::new(CommandChatProjection {
        projector: Rc::new(ChatListProjector::new(ChatListProjectorDeps {
            registry: chats.clone(),
            settings: Rc::new(Lists),
            metadata: metadata.clone(),
            processing_phase: Rc::new(|_| None),
            has_pending_user_action: Rc::new(|_| false),
            can_reload_from_native_history: Rc::new(|_, _| false),
        })),
        capture_fanout: Rc::new(|_| Box::pin(async {})),
    });
    let commands = Rc::new(ForkCommands {
        current_native_point: Rc::new(|_| None),
        checkpoint_chats: Rc::default(),
        retain_executor_references: Rc::new(|_, _| {
            Ok(garcon_base::reference_retention::ReferenceLease::new(|| {}))
        }),
        session,
        projector,
        project_inspector: projects.clone(),
        fork: Rc::new(ForkChatService {
            registry: chats.clone(),
            settings,
            metadata,
            ledger: store.clone(),
            ownership,
            sessions: forks.clone(),
            clock: Rc::new(ManualClock::new(60_123)),
            new_ownership_epoch: Some(Rc::new(|| "child-epoch".into())),
        }),
    });
    let transcripts = Rc::new(TranscriptLedgerService::new(store, Default::default()));
    let observer = ManagedTurnObserver::new(chats.clone(), transcripts.clone(), queue.as_ref());
    Harness {
        queue,
        ports,
        forks,
        projects,
        gate,
        chats,
        commands,
        observer,
        transcripts,
        lock,
    }
}

fn runs(ports: &Ports) -> usize {
    ports
        .effects
        .borrow()
        .iter()
        .filter(|effect| effect[0] == "run")
        .count()
}

#[tokio::test]
async fn workflow_conversational_capture_and_guarded_resume_refuse_command_mode() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "checked-not-steerable").await;
            let (_executor_root, executors, _) =
                garcon_remote_client::executor_manager_fixture::fixture().await;
            let controls = WorkflowChatControls::new(
                harness.commands.session.clone(),
                harness.queue.clone(),
                executors.clone(),
                harness.commands.fork.ownership.clone(),
            );
            let fence = || WorkflowControlFence {
                deadline: 1000.0,
                signal: CancellationToken::new(),
                is_current: Rc::new(|| true),
            };
            let target = controls
                .capture_conversational_target(id(SOURCE), &fence())
                .await
                .unwrap();
            for (model, permission_mode) in [
                ("command-model", PermissionMode::Default),
                ("test-model", PermissionMode::BypassPermissions),
            ] {
                harness
                    .chats
                    .update_chat(
                        SOURCE,
                        ChatRegistryPatch {
                            model: Some(model.into()),
                            permission_mode: Some(permission_mode),
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
                assert!(
                    controls
                        .capture_conversational_target(id(SOURCE), &fence())
                        .await
                        .is_err()
                );
                assert!(controls.capture_target(id(SOURCE), &fence()).await.is_ok());
                let caller = WorkflowControlIdentity {
                    run_id: "run-00000000000000000000000000000001".into(),
                    operation_id: "synthetic-operation".into(),
                    attempt: 1,
                    actor: WorkflowControlActor::ApprovedBy("browser:local".into()),
                };
                let outcome = controls
                    .resume_observed(
                        caller,
                        target.clone(),
                        "Synthetic prompt".into(),
                        fence(),
                        garcon_execution::workflow_control::WorkflowResumeOptions {
                            script_profile: Default::default(),
                            turn_id: "reserved".into(),
                            allow_steer: false,
                            approved_bypass: false,
                        },
                    )
                    .await;
                assert!(matches!(outcome, Err(ManagedDispatchError::Refused(_))));
                assert!(!harness.queue.owns_execution(SOURCE));
                assert_eq!(runs(&harness.ports), 0);
            }
            executors.dispose().await.unwrap();
        })
        .await;
}

impl Harness {
    async fn assert_refused_before_fork(&self, error: Box<dyn std::error::Error>, code: ErrorCode) {
        self.assert_fork_refusal(error, code).await;
        assert!(self.forks.calls.borrow().is_empty());
    }

    async fn assert_discarded_fork(&self, error: Box<dyn std::error::Error>) {
        self.assert_fork_refusal(error, ErrorCode::STALE_CHAT_OWNERSHIP)
            .await;
        assert_eq!(
            self.forks.calls.borrow().as_slice(),
            [
                json!({"fork": 2, "providerMeta": {"position": "source-reply"}}),
                json!({"discard": "child-native-session"}),
            ]
        );
    }

    async fn assert_fork_refusal(&self, error: Box<dyn std::error::Error>, code: ErrorCode) {
        assert_eq!(
            error.downcast_ref::<CommandValidationError>().unwrap().code,
            code
        );
        let record = self
            .commands
            .session
            .ledger
            .get_record(&command_ledger_key("fork-run", CHILD, "managed-request"))
            .await;
        assert!(matches!(
            classify_point_fork_failure(record.as_ref(), error),
            ManagedDispatchError::Refused(_)
        ));
        self.queue.wait_for_dispatches().await.unwrap();
        assert_eq!(runs(&self.ports), 0);
        assert!(!self.chats.has_chat(CHILD));
    }
}

#[tokio::test]
async fn current_checkpoint_does_not_resample_a_successful_transcript_without_live_proof() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "checkpoint-live-proof-required").await;
            let source = id(SOURCE);
            let error = harness
                .commands
                .capture_current_native_checkpoint(&source)
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref::<CommandValidationError>().unwrap().code,
                ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED,
            );
            assert!(harness.forks.calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn managed_fork_uses_the_pinned_canonical_path_instead_of_a_source_or_launch_alias() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "terminal").await;
            harness.projects.0.borrow_mut().extend([
                ("/project".into(), "/canonical".into()),
                ("/alias/".into(), "/canonical".into()),
            ]);
            let run = id("1783725900000099");
            harness
                .chats
                .register_workflow_run(
                    run.clone(),
                    garcon_chats::registry_contracts::WorkflowRunEntry {
                        parent_chat_id: None,
                        definition_id: Some("example".into()),
                        project_path: "/canonical".into(),
                        executor_id: "local".into(),
                        title: "Example".into(),
                    },
                )
                .await
                .unwrap();
            let fence = ManagedAttemptFence::new();
            fence
                .bind_child(
                    harness
                        .chats
                        .reserve_workflow_child(id(CHILD), &run)
                        .unwrap(),
                )
                .unwrap();
            let mut request = request(&fence);
            request.settings.model = Some("review-model".into());
            request.project_path = "/canonical".into();
            request.requested_project_path = "/alias/".into();
            harness
                .commands
                .submit_managed_point_fork_run(request)
                .await
                .unwrap();
            assert_eq!(harness.chats.get_chat(SOURCE).unwrap().model, "test-model");
            assert_eq!(harness.chats.get_chat(CHILD).unwrap().model, "review-model");
            assert_eq!(
                harness.chats.snapshot().workflow_parents.get(CHILD),
                Some(&run)
            );
            assert!(
                !harness
                    .chats
                    .snapshot()
                    .workflow_parents
                    .contains_key(SOURCE)
            );
            assert_eq!(harness.forks.projects.borrow().as_slice(), ["/canonical"]);
            assert_eq!(
                harness.chats.get_chat(CHILD).unwrap().project_path,
                "/canonical"
            );
            assert_eq!(
                harness.chats.get_chat(SOURCE).unwrap().project_path,
                "/project"
            );
            tokio::time::timeout(Duration::from_secs(3), harness.queue.wait_for_dispatches())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(runs(&harness.ports), 1);
        })
        .await;
}

#[tokio::test]
async fn managed_fork_refuses_a_retargeted_launch_alias_even_when_the_source_is_unchanged() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "retargeted-fork-refused").await;
            harness
                .projects
                .0
                .borrow_mut()
                .insert("/alias".into(), "/other".into());
            let mut request = request(&ManagedAttemptFence::new());
            request.requested_project_path = "/alias".into();
            let error = harness
                .commands
                .submit_managed_point_fork_run(request)
                .await
                .unwrap_err();
            harness
                .assert_refused_before_fork(error, ErrorCode::STALE_CHAT_OWNERSHIP)
                .await;
        })
        .await;
}

fn narrow_source_permissions(chats: &Rc<ChatRegistry>) {
    chats
        .update_chat(
            SOURCE,
            ChatRegistryPatch {
                permission_mode: Some(PermissionMode::Plan),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
}

fn automatic_fork_with_default_permissions() -> ManagedPointFork {
    let mut fork = request(&ManagedAttemptFence::new());
    fork.settings.permission_mode = Some(PermissionMode::Default);
    fork
}

#[tokio::test]
async fn automatic_fork_refuses_to_widen_source_permissions_before_copy() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "narrow-source").await;
            narrow_source_permissions(&harness.chats);
            let error = harness
                .commands
                .submit_managed_point_fork_run(automatic_fork_with_default_permissions())
                .await
                .unwrap_err();
            harness
                .assert_refused_before_fork(error, ErrorCode::STALE_CHAT_OWNERSHIP)
                .await;
        })
        .await;
}

#[tokio::test]
async fn automatic_fork_discards_a_native_copy_if_source_permissions_narrow() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "narrow-after-copy").await;
            let chats = harness.chats.clone();
            harness
                .forks
                .copied
                .replace(Some(Box::new(move || narrow_source_permissions(&chats))));
            let error = harness
                .commands
                .submit_managed_point_fork_run(automatic_fork_with_default_permissions())
                .await
                .unwrap_err();
            harness.assert_discarded_fork(error).await;
        })
        .await;
}

#[tokio::test]
async fn retargeting_after_native_copy_discards_it_without_registering_a_child() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "retargeted-before-registration").await;
            harness
                .projects
                .0
                .borrow_mut()
                .insert("/alias".into(), "/project".into());
            let mut request = request(&ManagedAttemptFence::new());
            request.requested_project_path = "/alias".into();
            let projects = harness.projects.clone();
            harness.forks.copied.replace(Some(Box::new(move || {
                projects
                    .0
                    .borrow_mut()
                    .insert("/alias".into(), "/other".into());
            })));
            let error = harness
                .commands
                .submit_managed_point_fork_run(request)
                .await
                .unwrap_err();
            harness.assert_discarded_fork(error).await;
        })
        .await;
}

#[tokio::test]
async fn managed_fork_rejects_a_stale_checkpoint_or_incompatible_child_before_native_copy() {
    LocalSet::new()
        .run_until(async {
            let mut stale = request(&ManagedAttemptFence::new());
            stale.checkpoint.route.selection.model = "previous-model".into();
            let mut agent = request(&ManagedAttemptFence::new());
            agent.child_agent_id = "another-agent".into();
            let mut provider = request(&ManagedAttemptFence::new());
            provider.settings.routing.api_provider_id = Some("another-provider".to_owned()).into();
            let mut endpoint = request(&ManagedAttemptFence::new());
            endpoint.settings.routing.model_endpoint_id =
                Some("another-endpoint".to_owned()).into();
            let mut protocol = request(&ManagedAttemptFence::new());
            protocol.settings.routing.model_protocol =
                Some(garcon_contract::api_providers::ApiProtocol::OpenAiCompatible).into();
            for input in [stale, agent, provider, endpoint, protocol] {
                let root = tempfile::tempdir().unwrap();
                let harness = harness(root.path(), "incompatible-route").await;
                let error = harness
                    .commands
                    .submit_managed_point_fork_run(input)
                    .await
                    .unwrap_err();
                harness
                    .assert_refused_before_fork(error, ErrorCode::STALE_CHAT_OWNERSHIP)
                    .await;
            }
        })
        .await;
}

#[tokio::test]
async fn managed_fork_refuses_the_selected_command_mode_before_copying() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "literal-fork-refused").await;
            let mut request = request(&ManagedAttemptFence::new());
            request.settings.model = Some("command-model".into());
            let error = harness
                .commands
                .submit_managed_point_fork_run(request)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("literal command mode"));
            harness
                .assert_refused_before_fork(error, ErrorCode::VALIDATION_FAILED)
                .await;
        })
        .await;
}

#[tokio::test]
async fn relocation_while_waiting_for_the_source_lock_refuses_the_copy_without_an_epoch_change() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "relocated-fork-refused").await;
            let request = request(&ManagedAttemptFence::new());
            let before = harness.chats.get_chat(SOURCE).unwrap();
            let mut submitted =
                std::pin::pin!(harness.commands.submit_managed_point_fork_run(request));
            harness
                .lock
                .run_exclusive(
                    &format!("chat:{SOURCE}"),
                    || async {
                        assert!(futures::poll!(submitted.as_mut()).is_pending());
                        harness
                            .chats
                            .update_project_path(
                                SOURCE,
                                ChatRegistryProjectPathUpdate {
                                    path: ChatProjectPathUpdatedPayload {
                                        chat_id: SOURCE.into(),
                                        previous_project_path: before.project_path,
                                        project_path: "/relocated".into(),
                                        effective_project_key: "/relocated".into(),
                                    },
                                    native_session: OptionalNullable::ABSENT,
                                },
                            )
                            .await
                            .unwrap()
                            .unwrap();
                    },
                    None,
                )
                .await
                .unwrap();
            let current = harness.chats.get_chat(SOURCE).unwrap();
            assert_eq!(current.project_path, "/relocated");
            assert_eq!(current.agent_ownership_epoch, before.agent_ownership_epoch);
            assert_eq!(current.agent_session_id, before.agent_session_id);
            let error = tokio::time::timeout(Duration::from_secs(3), submitted)
                .await
                .unwrap()
                .unwrap_err();
            harness
                .assert_refused_before_fork(error, ErrorCode::STALE_CHAT_OWNERSHIP)
                .await;
        })
        .await;
}

#[tokio::test]
async fn route_change_while_waiting_for_the_source_lock_refuses_native_copy() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "stale-fork-route-refused").await;
            let request = request(&ManagedAttemptFence::new());
            let before = harness.chats.get_chat(SOURCE).unwrap();
            let mut submitted =
                std::pin::pin!(harness.commands.submit_managed_point_fork_run(request));
            harness
                .lock
                .run_exclusive(
                    &format!("chat:{SOURCE}"),
                    || async {
                        assert!(futures::poll!(submitted.as_mut()).is_pending());
                        harness
                            .chats
                            .update_chat(
                                SOURCE,
                                garcon_chats::store::ChatRegistryPatch {
                                    model_endpoint_id: Some(NonEmptyTrimmedString::new(
                                        "different-endpoint",
                                    )),
                                    ..Default::default()
                                },
                            )
                            .unwrap()
                            .unwrap();
                    },
                    None,
                )
                .await
                .unwrap();
            let current = harness.chats.get_chat(SOURCE).unwrap();
            assert_eq!(current.agent_ownership_epoch, before.agent_ownership_epoch);
            assert_eq!(current.model, before.model);
            assert_eq!(
                current.model_endpoint_id.as_deref(),
                Some("different-endpoint")
            );
            let error = tokio::time::timeout(Duration::from_secs(3), submitted)
                .await
                .unwrap()
                .unwrap_err();
            harness
                .assert_refused_before_fork(error, ErrorCode::STALE_CHAT_OWNERSHIP)
                .await;
        })
        .await;
}

#[tokio::test]
async fn managed_fork_refuses_a_source_on_a_different_executor_before_copying() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "wrong-executor-fork-refused").await;
            let mut request = request(&ManagedAttemptFence::new());
            request.executor_id = "approved-remote".into();
            let error = harness
                .commands
                .submit_managed_point_fork_run(request)
                .await
                .unwrap_err();
            harness
                .assert_refused_before_fork(error, ErrorCode::STALE_CHAT_OWNERSHIP)
                .await;
        })
        .await;
}

async fn stop_while_parked(harness: &Harness, fence: &ManagedAttemptFence, park: &Notify) {
    park.notified().await;
    fence.close();
    let stopped = harness
        .queue
        .stop_exact_turn(CHILD, &child_turn())
        .await
        .unwrap();
    assert_eq!(stopped, ManagedStopOutcome::NotCurrent);
}

#[tokio::test]
async fn a_stop_while_a_managed_fork_waits_for_locks_or_validation_prevents_native_work() {
    LocalSet::new()
        .run_until(async {
            for parked_in_validation in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let harness = harness(root.path(), "managed-fence").await;
                let fence = ManagedAttemptFence::new();
                let held = Rc::new(Notify::new());
                let lock_parked = Rc::new(Notify::new());
                let holder = (!parked_in_validation).then(|| {
                    let (lock, held, lock_parked) =
                        (harness.lock.clone(), held.clone(), lock_parked.clone());
                    tokio::task::spawn_local(async move {
                        lock.run_exclusive(
                            &format!("chat:{SOURCE}"),
                            || async {
                                lock_parked.notify_one();
                                held.notified().await;
                            },
                            None,
                        )
                        .await
                    })
                });
                if parked_in_validation {
                    harness.gate.armed.set(true);
                } else {
                    lock_parked.notified().await;
                    lock_parked.notify_one();
                }
                let submitted = harness
                    .commands
                    .submit_managed_point_fork_run(request(&fence));
                let race = async {
                    if parked_in_validation {
                        stop_while_parked(&harness, &fence, &harness.gate.parked).await;
                        harness.gate.released.notify_one();
                    } else {
                        stop_while_parked(&harness, &fence, &lock_parked).await;
                        held.notify_one();
                    }
                };
                let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                    tokio::join!(submitted, race)
                })
                .await
                .unwrap();
                if let Some(holder) = holder {
                    holder.await.unwrap().unwrap();
                }
                let error = result.unwrap_err();
                assert!(error.is::<ManagedAttemptFenced>(), "{error}");
                let record = harness
                    .commands
                    .session
                    .ledger
                    .get_record(&command_ledger_key("fork-run", CHILD, "managed-request"))
                    .await;
                assert!(matches!(
                    classify_dispatch_failure(record.as_ref(), error),
                    ManagedDispatchError::Refused(_)
                ));
                harness.queue.wait_for_dispatches().await.unwrap();
                assert!(harness.forks.calls.borrow().is_empty());
                assert_eq!(runs(&harness.ports), 0);
                assert!(!harness.chats.has_chat(CHILD));
            }
        })
        .await;
}

#[tokio::test]
async fn a_first_child_turn_that_fails_before_starting_settles_its_watch_and_keeps_the_child() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "literal-admission-failed").await;
            let mut watch = harness
                .observer
                .watch_turn(
                    ManagedTurnKey {
                        chat_id: id(CHILD),
                        turn_id: TURN.into(),
                    },
                    ManagedSignalIntake::EmitOnly,
                )
                .unwrap();
            let fence = ManagedAttemptFence::new();
            let accepted = harness
                .commands
                .submit_managed_point_fork_run(request(&fence))
                .await
                .unwrap();
            assert_eq!(accepted.accepted.turn_id, TURN);
            harness.ports.launched.notified().await;
            harness.ports.released.notify_one();
            let settled = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match watch.next().await {
                        Some(ManagedTurnEvent::Settled { evidence }) => return evidence,
                        Some(_) => {}
                        None => panic!("watch ended without settlement"),
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(
                settled,
                ManagedTurnEvidence::Failed {
                    code: "DISPATCH_FAILED".into(),
                    message: Some("Unavailable executable".into()),
                }
            );
            harness.queue.wait_for_dispatches().await.unwrap();
            harness.queue.wait_for_execution_owners().await;
            assert!(!harness.queue.owns_execution(CHILD));
            assert_eq!(
                *harness.forks.calls.borrow(),
                [json!({"fork": 2, "providerMeta": {"position": "source-reply"}})]
            );
            let child = harness.chats.get_chat(CHILD).unwrap();
            assert_eq!(
                child.agent_session_id.as_deref(),
                Some("child-native-session")
            );
            let lineage = child.lineage.unwrap();
            assert_eq!(
                (lineage.ordinal, lineage.transcript_view_id.as_str()),
                (2, SOURCE_VIEW)
            );
        })
        .await;
}

#[tokio::test]
async fn a_lost_fork_copy_is_copy_only_uncertainty_and_a_retry_creates_no_child() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "managed-fence").await;
            harness.forks.lose_reply.set(true);
            let fence = ManagedAttemptFence::new();
            let key = command_ledger_key("fork-run", CHILD, "managed-request");
            for attempt in 0..2 {
                let error = harness
                    .commands
                    .submit_managed_point_fork_run(request(&fence))
                    .await
                    .unwrap_err();
                let record = harness.commands.session.ledger.get_record(&key).await;
                let classified = classify_point_fork_failure(record.as_ref(), error);
                assert!(
                    matches!(classified, ManagedDispatchError::ForkCopyUncertain(_)),
                    "attempt {attempt}: {classified}"
                );
            }
            harness.queue.wait_for_dispatches().await.unwrap();
            assert_eq!(harness.forks.calls.borrow().len(), 1);
            assert_eq!(runs(&harness.ports), 0);
            assert!(!harness.chats.has_chat(CHILD));
            assert!(!harness.queue.owns_execution(CHILD));
        })
        .await;
}

#[path = "managed_operations/browser_fork.rs"]
mod browser_fork;

#[tokio::test]
async fn observed_resume_reserves_idle_turn_and_never_queues_a_steer() {
    use garcon_contract::script_permissions::ScriptTurnProfile;
    use garcon_execution::workflow_control::WorkflowResumeOptions;
    use garcon_interface::producer::{AgentProducerEvent, AgentRunOutcome};
    LocalSet::new()
        .run_until(async {
            for scenario in [
                "idle",
                "scheduled-idle",
                "busy-default",
                "checked-not-steerable",
                "checked-unknown",
                "held-queued-steer",
                "held-control-capture",
                "revoked-after-admission",
            ] {
                let root = tempfile::tempdir().unwrap();
                let harness = harness(root.path(), scenario).await;
                let (_executor_root, executors, _) =
                    garcon_remote_client::executor_manager_fixture::fixture().await;
                let controls = WorkflowChatControls::new(
                    harness.commands.session.clone(),
                    harness.queue.clone(),
                    executors,
                    harness.commands.fork.ownership.clone(),
                );
                let current = Rc::new(std::cell::Cell::new(true));
                let fence = WorkflowControlFence {
                    deadline: 1000.0,
                    signal: CancellationToken::new(),
                    is_current: Rc::new({
                        let current = current.clone();
                        move || current.get()
                    }),
                };
                let target = controls
                    .capture_conversational_target(id(SOURCE), &fence)
                    .await
                    .unwrap();
                let producer = harness.transcripts.open_producer(SOURCE, "test").unwrap();
                let _accepted = harness.queue.on_input_accepted(move |_, _| {
                    current.set(scenario != "revoked-after-admission");
                    Ok(())
                });
                let script_profile = if scenario == "scheduled-idle" {
                    ScriptTurnProfile::Unattended
                } else {
                    ScriptTurnProfile::Interactive
                };
                let active = (!matches!(scenario, "idle" | "scheduled-idle")).then(|| {
                    harness.transcripts.begin_run(SOURCE, Some(TURN)).unwrap();
                    harness
                        .queue
                        .reserve_direct_turn(&id(SOURCE), &child_turn())
                        .unwrap()
                });
                let caller = WorkflowControlIdentity {
                    run_id: "run-00000000000000000000000000000001".into(),
                    operation_id: "synthetic-operation".into(),
                    attempt: 1,
                    actor: if scenario == "idle" {
                        WorkflowControlActor::StartingChatId(id(CHILD))
                    } else {
                        WorkflowControlActor::ApprovedBy("browser:local".into())
                    },
                };
                let submitting = controls.resume_observed(
                    caller,
                    target.clone(),
                    "Synthetic prompt".into(),
                    fence,
                    WorkflowResumeOptions {
                        script_profile,
                        turn_id: "reserved".into(),
                        allow_steer: scenario != "busy-default",
                        approved_bypass: false,
                    },
                );
                let replacing = async {
                    if scenario == "held-queued-steer" {
                        harness.ports.steer_entered.notified().await;
                        producer
                            .sink()
                            .publish(AgentProducerEvent::RunEnded {
                                run_id: TURN.into(),
                                outcome: AgentRunOutcome::Interrupted,
                                working_directory: None,
                            })
                            .unwrap();
                        harness.transcripts.drain_commit_notifications().await;
                        harness.ports.steer_released.notify_one();
                    }
                    if scenario == "held-control-capture" {
                        harness.ports.capture_entered.notified().await;
                        harness
                            .queue
                            .release_direct_turn(active.as_ref().unwrap())
                            .await
                            .unwrap();
                        let replacement = harness
                            .queue
                            .reserve_direct_turn(&id(SOURCE), &identity("replacement"))
                            .unwrap();
                        harness.ports.capture_released.notify_one();
                        Some(replacement)
                    } else {
                        None
                    }
                };
                let (result, replacement) = tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(submitting, replacing)
                })
                .await
                .unwrap();
                match scenario {
                    "busy-default" => {
                        let refused = match result {
                            Err(error @ ManagedDispatchError::Refused(_)) => error,
                            _ => panic!("A default resume of a busy chat must be refused"),
                        };
                        assert_eq!(refused.to_string(), "Workflow target is busy");
                        assert!(harness.ports.effects.borrow().is_empty());
                        assert_eq!(harness.ports.target_captures.get(), 0);
                        harness
                            .queue
                            .assert_direct_turn_reservation_active(active.as_ref().unwrap())
                            .unwrap();
                        assert_eq!(controls.capture_stop_turn(&target).as_deref(), Some(TURN));
                    }
                    "checked-not-steerable"
                    | "held-control-capture"
                    | "revoked-after-admission" => {
                        assert!(
                            matches!(result, Err(ManagedDispatchError::Refused(_))),
                            "{scenario}"
                        );
                        assert!(
                            !harness
                                .ports
                                .effects
                                .borrow()
                                .iter()
                                .any(|e| e[0] == "steer")
                        );
                    }
                    "checked-unknown" => {
                        assert!(matches!(result, Err(ManagedDispatchError::Uncertain(_))))
                    }
                    _ => {
                        let mut receipt = result.unwrap();
                        assert!(!receipt.uncertain_start);
                        assert_eq!(receipt.steered, active.is_some());
                        assert_eq!(
                            receipt.turn.turn_id,
                            if receipt.steered { TURN } else { "reserved" }
                        );
                        assert_eq!(receipt.watch.key(), &receipt.turn);
                        if receipt.steered {
                            assert!(matches!(
                                receipt.watch.next().await,
                                Some(ManagedTurnEvent::Settled {
                                    evidence: ManagedTurnEvidence::Interrupted
                                })
                            ));
                        } else {
                            tokio::time::timeout(
                                Duration::from_secs(5),
                                harness.ports.launched.notified(),
                            )
                            .await
                            .unwrap();
                            assert_eq!(
                                harness.ports.dispatched_script_profile.get(),
                                script_profile
                            );
                        }
                        drop(receipt);
                    }
                }
                let control = harness
                    .queue
                    .read_chat_execution_control(SOURCE)
                    .await
                    .unwrap();
                assert!(control.entries.is_empty() && control.control_entries.is_empty());
                if let Some(owner) = replacement.or(active) {
                    assert_eq!(runs(&harness.ports), 0);
                    assert_eq!(
                        harness.ports.dispatched_script_profile.get(),
                        ScriptTurnProfile::Unattended
                    );
                    assert!(harness.queue.owns_execution(SOURCE));
                    harness.queue.release_direct_turn(&owner).await.unwrap();
                }
            }
        })
        .await;
}

#[derive(Debug)]
enum PendingInput {
    QueuedUser,
    QueuedControl,
    PausedQueue,
}

fn pending_contents(control: &StoredChatExecutionControlState) -> Vec<&str> {
    control
        .control_entries
        .iter()
        .map(|entry| entry.input.content.as_str())
        .chain(control.entries.iter().map(|entry| entry.content.as_str()))
        .collect()
}

fn delivered_inputs(ports: &Ports) -> Vec<String> {
    ports
        .effects
        .borrow()
        .iter()
        .filter(|effect| effect[0] == "run")
        .map(|effect| effect[1].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn observed_resume_refuses_to_overtake_pending_input_before_steering() {
    use garcon_contract::script_permissions::ScriptTurnProfile;
    use garcon_execution::types::ServerControlDisposition;
    use garcon_execution::workflow_control::WorkflowResumeOptions;
    LocalSet::new()
        .run_until(async {
            for (pending, delivered) in [
                (
                    PendingInput::QueuedUser,
                    ["first queued input", "second queued input"].as_slice(),
                ),
                (PendingInput::QueuedControl, ["control"].as_slice()),
                (
                    PendingInput::PausedQueue,
                    ["paused queued input"].as_slice(),
                ),
            ] {
                let root = tempfile::tempdir().unwrap();
                let harness = harness(root.path(), "prepared-control-steer").await;
                let (_executor_root, executors, _) =
                    garcon_remote_client::executor_manager_fixture::fixture().await;
                let controls = WorkflowChatControls::new(
                    harness.commands.session.clone(),
                    harness.queue.clone(),
                    executors.clone(),
                    harness.commands.fork.ownership.clone(),
                );
                let fence = || WorkflowControlFence {
                    deadline: 1000.0,
                    signal: CancellationToken::new(),
                    is_current: Rc::new(|| true),
                };
                let caller = WorkflowControlIdentity {
                    run_id: "run-00000000000000000000000000000001".into(),
                    operation_id: "synthetic-operation".into(),
                    attempt: 1,
                    actor: WorkflowControlActor::ApprovedBy("browser:local".into()),
                };
                let target = controls
                    .capture_conversational_target(id(SOURCE), &fence())
                    .await
                    .unwrap();
                let _producer = harness.transcripts.open_producer(SOURCE, "test").unwrap();
                harness.transcripts.begin_run(SOURCE, Some(TURN)).unwrap();
                let active = harness
                    .queue
                    .reserve_direct_turn(&id(SOURCE), &child_turn())
                    .unwrap();
                let token = CancellationToken::new();
                let pause_id = if matches!(pending, PendingInput::QueuedControl) {
                    assert!(matches!(
                        harness
                            .queue
                            .queue_server_control_input(
                                SOURCE,
                                &super::control_input(),
                                ControlInputSignal {
                                    token: &token,
                                    reason: &|| "cancelled".into(),
                                },
                            )
                            .await
                            .unwrap(),
                        ServerControlDisposition::Queued
                    ));
                    None
                } else {
                    for content in delivered {
                        harness
                            .queue
                            .create_chat_queue_entry(SOURCE, (*content).into(), None)
                            .await
                            .unwrap();
                    }
                    if matches!(pending, PendingInput::PausedQueue) {
                        Some(
                            harness
                                .queue
                                .pause_chat_queue(SOURCE)
                                .await
                                .unwrap()
                                .pause
                                .unwrap()
                                .id,
                        )
                    } else {
                        None
                    }
                };
                let before = harness
                    .queue
                    .read_chat_execution_control(SOURCE)
                    .await
                    .unwrap();
                assert_eq!(pending_contents(&before), delivered, "{pending:?}");
                assert_eq!(before.pause.is_some(), pause_id.is_some(), "{pending:?}");
                let result = tokio::time::timeout(
                    Duration::from_secs(5),
                    controls.resume_observed(
                        caller,
                        target.clone(),
                        "Synthetic prompt".into(),
                        fence(),
                        WorkflowResumeOptions {
                            script_profile: ScriptTurnProfile::Interactive,
                            turn_id: "reserved".into(),
                            allow_steer: true,
                            approved_bypass: false,
                        },
                    ),
                )
                .await
                .unwrap();
                let refused = match result {
                    Err(error @ ManagedDispatchError::Refused(_)) => error,
                    _ => panic!("{pending:?}: steering must refuse to overtake pending input"),
                };
                assert_eq!(
                    refused.to_string(),
                    "Workflow control admission is no longer current"
                );
                assert!(harness.ports.effects.borrow().is_empty(), "{pending:?}");
                assert_eq!(harness.ports.target_captures.get(), 0, "{pending:?}");
                assert_eq!(
                    harness
                        .queue
                        .read_chat_execution_control(SOURCE)
                        .await
                        .unwrap(),
                    before
                );
                harness
                    .queue
                    .assert_direct_turn_reservation_active(&active)
                    .unwrap();
                assert_eq!(controls.capture_stop_turn(&target).as_deref(), Some(TURN));
                if let Some(pause_id) = pause_id {
                    harness
                        .queue
                        .resume_chat_queue(SOURCE, &pause_id)
                        .await
                        .unwrap();
                }
                let finish = async {
                    harness.queue.release_direct_turn(&active).await.unwrap();
                    harness.queue.trigger_drain(SOURCE).await.unwrap();
                };
                let settle = async {
                    for _ in delivered {
                        harness.ports.launched.notified().await;
                        let launched_turn = harness.ports.last_turn.borrow().clone().unwrap();
                        harness
                            .queue
                            .on_agent_turn_terminal(
                                SOURCE,
                                Some(&super::turn(&launched_turn)),
                                super::AgentTurnSettlementOutcome::Finished,
                            )
                            .await
                            .unwrap();
                        harness.ports.released.notify_one();
                    }
                };
                let ((), ()) = tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(finish, settle)
                })
                .await
                .unwrap();
                harness.queue.wait_for_dispatches().await.unwrap();
                harness.queue.wait_for_execution_owners().await;
                assert_eq!(delivered_inputs(&harness.ports), delivered, "{pending:?}");
                assert_eq!(harness.ports.target_captures.get(), 0, "{pending:?}");
                let after = harness
                    .queue
                    .read_chat_execution_control(SOURCE)
                    .await
                    .unwrap();
                assert!(pending_contents(&after).is_empty() && after.pause.is_none());
                assert_eq!(
                    after
                        .recently_dispatched
                        .iter()
                        .map(|entry| entry.entry_id.as_str())
                        .collect::<Vec<_>>(),
                    before
                        .entries
                        .iter()
                        .map(|entry| entry.id.as_str())
                        .collect::<Vec<_>>()
                );
                assert!(!harness.queue.owns_execution(SOURCE));
                executors.dispose().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn exact_stop_captures_the_core_interruption_before_the_abort_returns() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let harness = harness(root.path(), "suppressed-drain").await;
            let _producer = harness.transcripts.open_producer(SOURCE, "test").unwrap();
            let turn = child_turn();
            let _reservation = harness
                .queue
                .reserve_direct_turn(&id(SOURCE), &turn)
                .unwrap();
            let mut watch = harness
                .observer
                .watch_passive(ManagedTurnKey {
                    chat_id: id(SOURCE),
                    turn_id: TURN.into(),
                })
                .unwrap();
            harness.transcripts.begin_run(SOURCE, Some(TURN)).unwrap();
            let interrupt = async {
                harness.ports.aborting.notified().await;
                harness.transcripts.interrupt_run(SOURCE).unwrap().unwrap();
                harness.transcripts.drain_commit_notifications().await;
                harness.ports.abort.notify_one();
            };
            let (outcome, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(harness.queue.stop_exact_turn(SOURCE, &turn), interrupt)
            })
            .await
            .unwrap();
            assert_eq!(outcome.unwrap(), ManagedStopOutcome::InterruptRequested);
            assert!(matches!(
                watch.next().await,
                Some(ManagedTurnEvent::Settled {
                    evidence: ManagedTurnEvidence::Interrupted
                })
            ));
        })
        .await;
}
