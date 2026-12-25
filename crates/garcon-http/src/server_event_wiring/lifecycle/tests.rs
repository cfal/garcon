use std::{cell::Cell, path::Path, process::Command, time::Duration};

use async_trait::async_trait;
use garcon_base::{KeyedLock, detached_failures::DetachedFailures};
use garcon_chats::{
    chat_processing_activity::{ChatProcessingActivity, RunningChatSource, TurnReservationSource},
    chat_transient_feed::ChatTransientFeedStore,
    metadata_store::{ExistingTranscriptPreview, MetadataIndex, MetadataTranscriptSource},
    registry_contracts::ChatRegistryEntry,
    store::ChatRegistry,
};
use garcon_contract::{
    chat_types::UserMessage,
    cli_presentation::{CliBodyDisclosure, CliPresentation, CliRowFormat},
    executors::AgentExecutionTarget,
    ws_requests::AgentCommandImage,
};
use garcon_execution::{
    accepted_input_transcript::{
        AcceptedInputTranscriptPort, AcceptedInputTranscriptResult, IdentifiedUserInput,
    },
    agent_registry::AgentRegistryOptions,
    chat_execution_control_repository::InMemoryChatExecutionControlRepository,
    chat_execution_coordinator::{
        ChatExecutionCoordinatorDeps, ChatExecutionCoordinatorHost, ChatExecutionCoordinatorOptions,
    },
    command_ledger::{CommandLedger, CommandLedgerStatus, CommandTurnResult, LedgerAcceptInput},
    runtime_router::{
        AgentRuntimeRouterOptions, RoutingChat, RuntimeRouterChats, RuntimeTranscriptLedger,
    },
    session_types::{AgentSteerOptions, RunAgentTurnOptions},
    turn_identity::TurnIdentity,
    types::{
        AgentTurnRunnerPort, ChatExecutionQueries, PrepareSteerDelivery, ProjectAdmissionPort,
        QueuedAttachmentAdmissionPort, UserInputAdmissionOptions,
    },
};
use garcon_interface::{
    integration::AgentIntegration,
    producer::{AgentFinalResponse, AgentProducerEvent, AgentRunFailureDetail, AgentRunOutcome},
    services::{AgentSteerResult, AgentSteerTarget},
};
use garcon_js::clock::ManualClock;
use garcon_ledger::{
    service::{
        AppendChatRowInput, TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService,
        TranscriptLedgerServiceOptions,
    },
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};
use serde_json::json;
use tokio::sync::{Notify, oneshot};

use super::{super::ServerEventWiringDeps, *};

mod activity_recovery;
mod delegated_ordering;
mod ordering;
mod resend_fanout;
mod run_settlement;
mod start_compensation;
mod wiring_contract;

const CHAT: &str = "1000000000000001";
const TURN: &str = "turn-1";
const REQUEST: &str = "request-1";

#[derive(Default)]
struct IdleExecution {
    registry: Option<Rc<ChatRegistry>>,
    abort_commits_terminal: Option<(Rc<AgentRegistry>, Rc<TranscriptLedgerService>)>,
    abort_return: RefCell<Option<oneshot::Receiver<()>>>,
    rejected_launch: Option<(Rc<TranscriptLedgerService>, Rc<Notify>)>,
    rejected_queue_launch: Option<(Rc<AgentRegistry>, Rc<TranscriptLedgerService>)>,
    launch_rejected: Cell<bool>,
}

impl ExecutionIntegrationDirectory for IdleExecution {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        panic!("these lifecycle tests do not require integrations");
    }
    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        None
    }
    fn integrations_for(&self, _: &str) -> ExecutorResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![])
    }
    fn is_ready(&self, _: &str) -> bool {
        true
    }
}

impl RuntimeRouterChats for IdleExecution {
    fn get_chat(&self, _: &str) -> Option<RoutingChat> {
        None
    }
}

fn agents(ledger: Rc<TranscriptLedgerService>) -> Rc<AgentRegistry> {
    let logger = Rc::new(create_logger("test"));
    let idle = Rc::new(IdleExecution::default());
    let directory = Rc::new(AgentDirectory::new(idle.clone()));
    Rc::new(AgentRegistry::new(AgentRegistryOptions {
        runtime: AgentRuntimeRouterOptions {
            registry: idle,
            directory: directory.clone(),
            ledger: Rc::new(RuntimeTranscriptLedger(ledger)),
            detached_failures: Rc::new(DetachedFailures::new(logger.clone())),
        },
        directory,
        get_carry_over_revision: Rc::new(|_| String::new()),
        ownership_transfer_pending: Rc::new(|_| false),
        logger,
    }))
}

#[async_trait(?Send)]
impl AgentTurnRunnerPort for IdleExecution {
    async fn run_agent_turn(
        &self,
        chat: &str,
        _: &str,
        options: RunAgentTurnOptions,
    ) -> ExecutorResult<()> {
        if let Some((agents, ledger)) = &self.rejected_queue_launch {
            agents.events().track_turn(
                chat,
                &TurnEventMetadata {
                    turn_id: options.turn_id.clone(),
                    client_request_id: options.client_request_id.clone(),
                    command_type: options.command_type,
                    ..Default::default()
                },
            )?;
            let run = ledger.begin_run(chat, options.turn_id.as_deref())?;
            let message = "Synthetic queued launch refusal";
            ledger.fail_run(
                chat,
                &run,
                Some(AgentRunFailureDetail {
                    code: "INTERNAL_ERROR".into(),
                    message: Some(message.into()),
                }),
            )?;
            return Err(message.into());
        }
        if let Some((ledger, _)) = &self.rejected_launch {
            let run = ledger.begin_run(chat, options.turn_id.as_deref())?;
            let detail = AgentRunFailureDetail {
                code: "SESSION_BUSY".into(),
                message: Some("Synthetic detached run is still active".into()),
            };
            let error = detail.message.clone().unwrap();
            ledger.fail_run(chat, &run, Some(detail))?;
            self.launch_rejected.set(true);
            return Err(error.into());
        }
        panic!("an idle chat has no queued turn to run");
    }
    async fn capture_steer_target(
        &self,
        _: &str,
        _: Option<f64>,
    ) -> ExecutorResult<Option<AgentSteerTarget>> {
        Ok(None)
    }
    async fn steer_input(
        &self,
        _: &str,
        _: &str,
        _: &AgentSteerOptions,
        _: Option<&AgentSteerTarget>,
        _: PrepareSteerDelivery<'_>,
        _: Option<f64>,
    ) -> ExecutorResult<AgentSteerResult> {
        panic!("an idle chat has no steer target");
    }
    async fn abort_session(&self, chat: &str) -> ExecutorResult<bool> {
        if let Some((_, ledger)) = &self.abort_commits_terminal
            && ledger.is_run_active(chat, None)
        {
            ledger.interrupt_run(chat)?;
            let abort_return = self.abort_return.take();
            if let Some(abort_return) = abort_return {
                abort_return.await?;
            }
            return Ok(true);
        }
        Ok(false)
    }
    fn is_chat_running(&self, _: &str) -> bool {
        false
    }
}

#[async_trait(?Send)]
impl ChatExecutionCoordinatorHost for IdleExecution {
    async fn wait_for_transcript_commit_dispatch(&self, chat: &str) {
        if let Some((ledger, activity)) = &self.rejected_launch {
            ledger.capture_after_commit_dispatch(chat, || ()).await;
            if self.launch_rejected.get() {
                activity.notified().await;
            }
        }
    }

    async fn wait_for_terminal_enqueue(&self, chat: &str, run: &str) {
        if let Some((agents, ledger)) = self
            .abort_commits_terminal
            .as_ref()
            .or(self.rejected_queue_launch.as_ref())
        {
            agents.wait_for_terminal_enqueue(ledger, chat, run).await;
        }
    }

    fn chat_exists(&self, chat: &str) -> bool {
        self.registry
            .as_ref()
            .map_or(chat == CHAT, |registry| registry.has_chat(chat))
    }
    fn can_dispatch(&self, _: &str) -> bool {
        self.rejected_queue_launch.is_some()
    }
    fn is_control_input_view_current(&self, _: &str, _: &str) -> ExecutorResult<bool> {
        Ok(true)
    }
}

#[async_trait(?Send)]
impl ProjectAdmissionPort for IdleExecution {
    async fn resolve_available(&self, _: &str, _: Option<f64>) -> ExecutorResult<String> {
        Ok("/workspace".into())
    }
}

impl QueuedAttachmentAdmissionPort for IdleExecution {
    fn assert_supported(&self, _: &str, _: &[AgentCommandImage]) -> ExecutorResult<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl AcceptedInputTranscriptPort for IdleExecution {
    async fn has_matching_input(
        &self,
        _: &str,
        _: &UserMessage,
        _: &UserInputAdmissionOptions,
    ) -> ExecutorResult<bool> {
        Ok(false)
    }
    async fn admit_input(
        &self,
        chat: &str,
        message: UserMessage,
        input: IdentifiedUserInput<'_>,
    ) -> ExecutorResult<AcceptedInputTranscriptResult> {
        if let Some((ledger, _)) = &self.rejected_launch {
            let view = garcon_ledger::contracts::transcript_view_id(
                input.options.transcript_view_id.as_deref().unwrap(),
            )?;
            let composition = ledger.append_input_and_compose(
                chat,
                garcon_ledger::service::AppendInput {
                    view_id: &view,
                    detail: &garcon_ledger::contracts::LedgerUserInputDetail {
                        client_message_id: input.options.client_message_id.clone(),
                        message,
                        attachments: vec![],
                        steer: false,
                        preamble_boundary: None,
                        preamble_prefix_receipt: None,
                    },
                    excluded_ordinals: None,
                    preamble_boundary: None,
                    preambles: &[],
                },
            )?;
            return Ok(AcceptedInputTranscriptResult {
                inserted: composition.inserted,
            });
        }
        panic!("terminal fanout does not admit input");
    }
    fn admit_queued_input(
        &self,
        chat: &str,
        message: UserMessage,
        input: IdentifiedUserInput<'_>,
    ) -> ExecutorResult<AcceptedInputTranscriptResult> {
        if let Some((_, ledger)) = &self.rejected_queue_launch {
            let view = ledger.native_activity_state(chat)?.view_id;
            let composition = ledger.append_queued_input_and_compose(
                chat,
                garcon_ledger::service::AppendInput {
                    view_id: &view,
                    detail: &garcon_ledger::contracts::LedgerUserInputDetail {
                        client_message_id: input.options.client_message_id.clone(),
                        message,
                        attachments: vec![],
                        steer: false,
                        preamble_boundary: None,
                        preamble_prefix_receipt: None,
                    },
                    excluded_ordinals: None,
                    preamble_boundary: None,
                    preambles: &[],
                },
            )?;
            return Ok(AcceptedInputTranscriptResult {
                inserted: composition.inserted,
            });
        }
        panic!("terminal fanout does not admit queued input");
    }
    fn discard_prepared_input(&self, _: &str, _: Option<&str>) -> ExecutorResult<()> {
        Ok(())
    }
}

fn coordinator(
    clock: Rc<dyn Clock>,
    ports: FixturePorts,
    agents: &Rc<AgentRegistry>,
    ledger: &Rc<TranscriptLedgerService>,
    registry: &Rc<ChatRegistry>,
) -> Rc<ChatExecutionCoordinator> {
    let idle = Rc::new(IdleExecution {
        registry: ports.track_registry.then(|| registry.clone()),
        abort_commits_terminal: ports
            .abort_commits_terminal
            .then(|| (agents.clone(), ledger.clone())),
        abort_return: RefCell::new(ports.abort_return),
        rejected_launch: ports
            .reject_launch
            .map(|activity| (ledger.clone(), activity)),
        rejected_queue_launch: ports
            .reject_queue_launch
            .then(|| (agents.clone(), ledger.clone())),
        launch_rejected: Cell::new(false),
    });
    let next_id = Cell::new(0);
    ChatExecutionCoordinator::new(
        ChatExecutionCoordinatorDeps {
            turn_runner: idle.clone(),
            input_transcript: ports.input_transcript.unwrap_or_else(|| idle.clone()),
            get_drain_options: Rc::new(|_| Ok(RunAgentTurnOptions::default())),
            controls: Rc::new(InMemoryChatExecutionControlRepository::new(
                "fixture-instance".into(),
            )),
            options: ChatExecutionCoordinatorOptions {
                host: idle.clone(),
                working_directory_settlement: ports.working_directory_settlement,
                project_admission: idle.clone(),
                attachment_admission: idle,
                selection_admission_lock: Rc::new(KeyedLock::new()),
                detached_failures: Rc::new(DetachedFailures::new(Rc::new(create_logger("test")))),
            },
        },
        clock,
        move || {
            let id = next_id.get();
            next_id.set(id + 1);
            if id == 0 {
                "fixture-id".into()
            } else {
                format!("fixture-id-{id}")
            }
        },
        || 0.0,
    )
}

struct PreviewSource(Rc<TranscriptLedgerStore>);

impl MetadataTranscriptSource for PreviewSource {
    fn existing_view_id(&self, chat: &ChatId) -> ExecutorResult<Option<String>> {
        Ok(self
            .0
            .existing_current_view(chat)?
            .map(|view| view.view_id.to_string()))
    }

    fn existing_preview(
        &self,
        _: &ChatRegistryEntry,
        chat: &ChatId,
    ) -> ExecutorResult<Option<ExistingTranscriptPreview>> {
        Ok(self
            .existing_view_id(chat)?
            .map(|_| ExistingTranscriptPreview { preview: None }))
    }
}

#[derive(Default)]
struct Processing(Cell<bool>, RefCell<Vec<String>>);

impl RunningChatSource for Processing {
    fn is_chat_running(&self, chat: &str) -> bool {
        self.1.borrow().iter().any(|running| running == chat)
    }

    fn get_running_chat_ids_snapshot(&self) -> Vec<String> {
        self.1.borrow().clone()
    }
}

impl TurnReservationSource for Processing {
    fn is_chat_turn_reserved(&self, chat: &str) -> bool {
        chat == CHAT && self.0.get()
    }

    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        if self.0.get() {
            vec![CHAT.into()]
        } else {
            vec![]
        }
    }

    fn is_chat_stop_in_flight(&self, chat: &str) -> bool {
        self.is_chat_turn_reserved(chat)
    }
}

struct CoordinatorReservations(Rc<ChatExecutionCoordinator>);

impl TurnReservationSource for CoordinatorReservations {
    fn is_chat_turn_reserved(&self, chat: &str) -> bool {
        self.0.is_chat_turn_reserved(chat)
    }

    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        self.0.get_turn_reserved_chat_ids()
    }

    fn is_chat_stop_in_flight(&self, chat: &str) -> bool {
        self.0.is_chat_stop_in_flight(chat)
    }
}

struct Fixture {
    events: Rc<RefCell<Vec<ServerWsMessage>>>,
    control_events: Rc<RefCell<Vec<String>>>,
    catalog_dirty: Rc<RefCell<Vec<String>>>,
    ledger: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    wiring: Rc<ServerEventWiring>,
    agents: Rc<AgentRegistry>,
    coordinator: Rc<ChatExecutionCoordinator>,
    commands: Rc<CommandLedger>,
    processing: Rc<Processing>,
    clock: Rc<ManualClock>,
    subscriptions: [Subscription; 3],
    pin: RefCell<Option<garcon_ledger::store::LedgerPin>>,
}

#[derive(Default)]
struct FixturePorts {
    track_registry: bool,
    abort_commits_terminal: bool,
    abort_return: Option<oneshot::Receiver<()>>,
    reject_launch: Option<Rc<Notify>>,
    reject_queue_launch: bool,
    working_directory_settlement:
        Option<Rc<dyn garcon_execution::turn_terminal_settlement::WorkingDirectorySettlementPort>>,
    input_transcript: Option<Rc<dyn AcceptedInputTranscriptPort>>,
    outcome_reader: Option<Rc<dyn garcon_chats::metadata_store::MetadataOutcomeReader>>,
    replace_metadata: Option<Rc<super::super::ReplaceChatMetadata>>,
    reconnecting_chat: Option<(&'static str, Rc<Cell<bool>>)>,
    command_clock: Option<Rc<dyn Clock>>,
    resend_candidates: Option<Rc<super::super::ResendCandidates>>,
}

impl Fixture {
    async fn open(workspace: &Path) -> Self {
        Self::open_with(workspace, |_, _| FixturePorts::default()).await
    }

    async fn open_with(
        workspace: &Path,
        ports: impl FnOnce(&Rc<TranscriptLedgerStore>, &Rc<TranscriptLedgerService>) -> FixturePorts,
    ) -> Self {
        Self::build(workspace, ports, |_, processing| processing.clone()).await
    }

    async fn open_with_coordinator_reservations(workspace: &Path) -> Self {
        Self::build(
            workspace,
            |_, _| FixturePorts::default(),
            |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
        )
        .await
    }

    async fn open_with_ledger_interrupts(workspace: &Path) -> Self {
        Self::build(
            workspace,
            |_, _| FixturePorts {
                abort_commits_terminal: true,
                ..Default::default()
            },
            |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
        )
        .await
    }

    async fn build(
        workspace: &Path,
        ports: impl FnOnce(&Rc<TranscriptLedgerStore>, &Rc<TranscriptLedgerService>) -> FixturePorts,
        reservations: impl FnOnce(
            &Rc<ChatExecutionCoordinator>,
            &Rc<Processing>,
        ) -> Rc<dyn TurnReservationSource>,
    ) -> Self {
        std::fs::write(workspace.join("chats.json"), json!({
            "version":6,"sessions":{CHAT:{
                "agentId":"shell","agentOwnershipEpoch":"fixture-epoch","agentSettingsById":{},
                "projectPath":"/srv/seeded-project","carryOverSegments":[],"nativeSeedReceipt":null,
                "carryOverMigrationQuarantine":null,"parentChatId":null,"lineage":null
            }}
        }).to_string()).unwrap();
        let registry = ChatRegistry::open(workspace).await.unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(
                &workspace.join("ledgers").to_string_lossy(),
                Default::default(),
            )
            .unwrap(),
        );
        for chat in registry.list_chat_ids() {
            let key = store.register_chat_key(&chat).unwrap();
            drop(store.probe_existing_pinned(&key).await.unwrap());
        }
        let clock = Rc::new(ManualClock::new(1_000_000_000_000));
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            TranscriptLedgerServiceOptions {
                clock: Some(clock.clone()),
                ..Default::default()
            },
        ));
        let agents = agents(ledger.clone());
        let mut ports = ports(&store, &ledger);
        let outcome_reader = ports.outcome_reader.take();
        let replace_metadata = ports.replace_metadata.take();
        let reconnecting_chat = ports.reconnecting_chat.take();
        let command_clock = ports.command_clock.take();
        let resend_candidates = ports.resend_candidates.take();
        let launch_rejection_activity = ports.reject_launch.clone();
        let coordinator = coordinator(clock.clone(), ports, &agents, &ledger, &registry);
        let processing = Rc::new(Processing::default());
        let reservations = reservations(&coordinator, &processing);
        let events = Rc::new(RefCell::new(Vec::new()));
        let control_events = Rc::new(RefCell::new(Vec::new()));
        let metadata = MetadataIndex::open(
            registry.clone(),
            Rc::new(PreviewSource(store.clone())),
            garcon_chats::metadata_store::MetadataIndexOptions {
                outcome_reader,
                ..Default::default()
            },
        )
        .await;
        let wiring = ServerEventWiring::new(ServerEventWiringDeps {
            registry,
            ledger: ledger.clone(),
            metadata,
            processing: Rc::new(ChatProcessingActivity {
                running: processing.clone(),
                reservations,
                is_chat_executor_reconnecting: Rc::new(move |chat| {
                    reconnecting_chat
                        .as_ref()
                        .is_some_and(|(id, reconnecting)| *id == chat && reconnecting.get())
                }),
            }),
            feeds: Rc::new(ChatTransientFeedStore::new("fixture-instance".into()).unwrap()),
            activities: Rc::default(),
            replace_metadata: replace_metadata
                .unwrap_or_else(|| Rc::new(|_, _| async { Ok(()) }.boxed_local())),
            resend_candidates: resend_candidates.unwrap_or_else(|| Rc::new(|_| Ok(vec![]))),
            needs_resend_candidates: Rc::new(|_| true),
            queued_resend_candidates: Rc::new({
                let store = store.clone();
                move |chat, mark| {
                    Ok(store
                        .resend_candidates_through(chat, mark)?
                        .into_iter()
                        .map(|row| {
                            let garcon_ledger::contracts::LedgerRowData::UserInput { detail } =
                                row.data
                            else {
                                panic!("resend must be user input");
                            };
                            garcon_contract::chat_view::ResendCandidate {
                                ordinal: garcon_js::Number(row.ordinal as f64),
                                content: detail.message.content,
                                attachment_names: Vec::new(),
                            }
                        })
                        .collect())
                }
            }),
            publish: {
                let events = events.clone();
                Rc::new(move |event| {
                    let mut events = events.borrow_mut();
                    if let Some(ready) = &launch_rejection_activity
                        && matches!(&event, ServerWsMessage::ChatActivityUpdated(_))
                        && matches!(events.last(), Some(ServerWsMessage::ChatMessages(messages))
                            if messages.turn_id.as_deref() == Some(TURN))
                    {
                        ready.notify_one();
                    }
                    events.push(event);
                })
            },
            publish_execution_control: {
                let control_events = control_events.clone();
                Rc::new(move |event| {
                    control_events
                        .borrow_mut()
                        .push(serde_json::to_string(&event).unwrap());
                })
            },
        });
        let commands = Rc::new(
            CommandLedger::new(
                Default::default(),
                command_clock.unwrap_or_else(|| clock.clone()),
            )
            .unwrap(),
        );
        let catalog_dirty = Rc::new(RefCell::new(Vec::new()));
        let execution_events = wiring
            .wire_execution(
                &coordinator,
                &agents,
                commands.clone(),
                clock.clone(),
                Rc::new({
                    let catalog_dirty = catalog_dirty.clone();
                    move |chat| catalog_dirty.borrow_mut().push(chat.to_owned())
                }),
            )
            .unwrap();
        let subscriptions = [
            wiring.wire_transcript(&agents),
            execution_events,
            agents.bind_transcript_commits(&ledger, commands.clone()),
        ];
        Self {
            events,
            control_events,
            catalog_dirty,
            ledger,
            store,
            wiring,
            agents,
            coordinator,
            commands,
            processing,
            clock,
            subscriptions,
            pin: RefCell::default(),
        }
    }

    async fn initialize_empty_view(&self) -> garcon_ledger::contracts::TranscriptViewId {
        let pin = self.store.pin_chat_for_test(CHAT).await.unwrap();
        let view = self
            .store
            .initialize_current_view(
                CHAT,
                InitializeViewInput {
                    view_id: None,
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .unwrap()
            .view_id;
        self.pin.replace(Some(pin));
        view
    }

    async fn commit_row(&self) -> oneshot::Sender<()> {
        let (release, hold) = oneshot::channel();
        drop(
            self.wiring
                .queue
                .schedule(CHAT, "test barrier", async move {
                    let _ = hold.await;
                }),
        );
        let (delivery, delivered) = oneshot::channel();
        let delivery = RefCell::new(Some(delivery));
        let unsubscribe = self.ledger.subscribe(Rc::new(move |_| {
            if let Some(delivery) = delivery.borrow_mut().take() {
                delivery.send(()).unwrap();
            }
            TranscriptCommitWork::Complete(Ok(()))
        }));
        let view_id = self.initialize_empty_view().await;
        self.ledger
            .append_chat_row(
                CHAT,
                AppendChatRowInput {
                    view_id: &view_id,
                    client_message_id: "row-1",
                    presentation: &CliPresentation::Info,
                    format: CliRowFormat::Plain,
                    disclosure: CliBodyDisclosure::Expanded,
                    title: None,
                    content: "Synthetic transcript row",
                },
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), delivered)
            .await
            .unwrap()
            .unwrap();
        drop(unsubscribe);
        release
    }

    async fn accept_run(&self) {
        self.commands
            .accept(&LedgerAcceptInput {
                command_type: "agent-run".into(),
                chat_id: CHAT.into(),
                client_request_id: REQUEST.into(),
                payload: json!({}).into(),
                turn_id: Some(TURN.into()),
                entry_id: None,
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn releasing_event_subscriptions_stops_fanout_while_the_sources_stay_live() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture
                .pin
                .replace(Some(fixture.store.pin_chat_for_test(CHAT).await.unwrap()));
            let view = fixture
                .store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            let append = |id| {
                fixture
                    .ledger
                    .append_chat_row(
                        CHAT,
                        AppendChatRowInput {
                            view_id: &view.view_id,
                            client_message_id: id,
                            presentation: &CliPresentation::Info,
                            format: CliRowFormat::Plain,
                            disclosure: CliBodyDisclosure::Expanded,
                            title: None,
                            content: "Synthetic transcript row",
                        },
                    )
                    .unwrap();
            };
            append("observed");
            fixture.wiring.capture_commit_fanout(CHAT).await;
            fixture.agents.events().publish_session(CHAT).await;
            assert!(
                fixture
                    .events
                    .borrow()
                    .iter()
                    .any(|event| { matches!(event, ServerWsMessage::ChatMessages(_)) })
            );
            assert!(
                fixture
                    .events
                    .borrow()
                    .iter()
                    .any(|event| { matches!(event, ServerWsMessage::ChatSessionCreated(_)) })
            );

            let [transcript, execution, _bridge] = fixture.subscriptions;
            drop((transcript, execution));
            fixture.events.borrow_mut().clear();
            append("unobserved");
            fixture.wiring.capture_commit_fanout(CHAT).await;
            fixture.agents.events().publish_session(CHAT).await;
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(fixture.events.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn command_projection_waits_for_prior_commit_fanout_but_not_later_commits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture
                .pin
                .replace(Some(fixture.store.pin_chat_for_test(CHAT).await.unwrap()));
            let view = fixture
                .store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: None,
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            let hold_fanout = || {
                let (release, hold) = oneshot::channel();
                drop(
                    fixture
                        .wiring
                        .queue
                        .schedule(CHAT, "test barrier", async move {
                            let _ = hold.await;
                        }),
                );
                release
            };
            let append = |id| {
                fixture
                    .ledger
                    .append_chat_row(
                        CHAT,
                        AppendChatRowInput {
                            view_id: &view.view_id,
                            client_message_id: id,
                            presentation: &CliPresentation::Info,
                            format: CliRowFormat::Plain,
                            disclosure: CliBodyDisclosure::Expanded,
                            title: None,
                            content: "Synthetic transcript row",
                        },
                    )
                    .unwrap();
            };
            let first = hold_fanout();
            let (dispatched, dispatch) = oneshot::channel();
            let dispatched = RefCell::new(Some(dispatched));
            let off = fixture.ledger.subscribe(Rc::new(move |_| {
                if let Some(dispatched) = dispatched.take() {
                    dispatched.send(()).unwrap();
                }
                TranscriptCommitWork::Complete(Ok(()))
            }));
            append("before-projection");
            let mut before_projection = fixture.wiring.capture_commit_fanout(CHAT);
            assert!(futures::poll!(&mut before_projection).is_pending());
            dispatch.await.unwrap();
            drop(off);
            let later = hold_fanout();
            append("after-projection");
            first.send(()).unwrap();
            before_projection.await;
            let published_rows = || {
                fixture
                    .events
                    .borrow()
                    .iter()
                    .filter(|event| matches!(event, ServerWsMessage::ChatMessages(_)))
                    .count()
            };
            assert_eq!(published_rows(), 1);
            later.send(()).unwrap();
            fixture.wiring.capture_commit_fanout(CHAT).await;
            assert_eq!(published_rows(), 2);
        })
        .await;
}

#[tokio::test]
async fn publishes_a_committed_row_before_stop_and_keeps_the_captured_phase() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture.accept_run().await;
            let release = fixture.commit_row().await;
            fixture.processing.0.set(true);
            fixture.wiring.session_stopped(
                chat_id(CHAT).unwrap(),
                ChatStopOutcome::InterruptRequested,
                ChatStopIntent::Stop,
                Some(&TurnIdentity {
                    turn_id: Some(TURN.into()),
                    client_request_id: Some(REQUEST.into()),
                }),
            );
            fixture.processing.0.set(false);
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            let command = fixture
                .commands
                .get_record(&command_ledger_key("agent-run", CHAT, REQUEST))
                .await
                .unwrap();
            assert_eq!(command.status, CommandLedgerStatus::Finished);
            assert_eq!(
                command.interruption_reason(),
                Some(&InterruptionReason::UserStop)
            );
            fixture.wiring.session_stopped(
                chat_id(CHAT).unwrap(),
                ChatStopOutcome::AlreadyIdle,
                ChatStopIntent::Stop,
                None,
            );
            fixture.wiring.wait_for_idle().await.unwrap();
            let events = fixture.events.borrow();
            assert!(matches!(
                events.first(),
                Some(ServerWsMessage::ChatMessages(_))
            ));
            let bun = Command::new("bun")
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/oracles/chat-lifecycle-events.ts"),
                )
                .output()
                .unwrap();
            assert!(
                bun.status.success(),
                "{}",
                String::from_utf8_lossy(&bun.stderr)
            );
            assert_eq!(
                serde_json::to_string(&events[1..]).unwrap(),
                String::from_utf8(bun.stdout).unwrap().trim_end()
            );
        })
        .await;
}

#[tokio::test]
async fn deduplicates_agent_and_queue_failure_by_turn_and_settles_the_command() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let release = fixture.commit_row().await;
            fixture.accept_run().await;
            let chat_id = chat_id(CHAT).unwrap();
            let turn = TurnEventMetadata {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
                command_type: Some(TurnCommandType::AgentRun),
                ..Default::default()
            };
            fixture.wiring.queue_failure(
                chat_id.clone(),
                "Synthetic queue failure".into(),
                turn.clone(),
                fixture.clock.clone(),
            );
            release.send(()).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture
                .wiring
                .handle_failure(
                    &chat_id,
                    "Synthetic duplicate failure",
                    Some("INVALID_INPUT"),
                    Some(&turn),
                    None,
                    fixture.clock.as_ref(),
                    false,
                )
                .await
                .unwrap();
            let command = fixture
                .commands
                .get_record(&command_ledger_key("agent-run", CHAT, REQUEST))
                .await
                .unwrap();
            assert_eq!(command.status, CommandLedgerStatus::Failed);
            assert_eq!(
                command.error().map(String::as_str),
                Some("Synthetic queue failure")
            );
            assert_eq!(
                command.error_code().map(String::as_str),
                Some("INTERNAL_ERROR")
            );
            assert!(command.public_terminal_at().is_some());
            let events = fixture.events.borrow();
            let failures = events
                .iter()
                .filter_map(|event| match event {
                    ServerWsMessage::AgentRunFailed(event) => Some(event),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0].turn_id.as_deref(), Some(TURN));
            assert_eq!(failures[0].error, "Synthetic queue failure");
        })
        .await;
}

#[tokio::test]
async fn committed_message_fanout_precedes_terminal_processing_and_finished_event() {
    tokio::task::LocalSet::new().run_until(async {
        let workspace = tempfile::tempdir().unwrap();
        let fixture = Fixture::open(workspace.path()).await;
        let agents = &fixture.agents;
        fixture.accept_run().await;
        agents.events().track_turn(CHAT, &TurnEventMetadata {
            turn_id: Some(TURN.into()),
            client_request_id: Some(REQUEST.into()),
            command_type: Some(TurnCommandType::AgentRun),
            ..Default::default()
        }).unwrap();
        let release = fixture.commit_row().await;
        let dispatch = Rc::new(Notify::new());
        let _transcript = agents.subscribe_transcript_commits(Rc::new({
            let dispatch = dispatch.clone();
            move |event| {
                if matches!(event.as_ref(), TranscriptCommitEvent::RunEnded { .. }) {
                    dispatch.notify_one();
                }
                ListenerWork::Synchronous(Ok(()))
            }
        }));
        let terminal = Rc::new(Notify::new());
        let _finished = agents.events().on_finished(Rc::new({
            let terminal = terminal.clone();
            move |_, _, _, _| {
                terminal.notify_one();
                ListenerWork::Synchronous(Ok(()))
            }
        }));
        let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
        fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
        producer.sink().publish(AgentProducerEvent::RunEnded {
            run_id: TURN.into(),
            outcome: AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text { text: "Synthetic answer".into() }),
            },
            working_directory: None,
        }).unwrap();
        tokio::time::timeout(Duration::from_secs(5), dispatch.notified()).await.unwrap();
        assert!(fixture.events.borrow().is_empty());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), terminal.notified()).await.unwrap();
        fixture.wiring.wait_for_idle().await.unwrap();
        let command = fixture.commands.get_record(&command_ledger_key("agent-run", CHAT, REQUEST)).await.unwrap();
        assert_eq!(command.status, CommandLedgerStatus::Finished);
        assert!(command.public_terminal_at().is_some());
        assert!(matches!(command.turn_result(),
            Some(CommandTurnResult::Available { text, .. }) if text == "Synthetic answer"));
        assert!(matches!(fixture.events.borrow().as_slice(), [
            ServerWsMessage::ChatMessages(_),
            ServerWsMessage::ChatMessages(run_ended),
            ServerWsMessage::ChatActivityUpdated(_),
            ServerWsMessage::ChatProcessingUpdated(phase),
            ServerWsMessage::ChatActivityUpdated(_),
            ServerWsMessage::AgentRunFinished(finished),
        ] if run_ended.turn_id.as_deref() == Some(TURN) && phase.phase.is_none()
            && finished.turn_id.as_deref() == Some(TURN) && finished.client_request_id.as_deref() == Some(REQUEST)));
    }).await;
}

#[tokio::test]
async fn infallible_publishers_deliver_repair_and_invalidation_events_in_order() {
    async fn await_unit(future: impl std::future::Future<Output = ()>) {
        future.await;
    }

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            let chat_id = ChatId::parse_str(CHAT).unwrap();
            let _chat_publisher: Rc<super::super::ChatEventPublisher> = Rc::new(|_| ());
            let _control_publisher: Rc<super::super::ChatExecutionControlPublisher> =
                Rc::new(|_| ());
            let (release, held) = oneshot::channel();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(CHAT, "test barrier", async move {
                        let _ = held.await;
                    }),
            );
            fixture
                .wiring
                .notify_chat_script_permissions_invalidated(&chat_id);
            await_unit(fixture.wiring.repair_chat_metadata()).await;
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [ServerWsMessage::ChatListRefreshRequested(repair)]
                    if repair.reason == ChatListInvalidationReason::MetadataRepaired,
            ));
            release.send(()).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [
                    ServerWsMessage::ChatListRefreshRequested(_),
                    ServerWsMessage::ChatScriptPermissionsInvalidated(policy),
                    ServerWsMessage::ChatActivityUpdated(activity),
                ] if policy.chat_id == CHAT && activity.chat_id == CHAT,
            ));
        })
        .await;
}

#[tokio::test]
async fn chat_invalidations_wait_for_messages_and_skip_deleted_chats() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            let chat_id = ChatId::parse_str(CHAT).unwrap();
            let release = fixture.commit_row().await;
            fixture
                .wiring
                .notify_chat_preambles_invalidated(&chat_id, 1);
            fixture
                .wiring
                .notify_chat_script_permissions_invalidated(&chat_id);
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [
                    ServerWsMessage::ChatMessages(_),
                    ServerWsMessage::ChatPreamblesInvalidated(event),
                    ServerWsMessage::ChatScriptPermissionsInvalidated(policy),
                    ServerWsMessage::ChatActivityUpdated(activity),
                ] if event.chat_id == CHAT && event.revision == 1 && policy.chat_id == CHAT && activity.chat_id == CHAT,
            ));
            fixture.events.borrow_mut().clear();

            let (release, held) = oneshot::channel();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(CHAT, "test barrier", async move {
                        let _ = held.await;
                    }),
            );
            fixture
                .wiring
                .notify_chat_preambles_invalidated(&chat_id, 2);
            fixture
                .wiring
                .notify_chat_script_permissions_invalidated(&chat_id);
            fixture
                .wiring
                .deps
                .registry
                .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                .unwrap();
            fixture
                .wiring
                .notify_chat_preambles_invalidated(&chat_id, 3);
            fixture
                .wiring
                .notify_chat_script_permissions_invalidated(&chat_id);
            release.send(()).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [ServerWsMessage::ChatSessionDeleted(_)],
            ));
            fixture.wiring.deps.registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn retires_deleted_turn_receipts_through_the_chat_publication_queue() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            fixture.accept_run().await;
            fixture.commands.begin_chat_deletion(CHAT);
            let (release, held) = oneshot::channel();
            drop(fixture.wiring.queue.clone().schedule(
                CHAT,
                "prior chat publication",
                async move {
                    let _ = held.await;
                },
            ));
            fixture
                .wiring
                .deps
                .registry
                .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                .unwrap();
            assert!(fixture.events.borrow().is_empty());
            assert!(
                fixture
                    .commands
                    .get_turn_record(CHAT, TURN)
                    .await
                    .unwrap()
                    .public_terminal_at()
                    .is_none()
            );
            release.send(()).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [ServerWsMessage::ChatSessionDeleted(_)],
            ));
            let record = fixture.commands.get_turn_record(CHAT, TURN).await.unwrap();
            assert!(record.public_terminal_at().is_some());
            assert_eq!(
                record.interruption_reason(),
                Some(&InterruptionReason::ChatDeleted)
            );
            fixture.wiring.deps.registry.flush().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn publishes_the_registry_project_path_after_persistence() {
    use garcon_chats::store::ChatRegistryProjectPathUpdate;
    use garcon_contract::ws_events::ChatProjectPathUpdatedPayload;

    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(root.path()).await;
            fixture
                .wiring
                .deps
                .registry
                .update_project_path(
                    CHAT,
                    ChatRegistryProjectPathUpdate {
                        path: ChatProjectPathUpdatedPayload {
                            chat_id: CHAT.into(),
                            project_path: "/srv/other-project".into(),
                            effective_project_key: "/srv/other-project".into(),
                            previous_project_path: "/srv/seeded-project".into(),
                        },
                        native_session: garcon_js::OptionalNullable::ABSENT,
                    },
                )
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [ServerWsMessage::ChatProjectPathUpdated(event)]
                    if event.chat_id == CHAT
                        && event.project_path == "/srv/other-project"
                        && event.effective_project_key == "/srv/other-project"
                        && event.previous_project_path == "/srv/seeded-project"
            ));
            let reopened = ChatRegistry::open(root.path()).await.unwrap();
            assert_eq!(
                reopened.get_chat(CHAT).unwrap().project_path,
                "/srv/other-project"
            );
        })
        .await;
}

#[tokio::test]
async fn publishes_the_reserved_phase_once_a_first_turn_chat_enters_the_registry() {
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{
        chat_id::parse_chat_id, chat_types::ChatProcessingPhase, preambles::ChatPreambleSelection,
    };

    const FIRST_TURN: &str = "1000000000000002";
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::open_with_coordinator_reservations(root.path()).await;
            let registry = fixture.wiring.deps.registry.clone();
            let reservation = fixture
                .coordinator
                .reserve_direct_turn(
                    &chat_id(FIRST_TURN).unwrap(),
                    &TurnIdentity {
                        turn_id: Some(TURN.into()),
                        client_request_id: Some(REQUEST.into()),
                    },
                )
                .unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(
                fixture.events.borrow().is_empty(),
                "a chat outside the registry is not broadcast"
            );

            let (release, hold) = oneshot::channel();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(FIRST_TURN, "test barrier", async move {
                        let _ = hold.await;
                    }),
            );
            registry
                .add_chat(NewChatRegistryEntry::new(
                    parse_chat_id(&json!(FIRST_TURN)).unwrap(),
                    "shell".into(),
                    "fixture-model".into(),
                    "/srv/first-turn-project".into(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                ))
                .unwrap();
            assert!(
                fixture.events.borrow().is_empty(),
                "the republish waits behind earlier work queued for the chat"
            );
            release.send(()).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatProcessingUpdated(processing),
                ServerWsMessage::ChatActivityUpdated(_),
            ] if processing.chat_id == FIRST_TURN
                    && processing.phase == Some(ChatProcessingPhase::Running)));

            fixture
                .coordinator
                .release_direct_turn(&reservation)
                .await
                .unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(matches!(&fixture.events.borrow().as_slice()[2..], [
                ServerWsMessage::ChatProcessingUpdated(processing),
                ServerWsMessage::ChatActivityUpdated(_),
            ] if processing.chat_id == FIRST_TURN && processing.phase.is_none()));
        })
        .await;
}

#[tokio::test]
async fn control_update_with_a_queued_entry_matches_bun_bytes_and_the_shared_parser() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture
                .coordinator
                .create_chat_queue_entry(CHAT, "Synthetic queued input".into(), None)
                .await
                .unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            let wire = fixture.control_events.take();
            assert_eq!(wire.len(), 1);
            assert_eq!(
                wire[0],
                include_str!("../../../tests/fixtures/chat-execution-control-event.json")
                    .trim_end()
            );
            let parsed = garcon_contract::ws_events::parse_server_ws_message(
                &garcon_js::json::parse(&wire[0]).unwrap(),
            )
            .unwrap();
            assert!(
                matches!(parsed, Some(ServerWsMessage::ChatExecutionControlUpdated(message))
            if message.control.queue.entries.len() == 1)
            );
        })
        .await;
}
