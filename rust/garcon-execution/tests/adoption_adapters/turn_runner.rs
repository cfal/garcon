use futures::future::LocalBoxFuture;
use garcon_base::{domain_error::as_domain_error, executor_disconnect::as_agent_call_error};
use garcon_chats::carryover::{
    context::CreateCarriedContextInput,
    outcome::{CarryOverNotice, CarryOverOutcome},
};
use garcon_contract::{
    chat_modes::{PermissionMode, ThinkingMode},
    preambles::ChatPreambleSelection,
};
use garcon_execution::{
    file_mentions_port::ResolveFileMentions,
    runtime_router::{
        LaunchContext, RegisteredTurnRunner, RegisteredTurnRunnerOptions, RuntimeTranscriptLedger,
    },
    session_types::{CompactSessionOptions, RunAgentTurnOptions},
    types::{AgentTurnRunnerPort, ExecutionOperationResult},
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    execution::AgentExecutionAdmission,
    execution_v5::{AgentExecutionContextV5, AgentExecutionKind},
    producer::{
        AgentLaunchOutcome, AgentProducerControlEvent, AgentProducerNotificationEvent,
        AgentRunFailureDetail,
    },
    resources::create_agent_resource_ref,
    services::{AgentCompaction, AgentLiteralExecution},
};
use garcon_js::OptionalNullable;
use garcon_ledger::{
    contracts::{LedgerRowData, TranscriptView, TranscriptViewId, transcript_view_id},
    service::TranscriptLedgerService,
    sqlite_operations::LedgerResult,
    store::{InitializeViewInput, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use tokio_util::sync::CancellationToken;

use super::*;

struct Peer {
    scenario: String,
    effects: Effects,
    binding: RefCell<Option<AgentProducerBinding>>,
    listener: RefCell<Option<Rc<NotificationListener>>>,
    launch_entered: tokio::sync::Notify,
    release_launch: tokio::sync::Notify,
}

type NotificationListener = dyn Fn(AgentProducerNotification) -> ExecutorResult<()>;

impl Peer {
    fn scope(&self) -> AgentResourceScope {
        AgentResourceScope {
            executor_id: REMOTE.into(),
            instance_id: "instance".into(),
            integration_id: "test".into(),
        }
    }

    fn launch(
        &self,
        action: &str,
        context: AgentExecutionContextV5,
        prompt: &str,
        session: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        assert_eq!(context.producer_binding.scope, self.scope());
        self.effects.borrow_mut().push(json!([
            action,
            context.run_id,
            context.model,
            prompt,
            session,
            context.permission_mode,
            context.thinking_mode,
            options.and_then(|options| options.dispatch_deadline)
        ]));
        match self.scenario.as_str() {
            "launch-unknown" | "launch-reconciled" => Err(AgentCallError::new(
                AgentDeliveryOutcome::Unknown,
                "synthetic lost reply",
            )
            .into()),
            "launch-rejected" => {
                Err(AgentCallError::new(AgentDeliveryOutcome::Rejected, "synthetic refusal").into())
            }
            _ => Ok(create_agent_resource_ref(
                self.scope(),
                AgentExecutionKind::Execution,
                || "handle".into(),
            )),
        }
    }
}

#[async_trait(?Send)]
impl AgentExecutionV5 for Peer {
    async fn start(
        &self,
        request: AgentStartRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let result = self.launch("start", request.context, &request.prompt, None, options);
        if self.scenario == "launch-interrupted" {
            self.launch_entered.notify_one();
            self.release_launch.notified().await;
        }
        result
    }
    async fn resume(
        &self,
        request: AgentResumeRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.launch(
            "resume",
            request.context,
            &request.prompt,
            Some(&request.agent_session_id),
            options,
        )
    }
    async fn abort(
        &self,
        handle: AgentExecutionHandle,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        if self.scenario == "launch-interrupted" {
            self.effects
                .borrow_mut()
                .push(json!(["abort", handle.id, handle.scope.executor_id]));
        }
        Ok(true)
    }
    async fn running_sessions(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<AgentRunningSession>> {
        unused()
    }
}

#[async_trait(?Send)]
impl AgentCompaction for Peer {
    async fn compact(
        &self,
        request: AgentResumeRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.effects
            .borrow_mut()
            .push(json!(["native", request.native_session]));
        self.launch(
            "compact",
            request.context,
            &request.prompt,
            Some(&request.agent_session_id),
            options,
        )
    }
}

#[async_trait(?Send)]
impl AgentProducers for Peer {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        Ok(self.scope())
    }
    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.effects
            .borrow_mut()
            .push(json!(["bind", request.chat_id]));
        self.binding.replace(Some(request.binding));
        Ok(())
    }
    async fn close(
        &self,
        _: AgentProducerBinding,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        Ok(())
    }
    fn detach(&self, _: AgentProducerBinding) {}
    fn subscribe(&self, listener: Rc<NotificationListener>) -> Box<dyn Fn()> {
        self.listener.replace(Some(listener));
        Box::new(|| {})
    }
}

struct RouterChats(Rc<ChatRegistry>);

impl RuntimeRouterChats for RouterChats {
    fn get_chat(&self, chat: &str) -> Option<RoutingChat> {
        let entry = self.0.get_chat(chat)?;
        Some(RoutingChat {
            agent_id: entry.agent_id,
            native_session: entry.native_session,
            agent_session_id: entry.agent_session_id,
            execution: garcon_execution::session_types::PersistedChatExecutionConfig {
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

struct Setup {
    peer: Rc<Peer>,
    store: Rc<TranscriptLedgerStore>,
    chats: Rc<ChatRegistry>,
    admission_signal: CancellationToken,
}

struct FixtureAdmission(CancellationToken);

#[async_trait(?Send)]
impl AgentExecutionAdmission for FixtureAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }
    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

fn native_fixture() -> AgentNativeSessionRef {
    AgentNativeSessionRef {
        owner_id: "test".into(),
        schema_version: 1,
        value: Opaque::from_value(json!({"id":"native-session"})),
    }
}

impl TranscriptViewAdoption for Setup {
    fn ensure<'a>(
        &'a self,
        chat: &'a str,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>> {
        Box::pin(async move {
            self.peer.effects.borrow_mut().push(json!(["adopt", chat]));
            if self.peer.scenario == "compact-repair" {
                self.chats.update_chat(
                    chat,
                    ChatRegistryPatch {
                        agent_session_id: Some(Some("native-session".into())),
                        native_session: Some(Some(native_fixture())),
                        ..Default::default()
                    },
                )?;
            }
            if self.peer.scenario == "compact-cancel" {
                self.admission_signal.cancel();
            }
            Ok(self.store.current_view(chat)?.unwrap())
        })
    }
}

#[async_trait(?Send)]
impl ResolveFileMentions for Setup {
    async fn resolve(
        &self,
        prompt: &str,
        path: &str,
        executor: Option<&str>,
        _: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        self.peer
            .effects
            .borrow_mut()
            .push(json!(["files", prompt, path, executor]));
        Ok(format!("resolved: {prompt}"))
    }
}

#[async_trait(?Send)]
impl LaunchContext for Setup {
    async fn create_carried_context(
        &self,
        input: CreateCarriedContextInput<'_>,
        excluded_ordinals: &[u64],
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        assert!(excluded_ordinals.is_empty());
        self.peer.effects.borrow_mut().push(json!([
            "carryover",
            input.chat_id,
            input.destination_prompt,
            input.transcript_view_id
        ]));
        if self.peer.scenario == "setup-unknown" {
            return Err(
                AgentCallError::new(AgentDeliveryOutcome::Unknown, "synthetic lost reply").into(),
            );
        }
        Ok(CarryOverOutcome::NoHistory)
    }
    async fn append_carryover_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: CarryOverNotice,
    ) -> ExecutionOperationResult<()> {
        unused()
    }
}

async fn trace(scenario: &str) -> Value {
    let root = tempfile::tempdir().unwrap();
    let chats = ChatRegistry::open(root.path()).await.unwrap();
    let mut entry = NewChatRegistryEntry::new(
        parse_chat_id(&json!(CHAT)).unwrap(),
        "test".into(),
        "saved".into(),
        "/project".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.agent_ownership_epoch = "epoch-a".into();
    entry.entry.executor_id = OptionalNullable::some(REMOTE.into());
    let compact = scenario.starts_with("compact");
    let omitted_resume_options = scenario == "resume-options-omitted";
    if scenario == "resume" || omitted_resume_options || (compact && scenario != "compact-repair") {
        entry.entry.agent_session_id = Some("native-session".into());
        entry.entry.native_session = compact.then(native_fixture);
    }
    if omitted_resume_options {
        entry.entry.permission_mode = PermissionMode::AcceptEdits;
        entry.entry.thinking_mode = ThinkingMode::Medium;
    }
    chats.add_chat(entry).unwrap();
    let ledger_root = root.path().join("ledger");
    let store = Rc::new(
        TranscriptLedgerStore::new(ledger_root.to_str().unwrap(), Default::default()).unwrap(),
    );
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id("view-1").unwrap()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
    let ledger = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        Default::default(),
    ));
    let effects = Effects::default();
    let peer = Rc::new(Peer {
        scenario: scenario.into(),
        effects: effects.clone(),
        binding: RefCell::default(),
        listener: RefCell::default(),
        launch_entered: tokio::sync::Notify::new(),
        release_launch: tokio::sync::Notify::new(),
    });
    let admission_signal = CancellationToken::new();
    let setup = Rc::new(Setup {
        peer: peer.clone(),
        store: store.clone(),
        chats: chats.clone(),
        admission_signal: admission_signal.clone(),
    });
    let mut integration = fixture_integration(None, None, None);
    {
        let integration = Rc::get_mut(&mut integration).unwrap();
        integration.producers = peer.clone();
        integration.execution = peer.clone();
        if compact && scenario != "compact-unsupported" {
            integration.compaction = Some(peer.clone());
        }
        integration.descriptor.supported_permission_modes = vec![PermissionMode::Default];
        integration.descriptor.supported_thinking_modes = vec![ThinkingMode::Low];
        if omitted_resume_options {
            integration
                .descriptor
                .supported_permission_modes
                .push(PermissionMode::AcceptEdits);
            integration
                .descriptor
                .supported_thinking_modes
                .push(ThinkingMode::Medium);
        }
        if scenario == "literal" {
            integration.literal_execution = Some(AgentLiteralExecution {
                selection_label: "Mode".into(),
                input_format_by_model: Opaque::from_value(json!({})),
            });
        }
    }
    let directory = Rc::new(AgentDirectory::new(Rc::new(DirectoryFixture(integration))));
    let logger = Rc::new(create_logger("test"));
    let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
        runtime: AgentRuntimeRouterOptions {
            registry: Rc::new(RouterChats(chats.clone())),
            directory: directory.clone(),
            ledger: Rc::new(RuntimeTranscriptLedger(ledger.clone())),
            unhandled_rejections: Rc::new(install_unhandled_rejection_policy(logger.clone())),
        },
        directory: directory.clone(),
        get_carry_over_revision: Rc::new(|_| String::new()),
        ownership_transfer_pending: Rc::new(|_| false),
        logger: logger.clone(),
    }));
    ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
        .await
        .unwrap();
    let path = root.path().to_str().unwrap();
    let access = ApiProviderAccess::new(
        ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
            .await
            .unwrap(),
        ApiProviderAssignmentStore::open(path).await.unwrap(),
        Rc::new(|id| id == REMOTE),
    );
    let runner = RegisteredTurnRunner::new(RegisteredTurnRunnerOptions {
        chats: chats.clone(),
        directory,
        registry: registry.clone(),
        ledger: ledger.clone(),
        store: store.clone(),
        file_mentions: setup.clone(),
        adoption: setup.clone(),
        endpoints: Rc::new(ApiProviderEndpointResolver::new(
            access,
            Rc::new(|_, _| vec![]),
        )),
        context: setup,
        max_sessions: if scenario == "session-limit" {
            1.0
        } else {
            50.0
        },
        logger,
        new_id: Rc::new(|| "synthetic-reference".into()),
    });
    let launch = || {
        runner.run_agent_turn(
            CHAT,
            "synthetic prompt",
            RunAgentTurnOptions {
                client_request_id: Some("synthetic-request".into()),
                turn_id: Some("synthetic-turn".into()),
                model: (!omitted_resume_options).then(|| "override".into()),
                ..Default::default()
            },
        )
    };
    let result = if compact {
        runner
            .compact_session(
                CHAT,
                CompactSessionOptions {
                    instructions: (scenario == "compact").then(|| "  focus on api  ".into()),
                    client_request_id: Some("synthetic-request".into()),
                    turn_id: Some("synthetic-turn".into()),
                    execution_admission: Some(Rc::new(FixtureAdmission(admission_signal))),
                },
            )
            .await
    } else if scenario == "launch-interrupted" {
        let (result, ()) = tokio::join!(launch(), async {
            peer.launch_entered.notified().await;
            assert_eq!(registry.get_running_chat_ids_snapshot(), [CHAT]);
            assert_eq!(registry.get_running_session_count(), 1);
            assert!(registry.runtime_sessions().abort_session(CHAT).unwrap());
            peer.release_launch.notify_one();
        });
        tokio::task::yield_now().await;
        assert!(registry.get_running_chat_ids_snapshot().is_empty());
        let effects = effects.borrow();
        let aborts: Vec<_> = effects
            .iter()
            .filter(|effect| effect[0] == "abort")
            .collect();
        assert_eq!(aborts, [&json!(["abort", "handle", REMOTE])]);
        result
    } else {
        launch().await
    };
    if matches!(scenario, "running-handle" | "session-limit") {
        assert!(result.is_ok());
        assert_eq!(registry.get_running_chat_ids_snapshot(), [CHAT]);
        assert_eq!(registry.get_running_session_count(), 1);
        if scenario == "session-limit" {
            let error = runner
                .run_agent_turn(
                    CHAT,
                    "second prompt",
                    RunAgentTurnOptions {
                        client_request_id: Some("another-request".into()),
                        turn_id: Some("another-turn".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code.as_str(), "SESSION_LIMIT");
            assert_eq!(error.status, 429);
            assert!(error.retryable);
            assert_eq!(
                effects
                    .borrow()
                    .iter()
                    .filter(|effect| effect[0] == "start")
                    .count(),
                1
            );
        } else {
            let listener = peer.listener.borrow().clone().unwrap();
            listener(AgentProducerNotification {
                binding: peer.binding.borrow().clone().unwrap(),
                event: AgentProducerNotificationEvent::Provider(
                    garcon_interface::producer::AgentProducerEvent::RunEnded {
                        run_id: "synthetic-turn".into(),
                        outcome: garcon_interface::producer::AgentRunOutcome::Finished {
                            final_response: None,
                        },
                        working_directory: None,
                    },
                ),
            })
            .unwrap();
            assert!(registry.get_running_chat_ids_snapshot().is_empty());
            assert_eq!(registry.get_running_session_count(), 0);
        }
    }
    if scenario == "launch-reconciled" {
        let listener = peer.listener.borrow().clone().unwrap();
        listener(AgentProducerNotification {
            binding: peer.binding.borrow().clone().unwrap(),
            event: AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::LaunchSettled {
                    run_id: "synthetic-turn".into(),
                    outcome: AgentLaunchOutcome::Failed {
                        error: AgentRunFailureDetail {
                            code: "UNAVAILABLE".into(),
                            message: Some("worker proved the launch absent".into()),
                        },
                    },
                },
            ),
        })
        .unwrap();
    }
    if scenario == "compact-unsupported" {
        let error = result.as_ref().unwrap_err();
        let error = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(error.code.as_str(), "VALIDATION_FAILED");
        assert_eq!(error.status, 400);
        assert!(!error.retryable);
    }
    let failure = result.err().map(|error| {
        let outcome = as_agent_call_error(error.as_ref()).map(|error| error.outcome.as_str());
        json!({"message": error.to_string(), "outcome": outcome})
    });
    let rows = store.current_rows(CHAT).unwrap();
    let terminal = rows.iter().find_map(|row| match &row.data {
        LedgerRowData::RunEnded { error, .. } => error.as_ref(),
        _ => None,
    });
    let mut result = json!({"effects":&*effects.borrow(),"error":failure,"terminal":terminal,
        "active":ledger.active_run_id(CHAT),"model":chats.get_chat(CHAT).unwrap().model});
    if compact {
        result["hasExecutionSnapshot"] = json!(
            registry
                .events()
                .get_active_turn(CHAT)
                .is_some_and(|turn| turn.execution_snapshot.is_some())
        );
    }
    ledger.close().unwrap();
    chats.flush().await.unwrap();
    result
}

#[test]
fn registered_turn_runner_matches_bun() {
    replay_runner(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/cases/registered-turn-runner"
    ));
}

#[tokio::test]
async fn tracks_only_live_core_owned_execution_handles() {
    LocalSet::new().run_until(trace("running-handle")).await;
}

#[tokio::test]
async fn aborts_the_eventual_handle_when_interruption_wins_during_launch() {
    let result = LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                trace("launch-interrupted"),
            )
            .await
            .expect("start did not reach the provider")
        })
        .await;
    assert!(result["error"].is_null(), "{result}");
}

#[tokio::test]
async fn reports_the_concurrent_session_cap_with_a_typed_domain_error() {
    LocalSet::new().run_until(trace("session-limit")).await;
}

#[tokio::test]
async fn preserves_existing_resume_options_when_the_caller_omits_unchanged_fields() {
    LocalSet::new()
        .run_until(async {
            let result = trace("resume-options-omitted").await;
            assert!(result["error"].is_null(), "{result}");
            assert_eq!(result["model"], "saved");
            let effects = result["effects"].as_array().unwrap();
            assert!(effects.iter().all(|effect| effect[0] != "start"));
            let resumes: Vec<_> = effects
                .iter()
                .filter(|effect| effect[0] == "resume")
                .collect();
            assert_eq!(
                resumes,
                [&json!([
                    "resume",
                    "synthetic-turn",
                    "saved",
                    "resolved: synthetic prompt",
                    "native-session",
                    "acceptEdits",
                    "medium",
                    null,
                ])]
            );
        })
        .await;
}

#[test]
fn runtime_compaction_matches_bun() {
    replay_runner(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/cases/runtime-compaction"
    ));
}

fn replay_runner(cases: &str) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(cases, |function, args| {
        if function != "registeredTurnRunnerTrace" {
            return Err(CaseError::unhandled(function));
        }
        let scenario = text(function, args.first())?
            .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
        Ok(local.block_on(&runtime, trace(scenario)))
    });
}
