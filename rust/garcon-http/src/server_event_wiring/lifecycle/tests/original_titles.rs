use garcon_contract::{
    agent_turn_receipt::{AgentTurnOutput, AgentTurnOutputUnavailableReason, AgentTurnReceipt},
    chat_activity::{ChatActivityStatus, ChatRunOutcome},
    chat_command_contracts::{PermissionDecisionPayload, SteerDeliveryOutcome},
    chat_transient_feed::{ChatTransientControlAction, ChatTransientFeedMutationBody},
    chat_types::{ChatMessage, ToolUseChatMessage},
};
use garcon_execution::{
    agent_turn_receipt_projector::{AgentTurnReceiptProjection, project_agent_turn_receipt},
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{CommandLedgerRecord, UnavailableTurnResultReason},
    turn_terminal_settlement::WorkingDirectorySettlementPort,
    types::{
        AcceptedDirectInput, AcceptedExecutionCommand, ChatExecutionCommands,
        CommandSettlementPort, DirectDispatch, PreScheduleFailure,
    },
};
use garcon_interface::{
    execution::AgentExecutionAdmission,
    producer::{
        AgentPermissionResponseCapability, AgentProducedRow, AgentProducerPermission,
        AgentRequestedPermission, AgentRunFailureDetail,
    },
    resources::{AgentPermissionResponseKind, AgentResourceScope, create_agent_resource_ref},
};
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerUserInputDetail, RunOutcome},
    producer_lease::ProducerLease,
    service::AppendInput,
};
use tokio::{task::LocalSet, time::timeout};
use tokio_util::sync::CancellationToken;

use super::*;

const WAIT: Duration = Duration::from_secs(5);
const RESPONSE: &str = "Synthetic completed output";
const OCCURRENCE: &str = "11111111-1111-4111-8111-111111111111";
const AT: &str = "2026-01-01T00:00:00.000Z";

struct BeforeRunInputs;

#[async_trait(?Send)]
impl AcceptedInputTranscriptPort for BeforeRunInputs {
    fn has_matching_input(
        &self,
        _: &str,
        _: &UserMessage,
        _: &UserInputAdmissionOptions,
    ) -> ExecutorResult<bool> {
        Ok(false)
    }

    async fn admit_input(
        &self,
        _: &str,
        _: UserMessage,
        _: IdentifiedUserInput<'_>,
    ) -> ExecutorResult<AcceptedInputTranscriptResult> {
        Ok(AcceptedInputTranscriptResult { inserted: true })
    }

    fn admit_queued_input(
        &self,
        _: &str,
        _: UserMessage,
        _: IdentifiedUserInput<'_>,
    ) -> ExecutorResult<AcceptedInputTranscriptResult> {
        unreachable!("no queue dispatch")
    }

    fn discard_prepared_input(&self, _: &str, _: Option<&str>) -> ExecutorResult<()> {
        Ok(())
    }
}

async fn open_before_run(workspace: &Path) -> Fixture {
    Fixture::build(
        workspace,
        |_, _| FixturePorts {
            input_transcript: Some(Rc::new(BeforeRunInputs)),
            ..Default::default()
        },
        |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
    )
    .await
}

struct HoldFailureSettlement {
    ledger: ChatCommandSettlement,
    barrier: RefCell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

#[async_trait(?Send)]
impl CommandSettlementPort for HoldFailureSettlement {
    async fn mark_scheduled(
        &self,
        command: &AcceptedExecutionCommand,
        turn: Option<&str>,
    ) -> ExecutorResult<()> {
        self.ledger.mark_scheduled(command, turn).await
    }

    async fn mark_pre_schedule_failure(
        &self,
        _: &AcceptedExecutionCommand,
        _: PreScheduleFailure<'_>,
    ) -> ExecutorResult<()> {
        unreachable!("the failure must follow scheduling")
    }

    async fn settle_queue_mutation(
        &self,
        _: &AcceptedExecutionCommand,
        _: &str,
    ) -> ExecutorResult<()> {
        unreachable!("no queue mutation")
    }

    async fn settle_queue_mutation_failure(
        &self,
        _: &AcceptedExecutionCommand,
        _: &(dyn std::error::Error + 'static),
    ) -> ExecutorResult<()> {
        unreachable!("no queue mutation")
    }

    async fn settle_steer_success(
        &self,
        _: &AcceptedExecutionCommand,
        _: &str,
    ) -> ExecutorResult<()> {
        unreachable!("no steer")
    }

    async fn settle_steer_failure(
        &self,
        _: &AcceptedExecutionCommand,
        _: &(dyn std::error::Error + 'static),
        _: Option<SteerDeliveryOutcome>,
    ) -> ExecutorResult<()> {
        unreachable!("no steer")
    }

    async fn settle_operation_failure(
        &self,
        command: &AcceptedExecutionCommand,
        error: &(dyn std::error::Error + 'static),
    ) -> ExecutorResult<()> {
        self.ledger.settle_operation_failure(command, error).await?;
        let (entered, held) = self.barrier.borrow_mut().take().unwrap();
        entered.send(()).unwrap();
        held.await?;
        Ok(())
    }

    async fn settle_duplicate_input(&self, _: &AcceptedExecutionCommand) -> ExecutorResult<()> {
        unreachable!("no duplicate input")
    }
}

fn turn() -> TurnEventMetadata {
    TurnEventMetadata {
        turn_id: Some(TURN.into()),
        client_request_id: Some(REQUEST.into()),
        command_type: Some(TurnCommandType::AgentRun),
        ..Default::default()
    }
}

fn identity() -> TurnIdentity {
    TurnIdentity {
        turn_id: Some(TURN.into()),
        client_request_id: Some(REQUEST.into()),
    }
}

fn pending_receipt(fixture: &Fixture) -> impl Future<Output = CommandLedgerRecord> + use<> {
    let wait = fixture.commands.wait_for_turn_terminal(
        CHAT,
        TURN,
        &CancellationToken::new(),
        || "receipt canceled",
    );
    async move { timeout(WAIT, wait).await.unwrap().unwrap().unwrap() }
}

fn begin_provider_run(fixture: &Fixture) -> Rc<ProducerLease> {
    fixture.agents.events().track_turn(CHAT, &turn()).unwrap();
    let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
    fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
    producer
}

fn commit_terminal(producer: &Rc<ProducerLease>, outcome: RunOutcome, response: Option<&str>) {
    publish_terminal(producer, TURN, outcome, response);
}

fn publish_terminal(
    producer: &Rc<ProducerLease>,
    run: &str,
    outcome: RunOutcome,
    response: Option<&str>,
) {
    let outcome = match outcome {
        RunOutcome::Finished => AgentRunOutcome::Finished {
            final_response: response.map(|text| AgentFinalResponse::Text { text: text.into() }),
        },
        RunOutcome::Failed => AgentRunOutcome::Failed {
            error: Some(AgentRunFailureDetail {
                code: "INTERNAL_ERROR".into(),
                message: Some("Synthetic run failure".into()),
            }),
        },
        RunOutcome::Interrupted => AgentRunOutcome::Interrupted,
    };
    producer
        .sink()
        .publish(AgentProducerEvent::RunEnded {
            run_id: run.into(),
            outcome,
            working_directory: None,
        })
        .unwrap();
}

fn hold_publication(fixture: &Fixture) -> oneshot::Sender<()> {
    let (release, held) = oneshot::channel::<()>();
    drop(
        fixture
            .wiring
            .queue
            .schedule(CHAT, "hold publication", async {
                held.await?;
                Ok(())
            }),
    );
    release
}

struct PermissionFixture {
    events: Rc<RefCell<Vec<ServerWsMessage>>>,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    wiring: Rc<ServerEventWiring>,
    processing: Rc<Processing>,
    producer: Rc<ProducerLease>,
    control: ChatTransientControlAction,
    _agents: Rc<AgentRegistry>,
    _subscriptions: [Subscription; 2],
}

impl PermissionFixture {
    async fn open(workspace: &Path) -> Self {
        let fixture = Fixture::open(workspace).await;
        fixture.initialize_empty_view();
        let Fixture {
            events,
            store,
            wiring,
            processing,
            commands,
            subscriptions,
            ..
        } = fixture;
        drop(subscriptions);
        let ledger = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            TranscriptLedgerServiceOptions {
                server_instance_id: Some("fixture-instance".into()),
                ..Default::default()
            },
        ));
        let deps = &wiring.deps;
        let wiring = ServerEventWiring::new(ServerEventWiringDeps {
            ledger: ledger.clone(),
            registry: deps.registry.clone(),
            metadata: deps.metadata.clone(),
            processing: deps.processing.clone(),
            feeds: deps.feeds.clone(),
            activities: deps.activities.clone(),
            replace_metadata: deps.replace_metadata.clone(),
            resend_candidates: deps.resend_candidates.clone(),
            queued_resend_candidates: deps.queued_resend_candidates.clone(),
            publish: deps.publish.clone(),
            publish_execution_control: deps.publish_execution_control.clone(),
        });
        let agents = agents(ledger.clone());
        let subscriptions = [
            wiring.wire_transcript(&agents),
            agents.bind_transcript_commits(&ledger, commands),
        ];
        let producer = ledger.open_producer(CHAT, "shell").unwrap();
        ledger.begin_run(CHAT, Some(TURN)).unwrap();
        Self {
            events,
            store,
            ledger,
            wiring,
            processing,
            producer,
            control: ChatTransientControlAction {
                server_instance_id: "fixture-instance".into(),
                chat_id: CHAT.into(),
                run_id: TURN.into(),
                permission_occurrence_id: OCCURRENCE.into(),
            },
            _agents: agents,
            _subscriptions: subscriptions,
        }
    }

    fn request(&self) {
        let response = create_agent_resource_ref(
            AgentResourceScope {
                executor_id: "local".into(),
                instance_id: "fixture-instance".into(),
                integration_id: "shell".into(),
            },
            AgentPermissionResponseKind::PermissionResponse,
            || "synthetic-permission".into(),
        );
        self.producer
            .sink()
            .publish(AgentProducerEvent::Permission {
                run_id: TURN.into(),
                permission: AgentProducerPermission::Requested {
                    lifecycle: AgentRequestedPermission::Requested {
                        permission_occurrence_id: OCCURRENCE.into(),
                        requested_tool: Box::new(ToolUseChatMessage::Bash {
                            timestamp: AT.into(),
                            tool_id: "synthetic-tool".into(),
                            command: "pwd".into(),
                            description: None,
                        }),
                        options: vec![],
                        reason: None,
                    },
                    decision: AgentPermissionResponseCapability {
                        permission_occurrence_id: OCCURRENCE.into(),
                        response,
                    },
                },
            })
            .unwrap();
    }

    async fn idle(&self) {
        timeout(WAIT, self.ledger.capture_after_commit_dispatch(CHAT, || ()))
            .await
            .unwrap();
        timeout(WAIT, self.wiring.wait_for_idle())
            .await
            .unwrap()
            .unwrap();
    }

    fn latest_activity(&self) -> Option<ChatActivityStatus> {
        self.events
            .borrow()
            .iter()
            .rev()
            .find_map(|event| match event {
                ServerWsMessage::ChatActivityUpdated(activity) => Some(activity.activity_status),
                _ => None,
            })
            .unwrap()
    }
}

#[tokio::test]
async fn publishes_working_actionable_permission_resumed_work_and_settled_results_in_the_queued_fanout()
 {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = PermissionFixture::open(workspace.path()).await;
            let chat = chat_id(CHAT).unwrap();
            let metadata = &fixture.wiring.deps.metadata;
            metadata.begin_run_attempt(&chat, TURN);
            fixture.processing.1.borrow_mut().push(CHAT.into());
            fixture.wiring.schedule_processing(&chat);
            fixture.idle().await;
            assert_eq!(fixture.latest_activity(), Some(ChatActivityStatus::Working));

            fixture.request();
            fixture.idle().await;
            assert_eq!(
                fixture.latest_activity(),
                Some(ChatActivityStatus::PendingUserAction)
            );
            let claim = fixture
                .ledger
                .claim_permission_resolution(&fixture.control)
                .unwrap();
            fixture.idle().await;
            assert_eq!(fixture.latest_activity(), Some(ChatActivityStatus::Working));
            fixture
                .ledger
                .abandon_permission_resolution(&claim)
                .unwrap();
            fixture.idle().await;
            assert_eq!(
                fixture.latest_activity(),
                Some(ChatActivityStatus::PendingUserAction)
            );
            let claim = fixture
                .ledger
                .claim_permission_resolution(&fixture.control)
                .unwrap();
            fixture
                .ledger
                .complete_permission_resolution(
                    &claim,
                    PermissionDecisionPayload {
                        allow: true,
                        always_allow: None,
                        response: None,
                    },
                )
                .unwrap();
            fixture.idle().await;
            assert_eq!(fixture.latest_activity(), Some(ChatActivityStatus::Working));

            fixture.processing.1.borrow_mut().clear();
            commit_terminal(&fixture.producer, RunOutcome::Finished, None);
            fixture.idle().await;
            assert_eq!(
                fixture.latest_activity(),
                Some(ChatActivityStatus::Complete)
            );

            let view = fixture
                .store
                .existing_current_view(CHAT)
                .unwrap()
                .unwrap()
                .view_id;
            for (run, outcome, expected) in [
                ("turn-failed", RunOutcome::Failed, ChatActivityStatus::Error),
                (
                    "turn-finished",
                    RunOutcome::Finished,
                    ChatActivityStatus::Complete,
                ),
            ] {
                let input = UserMessage {
                    timestamp: AT.into(),
                    content: "Synthetic input".into(),
                    images: None,
                    metadata: None,
                    presentation: None,
                };
                metadata.begin_run_attempt(&chat, run);
                fixture.ledger.begin_run(CHAT, Some(run)).unwrap();
                if outcome == RunOutcome::Failed {
                    fixture
                        .ledger
                        .append_input_and_compose(
                            CHAT,
                            AppendInput {
                                view_id: &view,
                                detail: &LedgerUserInputDetail {
                                    client_message_id: None,
                                    message: input,
                                    attachments: vec![],
                                    steer: false,
                                    preamble_boundary: None,
                                    preamble_prefix_receipt: None,
                                },
                                excluded_ordinals: None,
                                preamble_boundary: None,
                                preambles: &[],
                            },
                        )
                        .unwrap();
                } else {
                    fixture
                        .producer
                        .sink()
                        .publish(AgentProducerEvent::Rows {
                            rows: vec![AgentProducedRow {
                                message: ChatMessage::User(input),
                                provider_meta: None,
                            }],
                        })
                        .unwrap();
                }
                fixture.idle().await;
                assert_eq!(metadata.get_run_outcome(&chat), None);
                publish_terminal(&fixture.producer, run, outcome, None);
                fixture.idle().await;
                assert_eq!(fixture.latest_activity(), Some(expected));
            }
            let events = fixture.events.borrow();
            let rows = events
                .iter()
                .position(|event| matches!(event, ServerWsMessage::ChatMessages(_)))
                .unwrap();
            let pending = events
                .iter()
                .position(|event| {
                    matches!(event, ServerWsMessage::ChatActivityUpdated(activity)
            if activity.activity_status == Some(ChatActivityStatus::PendingUserAction))
                })
                .unwrap();
            assert!(rows < pending);
        })
        .await;
}

#[tokio::test]
async fn removes_a_validated_permission_through_the_production_registry_listener_chain_without_a_terminal_fact()
 {
    LocalSet::new().run_until(async {
        let workspace = tempfile::tempdir().unwrap();
        let fixture = PermissionFixture::open(workspace.path()).await;
        fixture.request();
        let feeds = &fixture.wiring.deps.feeds;
        assert!(feeds.validate_action(&fixture.control).is_err());
        fixture.idle().await;
        let row = feeds.validate_action(&fixture.control).unwrap();
        let claim = fixture.ledger.claim_permission_resolution(&fixture.control).unwrap();
        fixture.ledger.retire_permission_resolution(&claim);
        fixture.ledger.drain_commit_notifications().await;
        fixture.idle().await;

        let events = fixture.events.borrow();
        assert!(matches!(events.as_slice(), [
            ServerWsMessage::ChatMessages(_),
            ServerWsMessage::ChatTransientFeedMutation(upsert),
            ServerWsMessage::ChatActivityUpdated(requested),
            ServerWsMessage::ChatActivityUpdated(claimed),
            ServerWsMessage::ChatTransientFeedMutation(remove),
            ServerWsMessage::ChatActivityUpdated(retired),
        ] if upsert.transient_revision == 1
            && matches!(upsert.mutation, ChatTransientFeedMutationBody::Upsert { .. })
            && requested.activity_status.is_none()
            && claimed.activity_status.is_none()
            && remove.server_instance_id == "fixture-instance"
            && remove.chat_id == CHAT
            && remove.transcript_view_id == row.transcript.transcript_view_id
            && remove.transient_revision == 2
            && matches!(&remove.mutation, ChatTransientFeedMutationBody::Remove { permission_occurrence_id } if permission_occurrence_id == OCCURRENCE)
            && retired.activity_status.is_none()), "{events:?}");
        assert!(matches!(fixture.store.current_rows(CHAT).unwrap().as_slice(), [row]
            if matches!(row.data, LedgerRowData::PermissionRequested { .. })));
        assert!(fixture.ledger.is_run_active(CHAT, Some(TURN)));
        assert!(feeds.current_snapshot(CHAT).unwrap().rows.is_empty());
        assert!(feeds.validate_action(&fixture.control).is_err());
    }).await;
}

async fn schedule(
    fixture: &Fixture,
    dispatch: DirectDispatch,
    settlement: Rc<dyn CommandSettlementPort>,
) {
    fixture
        .commands
        .accept(&LedgerAcceptInput {
            command_type: "chat-start".into(),
            chat_id: CHAT.into(),
            client_request_id: REQUEST.into(),
            payload: json!({}).into(),
            turn_id: Some(TURN.into()),
            entry_id: None,
        })
        .await
        .unwrap();
    fixture
        .coordinator
        .schedule_direct_input(AcceptedDirectInput {
            command: AcceptedExecutionCommand {
                key: command_ledger_key("chat-start", CHAT, REQUEST),
                chat_id: CHAT.into(),
                client_request_id: REQUEST.into(),
                turn_id: Some(TURN.into()),
                entry_id: None,
            },
            content: "Synthetic task".into(),
            options: RunAgentTurnOptions {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
                client_message_id: Some("synthetic-input".into()),
                command_type: Some(TurnCommandType::ChatStart),
                ..Default::default()
            },
            settlement,
            preparation: None,
            dispatch: Some(dispatch),
            user_message_presentation: None,
            admission_deadline: None,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn settles_stop_before_a_run_exists_and_fences_delayed_startup_from_its_successor() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = open_before_run(workspace.path()).await;
            let (prepared, waiting) = oneshot::channel();
            let (release, held) = oneshot::channel::<()>();
            let delivered = Rc::new(Cell::new(false));
            schedule(
                &fixture,
                Box::new({
                    let delivered = delivered.clone();
                    move |admission| {
                        Box::pin(async move {
                            prepared.send(()).unwrap();
                            held.await?;
                            if admission.signal().is_cancelled() {
                                return Err("Synthetic delayed startup was interrupted".into());
                            }
                            delivered.set(true);
                            Ok(())
                        })
                    }
                }),
                Rc::new(ChatCommandSettlement::new(fixture.commands.clone())),
            )
            .await;
            let receipt = pending_receipt(&fixture);
            timeout(WAIT, waiting).await.unwrap().unwrap();
            assert!(fixture.coordinator.owns_execution(CHAT));
            assert!(fixture.store.existing_current_view(CHAT).unwrap().is_none());
            assert_eq!(
                fixture
                    .coordinator
                    .interrupt_active_turn(CHAT)
                    .await
                    .unwrap(),
                ChatStopOutcome::InterruptRequested
            );
            fixture.wiring.wait_for_idle().await.unwrap();
            let record = receipt.await;
            assert_eq!(record.status, CommandLedgerStatus::Finished);
            assert_eq!(
                record.interruption_reason(),
                Some(&InterruptionReason::UserStop)
            );

            let successor = fixture
                .coordinator
                .reserve_direct_turn(
                    CHAT,
                    &TurnIdentity {
                        turn_id: Some("successor-turn".into()),
                        client_request_id: Some("successor-request".into()),
                    },
                )
                .unwrap();
            release.send(()).unwrap();
            fixture.coordinator.wait_for_dispatches().await.unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(!delivered.get());
            assert!(fixture.coordinator.owns_execution(CHAT));
            assert!(!successor.execution_admission.signal().is_cancelled());
            let record = fixture.commands.get_turn_record(CHAT, TURN).await.unwrap();
            assert_eq!(record.status, CommandLedgerStatus::Finished);
            assert_eq!(
                record.interruption_reason(),
                Some(&InterruptionReason::UserStop)
            );
            assert!(fixture.store.existing_current_view(CHAT).unwrap().is_none());
            assert!(
                fixture
                    .events
                    .borrow()
                    .iter()
                    .all(|event| !matches!(event, ServerWsMessage::AgentRunFailed(_)))
            );
            fixture
                .coordinator
                .release_direct_turn(&successor)
                .await
                .unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn preserves_a_committed_receipt_when_stop_or_interrupt_precedes_terminal_publication() {
    LocalSet::new()
        .run_until(async {
            for stop in [false, true] {
                for (outcome, response) in [
                    (RunOutcome::Finished, Some(RESPONSE)),
                    (RunOutcome::Finished, None),
                    (RunOutcome::Failed, None),
                ] {
                    let workspace = tempfile::tempdir().unwrap();
                    let fixture = Fixture::open_with_ledger_interrupts(workspace.path()).await;
                    let _authority = fixture
                        .coordinator
                        .subscribe_run_ended_committed(fixture.ledger.as_ref());
                    fixture.initialize_empty_view();
                    fixture.accept_run().await;
                    let receipt = pending_receipt(&fixture);
                    fixture
                        .coordinator
                        .reserve_direct_turn(CHAT, &identity())
                        .unwrap();
                    let producer = begin_provider_run(&fixture);
                    fixture.wiring.wait_for_idle().await.unwrap();
                    let release = hold_publication(&fixture);
                    commit_terminal(&producer, outcome, response);
                    assert!(fixture.coordinator.owns_execution(CHAT));
                    let stop_started = async {
                        if stop {
                            fixture.coordinator.stop_active_turn(CHAT).await.unwrap();
                        } else {
                            fixture
                                .coordinator
                                .interrupt_active_turn(CHAT)
                                .await
                                .unwrap();
                        }
                    };
                    let mut stop_started = std::pin::pin!(stop_started);
                    let ready = futures::poll!(&mut stop_started).is_ready();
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
                    if !ready {
                        timeout(WAIT, stop_started).await.unwrap();
                    }
                    fixture.ledger.drain_commit_notifications().await;
                    fixture.wiring.wait_for_idle().await.unwrap();
                    let record = receipt.await;
                    assert!(record.interruption_reason().is_none());
                    match project_agent_turn_receipt(&record) {
                        AgentTurnReceiptProjection::Found {
                            receipt: AgentTurnReceipt::Completed(receipt),
                        } if outcome == RunOutcome::Finished => match (response, receipt.output) {
                            (Some(expected), AgentTurnOutput::Available(value)) => {
                                assert_eq!(value.text, expected)
                            }
                            (None, AgentTurnOutput::Unavailable(value)) => assert_eq!(
                                value.reason,
                                AgentTurnOutputUnavailableReason::NoFinalResponse
                            ),
                            (_, output) => panic!("unexpected completed turn output: {output:?}"),
                        },
                        AgentTurnReceiptProjection::Found {
                            receipt: AgentTurnReceipt::Failed(receipt),
                        } if outcome == RunOutcome::Failed => {
                            assert_eq!(receipt.error, "Synthetic run failure");
                        }
                        _ => panic!("expected provider receipt for {outcome:?}, got {record:?}"),
                    }
                    assert!(!fixture.coordinator.owns_execution(CHAT));
                    let rows = fixture.store.current_rows(CHAT).unwrap();
                    assert_eq!(
                        rows.iter()
                            .filter_map(|row| match &row.data {
                                LedgerRowData::RunEnded { outcome, .. } => Some(*outcome),
                                _ => None,
                            })
                            .collect::<Vec<_>>(),
                        [outcome],
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn settles_stop_and_interrupt_during_pre_run_failure_settlement_and_fences_its_successor() {
    LocalSet::new()
        .run_until(async {
            for stop in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = open_before_run(workspace.path()).await;
                let (entered, waiting) = oneshot::channel();
                let (release, held) = oneshot::channel();
                schedule(
                    &fixture,
                    Box::new(|_| Box::pin(async { Err("Synthetic adoption failure".into()) })),
                    Rc::new(HoldFailureSettlement {
                        ledger: ChatCommandSettlement::new(fixture.commands.clone()),
                        barrier: RefCell::new(Some((entered, held))),
                    }),
                )
                .await;
                let receipt = pending_receipt(&fixture);
                timeout(WAIT, waiting).await.unwrap().unwrap();
                let record = fixture.commands.get_turn_record(CHAT, TURN).await.unwrap();
                assert_eq!(record.status, CommandLedgerStatus::Failed);
                assert!(matches!(
                    record.turn_result(),
                    Some(CommandTurnResult::Unavailable {
                        reason: UnavailableTurnResultReason::NoFinalResponse
                    })
                ));
                assert!(record.public_terminal_at().is_none());
                assert!(fixture.store.existing_current_view(CHAT).unwrap().is_none());
                if stop {
                    fixture.coordinator.stop_active_turn(CHAT).await.unwrap();
                } else {
                    fixture
                        .coordinator
                        .interrupt_active_turn(CHAT)
                        .await
                        .unwrap();
                }
                fixture.wiring.wait_for_idle().await.unwrap();
                let record = receipt.await;
                assert_eq!(record.status, CommandLedgerStatus::Finished);
                assert_eq!(
                    record.interruption_reason(),
                    Some(&InterruptionReason::UserStop)
                );
                assert!(record.public_terminal_at().is_some());

                let successor = fixture
                    .coordinator
                    .reserve_direct_turn(
                        CHAT,
                        &TurnIdentity {
                            turn_id: Some("successor-turn".into()),
                            client_request_id: Some("successor-request".into()),
                        },
                    )
                    .unwrap();
                release.send(()).unwrap();
                fixture.coordinator.wait_for_dispatches().await.unwrap();
                fixture.wiring.wait_for_idle().await.unwrap();
                assert!(fixture.coordinator.owns_execution(CHAT));
                assert!(!successor.execution_admission.signal().is_cancelled());
                assert!(fixture.store.existing_current_view(CHAT).unwrap().is_none());
                assert!(
                    fixture
                        .events
                        .borrow()
                        .iter()
                        .all(|event| !matches!(event, ServerWsMessage::AgentRunFailed(_)))
                );
                fixture
                    .coordinator
                    .release_direct_turn(&successor)
                    .await
                    .unwrap();
                fixture.wiring.wait_for_idle().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn captures_only_the_committed_final_response_before_terminal_settlement() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture.initialize_empty_view();
            fixture.accept_run().await;
            fixture.agents.events().track_turn(CHAT, &turn()).unwrap();
            let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();

            commit_terminal(
                &producer,
                RunOutcome::Finished,
                Some("Uncommitted response"),
            );
            assert!(fixture.store.current_rows(CHAT).unwrap().is_empty());
            let record = fixture.commands.get_turn_record(CHAT, TURN).await.unwrap();
            assert!(record.turn_result().is_none());
            assert!(record.public_terminal_at().is_none());
            let receipt = pending_receipt(&fixture);

            fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
            commit_terminal(&producer, RunOutcome::Finished, Some(RESPONSE));
            fixture.ledger.drain_commit_notifications().await;
            fixture.wiring.wait_for_idle().await.unwrap();

            let record = receipt.await;
            assert!(matches!(
                record.turn_result(),
                Some(CommandTurnResult::Available { text, .. }) if text == RESPONSE
            ));
            assert_eq!(record.status, CommandLedgerStatus::Finished);
            assert!(record.public_terminal_at().is_some());
        })
        .await;
}

#[tokio::test]
async fn fences_queued_finished_and_failed_terminal_publication_after_newer_input_acceptance() {
    LocalSet::new()
        .run_until(async {
            for outcome in [RunOutcome::Finished, RunOutcome::Failed] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                fixture.initialize_empty_view();
                fixture.coordinator.reserve_direct_turn(CHAT, &identity()).unwrap();
                let producer = begin_provider_run(&fixture);
                let release = hold_publication(&fixture);
                commit_terminal(&producer, outcome, None);
                timeout(WAIT, fixture.ledger.capture_after_commit_dispatch(CHAT, || ()))
                    .await
                    .unwrap();
                fixture.coordinator
                    .create_chat_queue_entry(CHAT, "Synthetic newer input".into(), None)
                    .await
                    .unwrap();
                release.send(()).unwrap();
                fixture.ledger.drain_commit_notifications().await;
                fixture.wiring.wait_for_idle().await.unwrap();
                let chat = chat_id(CHAT).unwrap();
                fixture.wiring.queue_failure(
                    chat.clone(),
                    "Synthetic delayed launch failure".into(),
                    turn(),
                    fixture.clock.clone(),
                );
                fixture.wiring.wait_for_idle().await.unwrap();
                assert_eq!(fixture.wiring.deps.metadata.get_run_outcome(&chat), None);
                let events = fixture.events.borrow();
                let last_activity = events.iter().rev().find_map(|event| match event {
                    ServerWsMessage::ChatActivityUpdated(activity) => Some(activity),
                    _ => None,
                }).unwrap();
                assert_eq!(last_activity.chat_id, CHAT);
                assert!(last_activity.activity_status.is_none());
                assert!(fixture.store.current_rows(CHAT).unwrap().iter().any(|row| {
                    matches!(row.data, LedgerRowData::RunEnded { outcome: stored, .. } if stored == outcome)
                }));
            }
        })
        .await;
}

#[derive(Default)]
struct FailedDirectorySave(Cell<usize>);

#[async_trait(?Send)]
impl WorkingDirectorySettlementPort for FailedDirectorySave {
    async fn settle(
        &self,
        chat: &str,
        metadata: &TurnEventMetadata,
        is_current: &dyn Fn() -> bool,
    ) -> ExecutorResult<WorkingDirectorySettlement> {
        assert_eq!(chat, CHAT);
        assert_eq!(metadata.turn_id.as_deref(), Some(TURN));
        assert!(is_current());
        self.0.set(self.0.get() + 1);
        Ok(WorkingDirectorySettlement::Failed {
            message: "Synthetic cwd settlement failure".into(),
        })
    }
}

#[tokio::test]
async fn preserves_a_successful_ledger_terminal_when_working_directory_settlement_fails() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let settlement = Rc::new(FailedDirectorySave::default());
            let fixture = Fixture::build(
                workspace.path(),
                |_, _| FixturePorts {
                    working_directory_settlement: Some(settlement.clone()),
                    ..Default::default()
                },
                |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
            )
            .await;
            fixture.initialize_empty_view();
            fixture.accept_run().await;
            fixture
                .coordinator
                .reserve_direct_turn(CHAT, &identity())
                .unwrap();
            let producer = begin_provider_run(&fixture);
            commit_terminal(&producer, RunOutcome::Finished, None);
            fixture.ledger.drain_commit_notifications().await;
            fixture.wiring.wait_for_idle().await.unwrap();

            assert_eq!(settlement.0.get(), 1);
            assert!(
                matches!(fixture.store.current_rows(CHAT).unwrap().as_slice(), [row]
            if matches!(row.data, LedgerRowData::RunEnded { outcome: RunOutcome::Finished, .. }))
            );
            assert_eq!(
                fixture
                    .wiring
                    .deps
                    .metadata
                    .get_run_outcome(&chat_id(CHAT).unwrap()),
                Some(ChatRunOutcome::Finished)
            );
            let events = fixture.events.borrow();
            assert!(events.iter().any(
                |event| matches!(event, ServerWsMessage::AgentRunFailed(failure)
            if failure.error == "Synthetic cwd settlement failure")
            ));
            assert!(events.iter().all(|event| !matches!(
                event,
                ServerWsMessage::AgentRunFinished(_)
                    | ServerWsMessage::ChatActivityUpdated(
                        garcon_contract::ws_events::ChatActivityUpdatedMessage {
                            activity_status: Some(ChatActivityStatus::Error),
                            ..
                        }
                    )
            )));
            assert_eq!(
                events.iter().rev().find_map(|event| match event {
                    ServerWsMessage::ChatActivityUpdated(activity) =>
                        Some(activity.activity_status),
                    _ => None,
                }),
                Some(Some(ChatActivityStatus::Complete))
            );
        })
        .await;
}
