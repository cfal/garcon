use std::cell::Cell;

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::keyed_lock::KeyedLock;
use garcon_contract::chat_types::UserMessage;
use garcon_contract::{
    chat_command_contracts::{ProjectPathPatchRequest, ProjectPathPatchResponse},
    error_codes::ErrorCode,
    ws_requests::AgentCommandImage,
};
use garcon_execution::{
    accepted_input_transcript::{
        AcceptedInputTranscriptPort, AcceptedInputTranscriptResult, IdentifiedUserInput,
    },
    chat_command_settlement::ChatCommandSettlement,
    chat_execution_control_repository::InMemoryChatExecutionControlRepository,
    chat_execution_coordinator::{
        ChatExecutionCoordinatorDeps, ChatExecutionCoordinatorHost, ChatExecutionCoordinatorOptions,
    },
    command_ledger::{CommandLedger, LedgerAcceptInput, LedgerAcceptResult},
    command_validation_error::CommandValidationError,
    control_state::{StoredChatExecutionControlState, StoredQueueEntryStatus},
    queued_steer_delivery::QueuedSteerContent,
    session_commands::SessionCommands,
    session_types::{AgentSteerOptions, RunAgentTurnOptions},
    turn_identity::TurnIdentity,
    types::{
        AcceptedExecutionCommand, AcceptedQueueSteerCreate, AgentTurnRunnerPort,
        ExecutionOperationResult, PrepareSteerDelivery, ProjectAdmissionPort,
        QueuedAttachmentAdmissionPort,
    },
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    resources::{AgentResourceRef, AgentResourceScope},
    services::{AgentSteerResult, AgentSteerTarget, AgentSteerTargetKind},
};
use garcon_js::clock::ManualClock;
use garcon_ledger::{
    contracts::TranscriptView, store::TranscriptReadSignal, view_reader::TranscriptViewAdoption,
};

use super::*;

type Gate = (oneshot::Sender<()>, oneshot::Receiver<()>);

#[derive(Default)]
struct Pause(Cell<Option<Gate>>);

impl Pause {
    fn arm(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, observing) = oneshot::channel();
        let (resume, paused) = oneshot::channel();
        self.0.set(Some((entered, paused)));
        (observing, resume)
    }

    async fn wait(&self) {
        if let Some((entered, resume)) = self.0.take() {
            entered.send(()).unwrap();
            resume.await.unwrap();
        }
    }
}

#[derive(Default)]
struct SteerPorts {
    admission: Pause,
    delivery: Pause,
    context: Pause,
    admissions: Cell<usize>,
}

#[async_trait(?Send)]
impl ChatExecutionCoordinatorHost for SteerPorts {
    fn chat_exists(&self, chat_id: &str) -> bool {
        chat_id == CHAT
    }
    fn can_dispatch(&self, _: &str) -> bool {
        false
    }
    fn is_control_input_view_current(&self, _: &str, _: &str) -> ExecutionOperationResult<bool> {
        Ok(true)
    }
    async fn resolve_steer_content(
        &self,
        input: QueuedSteerContent<'_>,
    ) -> ExecutionOperationResult<String> {
        self.context.wait().await;
        Ok(input.content.into())
    }
}

#[async_trait(?Send)]
impl AgentTurnRunnerPort for SteerPorts {
    async fn run_agent_turn(
        &self,
        _: &str,
        _: &str,
        _: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        panic!("unexpected launch")
    }
    async fn capture_steer_target(
        &self,
        _: &str,
        _: Option<f64>,
    ) -> ExecutionOperationResult<Option<AgentSteerTarget>> {
        Ok(Some(AgentResourceRef {
            scope: AgentResourceScope {
                executor_id: "local".into(),
                instance_id: "fixture".into(),
                integration_id: AGENT.into(),
            },
            kind: AgentSteerTargetKind::SteerTarget,
            id: "target".into(),
        }))
    }
    async fn steer_input(
        &self,
        _: &str,
        _: &str,
        _: &AgentSteerOptions,
        _: Option<&AgentSteerTarget>,
        prepare: PrepareSteerDelivery<'_>,
        _: Option<f64>,
    ) -> ExecutionOperationResult<AgentSteerResult> {
        prepare().await?;
        self.delivery.wait().await;
        Ok(AgentSteerResult::Accepted)
    }
    async fn abort_session(&self, _: &str) -> ExecutionOperationResult<bool> {
        Ok(true)
    }
    fn is_chat_running(&self, _: &str) -> bool {
        false
    }
}

#[async_trait(?Send)]
impl AcceptedInputTranscriptPort for SteerPorts {
    async fn has_matching_input(
        &self,
        _: &str,
        _: &UserMessage,
        _: &garcon_execution::types::UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        Ok(false)
    }
    async fn admit_input(
        &self,
        _: &str,
        _: UserMessage,
        _: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
        self.admissions.set(self.admissions.get() + 1);
        self.admission.wait().await;
        Ok(AcceptedInputTranscriptResult { inserted: true })
    }
    fn admit_queued_input(
        &self,
        _: &str,
        _: UserMessage,
        _: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
        panic!("unexpected queued turn admission")
    }
    fn discard_prepared_input(&self, _: &str, _: Option<&str>) -> ExecutionOperationResult<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl ProjectAdmissionPort for SteerPorts {
    async fn resolve_available(&self, _: &str, _: Option<f64>) -> ExecutionOperationResult<String> {
        Ok("/workspace".into())
    }
}

impl QueuedAttachmentAdmissionPort for SteerPorts {
    fn assert_supported(&self, _: &str, _: &[AgentCommandImage]) -> ExecutionOperationResult<()> {
        Ok(())
    }
}

struct Adoption {
    delegate: Rc<dyn TranscriptViewAdoption>,
    pause: Pause,
    calls: Cell<usize>,
}

impl TranscriptViewAdoption for Adoption {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        Box::pin(async move {
            self.calls.set(self.calls.get() + 1);
            self.pause.wait().await;
            self.delegate.ensure(key, signal).await
        })
    }

    fn repair_pinned_existing(
        &self,
        key: &garcon_ledger::store::LedgerKey,
        pin: &garcon_ledger::store::LedgerPin,
        expected_view_id: &garcon_ledger::contracts::TranscriptViewId,
    ) -> ExecutorResult<()> {
        self.delegate
            .repair_pinned_existing(key, pin, expected_view_id)
    }
}

struct ProjectSteering<'a> {
    fixture: &'a Fixture,
    view: Rc<Adoption>,
    ports: Rc<SteerPorts>,
    queue: Rc<ChatExecutionCoordinator>,
    commands: Rc<SessionCommands>,
    input: Value,
}

impl<'a> ProjectSteering<'a> {
    fn new(fixture: &'a Fixture, input: Value) -> Self {
        let clock = Rc::new(ManualClock::new(1000));
        let ports = Rc::new(SteerPorts::default());
        let queue = ChatExecutionCoordinator::new(
            ChatExecutionCoordinatorDeps {
                turn_runner: ports.clone(),
                input_transcript: ports.clone(),
                get_drain_options: Rc::new(|_| Ok(RunAgentTurnOptions::default())),
                controls: Rc::new(InMemoryChatExecutionControlRepository::new(
                    "fixture".into(),
                )),
                options: ChatExecutionCoordinatorOptions {
                    host: ports.clone(),
                    project_admission: ports.clone(),
                    attachment_admission: ports.clone(),
                    selection_admission_lock: Rc::new(KeyedLock::new()),
                    working_directory_settlement: None,
                    detached_failures: Rc::new(DetachedFailures::new(Rc::new(create_logger(
                        "fixture",
                    )))),
                },
            },
            clock.clone(),
            || uuid::Uuid::new_v4().to_string(),
            || 0.0,
        );
        let source = &fixture.controller.chats().execution.session_commands;
        let view = Rc::new(Adoption {
            delegate: source.support.adoption.clone(),
            pause: Pause::default(),
            calls: Cell::new(0),
        });
        let mut support = source.support.clone();
        support.adoption = view.clone();
        let commands = Rc::new(SessionCommands {
            support,
            queue: queue.clone(),
            ledger: Rc::new(CommandLedger::new(Default::default(), clock).unwrap()),
            directory: source.directory.clone(),
            catalog: source.catalog.clone(),
            endpoints: source.endpoints.clone(),
            transcripts: source.transcripts.clone(),
            tags: source.tags.clone(),
            new_id: source.new_id.clone(),
            ownership_transfer_pending: source.ownership_transfer_pending.clone(),
            deletion_guard: source.deletion_guard.clone(),
        });
        Self {
            fixture,
            view,
            ports,
            queue,
            commands,
            input,
        }
    }

    fn reserve_turn(&self) {
        self.queue
            .reserve_direct_turn(
                &garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap(),
                &TurnIdentity {
                    turn_id: Some("turn".into()),
                    client_request_id: Some("request".into()),
                },
            )
            .unwrap();
    }

    async fn enqueue(&self) {
        let ledger = &self.commands.ledger;
        let LedgerAcceptResult::Accepted { record } = ledger
            .accept(&LedgerAcceptInput {
                command_type: "steer".into(),
                chat_id: CHAT.into(),
                client_request_id: "steer-request".into(),
                payload: json!({"content":"Synthetic guidance"}).into(),
                turn_id: None,
                entry_id: Some("steer-entry".into()),
            })
            .await
            .unwrap()
        else {
            panic!("expected a new steer receipt");
        };
        self.queue
            .enqueue_accepted_steer(AcceptedQueueSteerCreate {
                command: AcceptedExecutionCommand {
                    key: record.key,
                    chat_id: garcon_contract::chat_id::ChatId::parse_str(&record.chat_id).unwrap(),
                    client_request_id: record.client_request_id,
                    turn_id: None,
                    entry_id: "steer-entry".into(),
                },
                content: "Synthetic guidance".into(),
                client_message_id: "steer-input".into(),
                transcript_view_id: self.fixture.view.to_string(),
                script_profile: Default::default(),
                settlement: Rc::new(ChatCommandSettlement::new(ledger.clone())),
            })
            .await
            .unwrap();
    }

    async fn control(&self) -> StoredChatExecutionControlState {
        self.queue.read_chat_execution_control(CHAT).await.unwrap()
    }

    async fn update(&self) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        let runtime = &self.fixture.controller.chats().execution.runtime;
        self.commands
            .update_project_path(
                serde_json::from_value::<ProjectPathPatchRequest>(self.input.clone()).unwrap(),
                runtime.registry.clone(),
                runtime.manager.clone(),
            )
            .await
    }
}

#[tokio::test]
async fn project_path_update_preserves_a_reserved_steer_after_stop_during_s_settlement() {
    for after_admission in [false, true] {
        with_project(true, async |fixture, previous, _, input| {
            let f = ProjectSteering::new(fixture, input);
            f.reserve_turn();
            let gate = if after_admission {
                &f.ports.delivery
            } else {
                &f.ports.admission
            };
            let (entered, resume) = gate.arm();
            f.enqueue().await;
            timeout(WAIT, entered).await.unwrap().unwrap();
            f.queue.stop_active_turn(CHAT).await.unwrap();
            assert!(!f.queue.owns_execution(CHAT));
            let before = f.control().await;
            assert_eq!(before.entries[0].id, "steer-entry");
            assert_eq!(before.entries[0].status, StoredQueueEntryStatus::Steering);
            assert!(before.recently_dispatched.is_empty());

            let error = f.update().await.unwrap_err();
            let error = error.downcast_ref::<CommandValidationError>().unwrap();
            assert_eq!(error.code, ErrorCode::CHAT_NOT_IDLE);
            assert_eq!(error.status, 409);
            assert!(error.retryable);
            assert_eq!(f.view.calls.get(), 0);
            assert!(fixture.provider.prepared_project_paths.borrow().is_empty());
            assert_eq!(
                fixture
                    .controller
                    .chats()
                    .registry()
                    .get_chat(CHAT)
                    .unwrap()
                    .project_path,
                previous
            );
            assert_eq!(f.control().await, before);
            assert!(!f.queue.owns_execution(CHAT));

            resume.send(()).unwrap();
            timeout(WAIT, f.queue.wait_for_dispatches())
                .await
                .unwrap()
                .unwrap();
            assert!(f.update().await.unwrap().success);
            let cleared = f.control().await;
            assert!(cleared.entries.is_empty());
            assert_eq!(cleared.recently_dispatched.len(), 1);
            assert_eq!(cleared.recently_dispatched[0].entry_id, "steer-entry");
        })
        .await;
    }
}

#[tokio::test]
async fn project_path_update_still_discards_unreserved_queued_guidance() {
    with_project(true, async |fixture, _, next, input| {
        let f = ProjectSteering::new(fixture, input);
        f.enqueue().await;
        assert!(!f.queue.owns_execution(CHAT));
        assert_eq!(
            f.control().await.entries[0].status,
            StoredQueueEntryStatus::Queued
        );
        assert!(f.update().await.unwrap().success);
        assert_eq!(f.ports.admissions.get(), 0);
        assert_eq!(fixture.provider.prepared_project_paths.borrow().len(), 1);
        assert_eq!(
            fixture
                .controller
                .chats()
                .registry()
                .get_chat(CHAT)
                .unwrap()
                .project_path,
            next
        );
        assert!(f.control().await.entries.is_empty());
        timeout(WAIT, f.queue.wait_for_dispatches())
            .await
            .unwrap()
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_captured_steer_cannot_admit_after_the_project_path_snapshot_reservation() {
    with_project(true, async |fixture, _, _, input| {
        let f = ProjectSteering::new(fixture, input);
        f.reserve_turn();
        let (building, context) = f.ports.context.arm();
        let (held, view) = f.view.pause.arm();
        f.enqueue().await;
        timeout(WAIT, building).await.unwrap().unwrap();
        f.queue.interrupt_active_turn(CHAT).await.unwrap();
        let (updated, _) = timeout(WAIT, async {
            tokio::join!(f.update(), async {
                held.await.unwrap();
                context.send(()).unwrap();
                f.queue.wait_for_dispatches().await.unwrap();
                assert_eq!(f.ports.admissions.get(), 0);
                assert_eq!(
                    f.control().await.entries[0].status,
                    StoredQueueEntryStatus::Queued
                );
                view.send(()).unwrap();
            })
        })
        .await
        .unwrap();
        assert!(updated.unwrap().success);
        assert!(f.control().await.entries.is_empty());
    })
    .await;
}

fn relocated_session() -> garcon_interface::transcript::AgentNativeSessionRef {
    let mut native = session().native_session.unwrap();
    native.value = json!({"id": "synthetic-relocated"}).into();
    native
}

fn observe_project_confirmation(
    fixture: &Fixture,
) -> (
    Rc<std::cell::RefCell<Vec<&'static str>>>,
    garcon_base::subscription::Subscription,
) {
    fixture
        .provider
        .relocated_session
        .replace(Some(relocated_session()));
    observe_project_events(fixture, 1)
}

fn observe_project_events(
    fixture: &Fixture,
    expected_destination_rows: usize,
) -> (
    Rc<std::cell::RefCell<Vec<&'static str>>>,
    garcon_base::subscription::Subscription,
) {
    use garcon_chats::store::RegistryEvent;
    let native = relocated_session();
    let events = Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = events.clone();
    let store = fixture.store.clone();
    let subscription = fixture.controller.chats().registry().subscribe(Rc::new(move |event| {
        match event {
            RegistryEvent::ChatProjectPathUpdated(path) if path.chat_id == CHAT => record.borrow_mut().push("path"),
            RegistryEvent::ChatDurabilityConfirmed(id) if id.as_str() == CHAT => {
                let rows = fixture_rows(&store, CHAT)?;
                assert_eq!(rows.iter().filter(|row| matches!(&row.data, LedgerRowData::Session { detail } if detail.native_session.as_ref() == Some(&native))).count(), expected_destination_rows);
                record.borrow_mut().push("confirmed");
            }
            _ => {}
        }
        Ok(())
    }));
    (events, subscription)
}

#[tokio::test]
async fn unrelated_save_publishes_renamed_project_once_before_waking() {
    use garcon_base::json_file_store::testing::fail_next_directory_sync;
    use garcon_chats::store::ChatRegistryPatch;
    with_project(true, async |fixture, _, _, input| {
        let f = ProjectSteering::new(fixture, input);
        let registry = fixture.controller.chats().registry();
        let publications = observe_project_confirmation(fixture);
        registry.flush().await.unwrap();
        let fault = fail_next_directory_sync(registry.path().parent().unwrap());
        let failure = f.update().await.unwrap_err();
        assert_eq!(
            garcon_interface::domain_error::as_domain_error(failure.as_ref())
                .unwrap()
                .code,
            ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN
        );
        assert_eq!(
            registry.chat_mutation_durability(CHAT),
            garcon_chats::store::ChatMutationDurability::Unknown
        );
        assert!(publications.0.borrow().is_empty());
        drop(fault);
        registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    tags: Some(vec!["synthetic".into()]),
                    ..Default::default()
                },
            )
            .unwrap();
        registry.flush().await.unwrap();
        registry.flush().await.unwrap();
        assert_eq!(&*publications.0.borrow(), &["path", "confirmed"]);
    })
    .await;
}

#[tokio::test]
async fn worker_replacement_only_fences_moves_with_native_work() {
    use garcon_base::json_file_store::testing::fail_next_directory_sync;
    use garcon_chats::store::ChatMutationDurability;
    for native in [false, true] {
        with_project(true, async |fixture, _, next, input| {
            let f = ProjectSteering::new(fixture, input);
            let registry = fixture.controller.chats().registry();
            if native {
                fixture
                    .provider
                    .relocated_session
                    .replace(Some(relocated_session()));
            }
            let (events, _subscription) = observe_project_events(fixture, 0);
            registry.flush().await.unwrap();
            let fault = fail_next_directory_sync(registry.path().parent().unwrap());
            f.update().await.unwrap_err();
            drop(fault);
            assert_eq!(registry.get_chat(CHAT).unwrap().project_path, next);
            assert_eq!(
                registry.chat_mutation_durability(CHAT),
                ChatMutationDurability::Unknown
            );
            if native {
                assert_eq!(
                    registry.get_chat(CHAT).unwrap().native_session,
                    Some(relocated_session())
                );
            }
            assert!(events.borrow().is_empty());
            fixture.provider.worker_instance.set(Some("replacement"));
            registry.flush().await.unwrap();
            let current = registry.get_chat(CHAT).unwrap();
            assert_eq!(current.project_path, next);
            assert_eq!(current.native_session, session().native_session);
            assert_eq!(
                registry.chat_mutation_durability(CHAT),
                ChatMutationDurability::Confirmed
            );
            assert!(registry.pending_project_move(CHAT).is_none());
            fixture
                .controller
                .chats()
                .execution
                .runtime
                .registry
                .settings_recovery()
                .assert_dispatch_current(CHAT, &registry)
                .unwrap();
            assert_eq!(&*events.borrow(), &["path", "confirmed"]);
            assert_eq!(fixture.provider.prepared_project_paths.borrow().len(), 1);
        })
        .await;
    }
}

#[tokio::test]
async fn replacing_the_session_retires_unconfirmed_project_publication() {
    use garcon_base::json_file_store::testing::fail_next_directory_sync;
    use garcon_chats::store::ChatRegistryPatch;
    with_project(true, async |fixture, _, _, input| {
        let f = ProjectSteering::new(fixture, input);
        let registry = fixture.controller.chats().registry();
        let mut native = session().native_session.unwrap();
        native.value = json!({"id":"retired"}).into();
        fixture.provider.relocated_session.replace(Some(native.clone()));
        registry.flush().await.unwrap();
        let _fault = fail_next_directory_sync(registry.path().parent().unwrap());
        f.update().await.unwrap_err();
        registry.update_chat(CHAT, ChatRegistryPatch {
            agent_session_id: Some(Some("replacement".into())),
            native_session: Some(None),
            ..Default::default()
        }).unwrap();
        registry.flush().await.unwrap();
        assert!(!fixture.rows(CHAT).unwrap().iter().any(|row| matches!(&row.data, LedgerRowData::Session { detail } if detail.native_session.as_ref() == Some(&native))));
        assert_eq!(registry.get_chat(CHAT).unwrap().agent_session_id.as_deref(), Some("replacement"));
    }).await;
}

#[tokio::test]
async fn renamed_project_discards_paused_input_before_a_covering_flush() {
    use garcon_base::json_file_store::testing::fail_directory_sync;
    use garcon_chats::store::ChatMutationDurability;
    use garcon_execution::{
        control_input_delivery::ControlInputSignal, control_state::StoredControlInput,
    };

    with_project(true, async |fixture, _, next, input| {
        let f = ProjectSteering::new(fixture, input);
        f.enqueue().await;
        f.queue.pause_chat_queue(CHAT).await.unwrap();
        f.queue
            .queue_server_control_input(
                CHAT,
                &StoredControlInput {
                    content: "Synthetic control".into(),
                    transcript_view_id: fixture.view.to_string(),
                    created_at: "2026-07-01T00:00:00.000Z".into(),
                    receipt: None,
                },
                ControlInputSignal {
                    token: &CancellationToken::new(),
                    reason: &|| "cancelled".into(),
                },
            )
            .await
            .unwrap();
        let before = f.control().await;
        assert!(before.pause.is_some());
        assert_eq!(before.entries.len(), 1);
        assert_eq!(before.control_entries.len(), 1);
        let registry = fixture.controller.chats().registry();
        let publications = observe_project_confirmation(fixture);
        registry.flush().await.unwrap();
        let fault = fail_directory_sync(registry.path().parent().unwrap());
        let error = f.update().await.unwrap_err();
        assert_eq!(
            garcon_interface::domain_error::as_domain_error(error.as_ref())
                .unwrap()
                .code,
            ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN
        );
        assert_eq!(registry.get_chat(CHAT).unwrap().project_path, next);
        assert_eq!(
            registry.chat_mutation_durability(CHAT),
            ChatMutationDurability::Unknown
        );
        let cleared = f.control().await;
        assert!(cleared.entries.is_empty());
        assert!(cleared.control_entries.is_empty());
        assert!(cleared.pause.is_none());
        assert!(publications.0.borrow().is_empty());
        let still_unknown = f.update().await.unwrap_err();
        assert_eq!(
            garcon_interface::domain_error::as_domain_error(still_unknown.as_ref())
                .unwrap()
                .code,
            ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN
        );
        assert!(publications.0.borrow().is_empty());
        drop(fault);
        let cleanup = f.update().await.unwrap_err();
        assert_eq!(
            cleanup.to_string(),
            "Project path saved but cleanup unconfirmed"
        );
        assert_eq!(fixture.provider.prepared_project_paths.borrow().len(), 1);
        assert_eq!(&*publications.0.borrow(), &["path", "confirmed"]);
        assert_eq!(
            registry.chat_mutation_durability(CHAT),
            ChatMutationDurability::Confirmed
        );
        assert_eq!(f.control().await, cleared);
        assert!(!f.queue.owns_execution(CHAT));
    })
    .await;
}

#[tokio::test]
async fn project_listener_supersession_only_clears_the_original_session_queue() {
    use garcon_chats::store::{ChatRegistryPatch, RegistryEvent};

    for replace_session in [false, true] {
        with_project(true, async |fixture, _, next, input| {
            let f = ProjectSteering::new(fixture, input);
            f.enqueue().await;
            let before = f.control().await;
            let registry = fixture.controller.chats().registry();
            let mut target = session().native_session.unwrap();
            target.value = json!({"id": "synthetic-relocated"}).into();
            fixture.provider.relocated_session.replace(Some(target.clone()));
            let _listener = registry.subscribe(Rc::new({
                let registry = registry.clone();
                move |event| {
                    if matches!(event, RegistryEvent::ChatProjectPathUpdated(path) if path.chat_id == CHAT) {
                        registry.update_chat(CHAT, ChatRegistryPatch {
                            agent_session_id: replace_session.then(|| Some("replacement".into())),
                            model: Some("changed-model".into()),
                            ..Default::default()
                        })?;
                    }
                    Ok(())
                }
            }));
            let error = f.update().await.unwrap_err();
            assert_eq!(garcon_interface::domain_error::as_domain_error(error.as_ref()).unwrap().code, ErrorCode::PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN);
            let current = registry.get_chat(CHAT).unwrap();
            assert_eq!(current.project_path, next);
            assert_eq!(current.model, "changed-model");
            if registry.pending_project_move(CHAT).is_some() {
                assert!(!replace_session);
                assert!(fixture.controller.chats().execution.runtime.registry.settings_recovery()
                    .assert_dispatch_current(CHAT, &registry).is_err());
            }
            registry.flush().await.unwrap();
            assert!(registry.pending_project_move(CHAT).is_none());
            let rows = fixture.rows(CHAT).unwrap();
            if replace_session {
                assert_eq!(current.agent_session_id.as_deref(), Some("replacement"));
                assert!(!rows.iter().any(|row| matches!(&row.data, LedgerRowData::Session { detail } if detail.native_session.as_ref() == Some(&target))));
                assert_eq!(f.control().await, before);
            } else {
                assert_eq!(current.agent_session_id, Some(session().agent_session_id));
                assert_eq!(current.native_session.as_ref(), Some(&target));
                let recorded = rows.iter().rev().find_map(|row| match &row.data {
                    LedgerRowData::Session { detail } => Some(detail),
                    _ => None,
                }).unwrap();
                fixture.controller.chats().execution.runtime.registry.settings_recovery()
                    .assert_dispatch_current(CHAT, &registry).unwrap();
                assert_eq!(recorded.agent_session_id, session().agent_session_id);
                assert_eq!(recorded.native_session.as_ref(), Some(&target));
                assert_eq!(rows.iter().filter(|row| matches!(&row.data, LedgerRowData::Session { detail } if detail.native_session.as_ref() == Some(&target))).count(), 1);
                assert!(f.control().await.entries.is_empty());
            }
        }).await;
    }
}

#[tokio::test]
async fn project_retry_matches_server_recorded_origin_and_canonical_destination() {
    use garcon_base::json_file_store::testing::fail_directory_sync;
    use garcon_chats::store::{ChatMutationDurability, ChatRegistryPatch};
    use garcon_contract::chat_modes::PermissionMode;

    with_project(true, async |fixture, previous, next, input| {
        let mut f = ProjectSteering::new(fixture, input);
        let registry = fixture.controller.chats().registry();
        registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    permission_mode: Some(PermissionMode::ManualBypass),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        registry.flush().await.unwrap();
        let fault = fail_directory_sync(registry.path().parent().unwrap());
        f.update().await.unwrap_err();
        let saved = registry.get_chat(CHAT).unwrap();
        assert_eq!(saved.project_path, next);
        assert_eq!(saved.permission_mode, PermissionMode::ManualBypass);

        f.input["expectedProjectPath"] = json!(next);
        let stale = f.update().await.unwrap_err();
        assert_eq!(
            stale.downcast_ref::<CommandValidationError>().unwrap().code,
            ErrorCode::STALE_CHAT_OWNERSHIP
        );
        assert_eq!(
            registry.chat_mutation_durability(CHAT),
            ChatMutationDurability::Unknown
        );

        f.input["expectedProjectPath"] = json!(previous);
        f.input["projectPath"] = json!("other-alias");
        fixture
            .provider
            .project_resolutions
            .borrow_mut()
            .push_back(previous.into());
        let stale = f.update().await.unwrap_err();
        assert_eq!(
            stale.downcast_ref::<CommandValidationError>().unwrap().code,
            ErrorCode::STALE_CHAT_OWNERSHIP
        );
        assert_eq!(
            registry.chat_mutation_durability(CHAT),
            ChatMutationDurability::Unknown
        );
        drop(fault);

        f.input["projectPath"] = json!("alias");
        fixture
            .provider
            .project_resolutions
            .borrow_mut()
            .push_back(next.into());
        let response = f.update().await.unwrap();
        assert_eq!(response.previous_project_path, previous);
        assert_eq!(response.project_path, next);
        assert_eq!(
            registry.get_chat(CHAT).unwrap().permission_mode,
            PermissionMode::ManualBypass
        );
        assert_eq!(fixture.provider.prepared_project_paths.borrow().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn covering_flush_during_project_inspection_preserves_the_original_retry() {
    use garcon_base::json_file_store::testing::fail_directory_sync;
    use garcon_chats::store::{ChatMutationDurability, RegistryEvent};

    for (prepared, redirected) in [(false, false), (true, false), (false, true)] {
        with_project(true, async |fixture, previous, next, input| {
            let mut f = ProjectSteering::new(fixture, input);
            let registry = fixture.controller.chats().registry();
            let publications = prepared.then(|| observe_project_confirmation(fixture));
            let _observer = registry.subscribe(Rc::new(|event| {
                if matches!(event, RegistryEvent::ChatProjectPathUpdated(_)) {
                    return Err("Synthetic path notification failure".into());
                }
                Ok(())
            }));
            registry.flush().await.unwrap();
            let fault = fail_directory_sync(registry.path().parent().unwrap());
            f.update().await.unwrap_err();
            assert_eq!(
                registry.chat_mutation_durability(CHAT),
                ChatMutationDurability::Unknown
            );
            f.input["projectPath"] = json!("alias");
            fixture
                .provider
                .project_resolutions
                .borrow_mut()
                .push_back(if redirected { previous } else { next }.into());
            fixture
                .provider
                .project_delay
                .set(std::time::Duration::from_millis(250));
            let mut retry = Box::pin(f.update());
            assert!(futures::poll!(&mut retry).is_pending());
            assert!(fixture.provider.project_delay.get().is_zero());
            drop(fault);
            if !prepared {
                fixture.provider.worker_instance.set(Some("replacement"));
            }
            registry.flush().await.unwrap();
            assert_eq!(
                registry.chat_mutation_durability(CHAT),
                ChatMutationDurability::Confirmed
            );
            let result = retry.await;
            if redirected {
                assert_eq!(
                    result
                        .unwrap_err()
                        .downcast_ref::<CommandValidationError>()
                        .unwrap()
                        .code,
                    ErrorCode::STALE_CHAT_OWNERSHIP
                );
            } else if let Some((events, _subscription)) = publications {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "Project path saved but cleanup unconfirmed"
                );
                assert_eq!(&*events.borrow(), &["path", "confirmed"]);
            } else {
                assert_eq!(result.unwrap().project_path, next);
            }
            assert_eq!(fixture.provider.prepared_project_paths.borrow().len(), 1);
            fixture.provider.worker_instance.set(None);
        })
        .await;
    }
}
