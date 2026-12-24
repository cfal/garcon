use garcon_base::panic_containment::test_fault;
use garcon_chats::{
    chat_activity_status::project_chat_activity_status, metadata_store::MetadataOutcomeReader,
};
use garcon_contract::{
    agent_turn_receipt::AgentTurnReceipt,
    chat_activity::{ChatActivityStatus, ChatRunOutcome},
};
use garcon_execution::{
    agent_turn_receipt_projector::{AgentTurnReceiptProjection, project_agent_turn_receipt},
    chat_command_settlement::ChatCommandSettlement,
    types::{AcceptedDirectInput, AcceptedExecutionCommand, ChatExecutionCommands},
};
use garcon_ledger::{
    contracts::{LedgerUserInputDetail, TranscriptViewId, transcript_view_id},
    fault_points,
    producer_lease::ProducerLease,
    service::AppendInput,
    store::StageViewInput,
};
use tokio::{task::LocalSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);

struct ActivityReader(Rc<TranscriptLedgerStore>);

#[async_trait(?Send)]
impl MetadataOutcomeReader for ActivityReader {
    async fn read_run_outcome(
        &self,
        chat_id: &ChatId,
        view_id: &str,
    ) -> ExecutorResult<Option<ChatRunOutcome>> {
        let key = self.0.capture_chat_key(chat_id)?;
        let Some(_pin) = self.0.probe_existing_pinned(&key).await? else {
            return Ok(None);
        };
        self.0
            .last_run_outcome(chat_id, &transcript_view_id(view_id)?)
            .await
    }
}

#[async_trait(?Send)]
impl MetadataOutcomeReader for RecoveredFailure {
    async fn read_run_outcome(
        &self,
        chat_id: &ChatId,
        view_id: &str,
    ) -> ExecutorResult<Option<ChatRunOutcome>> {
        assert_eq!(chat_id.as_str(), CHAT);
        assert_eq!(view_id, "replacement");
        self.read.notify_one();
        Ok(Some(ChatRunOutcome::Failed))
    }
}

#[derive(Default)]
struct RecoveredFailure {
    read: Notify,
}

struct Inputs {
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
}

#[async_trait(?Send)]
impl AcceptedInputTranscriptPort for Inputs {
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
        let view = self
            .store
            .current_view(chat)?
            .ok_or("Missing fixture view")?;
        let composition = self.ledger.append_input_and_compose(
            chat,
            AppendInput {
                view_id: &view.view_id,
                detail: &LedgerUserInputDetail {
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
        Ok(AcceptedInputTranscriptResult {
            inserted: composition.inserted,
        })
    }

    fn admit_queued_input(
        &self,
        _: &str,
        _: UserMessage,
        _: IdentifiedUserInput<'_>,
    ) -> ExecutorResult<AcceptedInputTranscriptResult> {
        panic!("the fixture never dispatches queued work");
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutorResult<()> {
        self.ledger.discard_prepared_input(chat, client_message_id);
        Ok(())
    }
}

async fn open(workspace: &Path) -> Fixture {
    Fixture::open_with(workspace, |store, ledger| FixturePorts {
        input_transcript: Some(Rc::new(Inputs {
            store: store.clone(),
            ledger: ledger.clone(),
        })),
        outcome_reader: Some(Rc::new(ActivityReader(store.clone()))),
        ..FixturePorts::default()
    })
    .await
}

async fn initialize(fixture: &Fixture) -> TranscriptViewId {
    fixture.initialize_empty_view().await
}

fn activity(fixture: &Fixture) -> Option<ChatActivityStatus> {
    let chat = chat_id(CHAT).unwrap();
    project_chat_activity_status(
        None,
        false,
        fixture.wiring.deps.metadata.get_run_outcome(&chat),
    )
}

async fn schedule_turn(
    fixture: &Fixture,
    turn: &'static str,
    content: &str,
    late_error: Option<oneshot::Receiver<()>>,
) {
    fixture
        .commands
        .accept(&LedgerAcceptInput {
            command_type: "agent-run".into(),
            chat_id: CHAT.into(),
            client_request_id: turn.into(),
            payload: json!({}).into(),
            turn_id: Some(turn.into()),
            entry_id: None,
        })
        .await
        .unwrap();
    let ledger = fixture.ledger.clone();
    fixture
        .coordinator
        .schedule_direct_input(AcceptedDirectInput {
            command: AcceptedExecutionCommand {
                key: command_ledger_key("agent-run", CHAT, turn),
                chat_id: garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap(),
                client_request_id: turn.into(),
                turn_id: Some(turn.into()),
                entry_id: None,
            },
            content: content.into(),
            options: RunAgentTurnOptions {
                turn_id: Some(turn.into()),
                client_request_id: Some(turn.into()),
                client_message_id: Some(turn.into()),
                command_type: Some(TurnCommandType::AgentRun),
                ..Default::default()
            },
            settlement: Rc::new(ChatCommandSettlement::new(fixture.commands.clone())),
            preparation: None,
            dispatch: Some(Box::new(move |admission| {
                Box::pin(async move {
                    admission.mark_started().await?;
                    ledger.begin_run(CHAT, Some(turn))?;
                    if let Some(release) = late_error {
                        release.await?;
                        return Err("Synthetic late activity launch rejection".into());
                    }
                    Ok(())
                })
            })),
            user_message_presentation: None,
            admission_deadline: None,
        })
        .await
        .unwrap();
    fixture
        .agents
        .events()
        .track_turn(
            CHAT,
            &TurnEventMetadata {
                turn_id: Some(turn.into()),
                client_request_id: Some(turn.into()),
                command_type: Some(TurnCommandType::AgentRun),
                ..Default::default()
            },
        )
        .unwrap();
}

async fn finish(fixture: &Fixture, producer: &Rc<ProducerLease>, turn: &str) {
    let finished = Rc::new(Notify::new());
    let _subscription = fixture.agents.events().on_finished(Rc::new({
        let finished = finished.clone();
        move |_, _, _, _| {
            finished.notify_one();
            ListenerWork::Synchronous(Ok(()))
        }
    }));
    producer
        .sink()
        .publish(AgentProducerEvent::RunEnded {
            run_id: turn.into(),
            outcome: AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Synthetic answer".into(),
                }),
            },
            working_directory: None,
        })
        .unwrap();
    timeout(WAIT, finished.notified()).await.unwrap();
    let record = fixture.commands.get_turn_record(CHAT, turn).await.unwrap();
    assert!(matches!(
        project_agent_turn_receipt(&record),
        AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Completed(_)
        }
    ));
    assert!(fixture.events.borrow().iter().any(|event| {
        matches!(event, ServerWsMessage::AgentRunFinished(done) if done.turn_id.as_deref() == Some(turn))
    }));
    assert!(!fixture.coordinator.owns_execution(CHAT));
}

async fn fail(fixture: &Fixture, producer: &Rc<ProducerLease>, turn: &str) {
    let failed = Rc::new(Notify::new());
    let _subscription = fixture.agents.events().on_failed(Rc::new({
        let failed = failed.clone();
        move |_, _, _, _| {
            failed.notify_one();
            ListenerWork::Synchronous(Ok(()))
        }
    }));
    producer
        .sink()
        .publish(AgentProducerEvent::RunEnded {
            run_id: turn.into(),
            outcome: AgentRunOutcome::Failed {
                error: Some(garcon_interface::producer::AgentRunFailureDetail {
                    code: "INTERNAL_ERROR".into(),
                    message: Some("Synthetic failure during recovery".into()),
                }),
            },
            working_directory: None,
        })
        .unwrap();
    timeout(WAIT, failed.notified()).await.unwrap();
    let record = fixture.commands.get_turn_record(CHAT, turn).await.unwrap();
    assert!(matches!(
        project_agent_turn_receipt(&record),
        AgentTurnReceiptProjection::Found {
            receipt: AgentTurnReceipt::Failed(_)
        }
    ));
    assert!(!fixture.coordinator.owns_execution(CHAT));
}

async fn complete_seed_turn(fixture: &Fixture) -> TranscriptViewId {
    let view = initialize(fixture).await;
    let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
    schedule_turn(fixture, "seed", "Synthetic initial turn", None).await;
    finish(fixture, &producer, "seed").await;
    view
}

#[tokio::test]
async fn a_delayed_launch_rejection_cannot_restore_status_after_completed_run_queue_acceptance() {
    LocalSet::new().run_until(async {
        let workspace = tempfile::tempdir().unwrap();
        let fixture = open(workspace.path()).await;
        initialize(&fixture).await;
        let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
        let (reject, release) = oneshot::channel();
        schedule_turn(&fixture, TURN, "Synthetic delayed activity launch", Some(release)).await;
        fixture.coordinator.create_chat_queue_entry(CHAT, "Synthetic retained queue tail".into(), None).await.unwrap();
        fixture.coordinator.pause_chat_queue(CHAT).await.unwrap();
        finish(&fixture, &producer, TURN).await;
        assert_eq!(activity(&fixture), Some(ChatActivityStatus::Complete));

        fixture.coordinator.create_chat_queue_entry(CHAT, "Synthetic paused follow-up".into(), None).await.unwrap();
        assert_eq!(activity(&fixture), None);
        reject.send(()).unwrap();
        timeout(WAIT, fixture.coordinator.wait_for_dispatches()).await.unwrap().unwrap();
        timeout(WAIT, fixture.wiring.wait_for_idle()).await.unwrap().unwrap();
        assert!(fixture.events.borrow().iter().any(|event| {
            matches!(event, ServerWsMessage::AgentRunFailed(failed)
                if failed.turn_id.as_deref() == Some(TURN) && failed.error.contains("Synthetic late activity launch rejection"))
        }));
        assert_eq!(activity(&fixture), None);
        let control = fixture.coordinator.read_chat_execution_control(CHAT).await.unwrap();
        assert!(control.pause.is_some());
        assert_eq!(
            control.entries.iter().map(|entry| entry.content.as_str()).collect::<Vec<_>>(),
            ["Synthetic retained queue tail", "Synthetic paused follow-up"]
        );
    }).await;
}

#[tokio::test]
async fn optional_worker_contention_at_restart_leaves_transcript_reads_and_execution_available() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = open(workspace.path()).await;
            let view = complete_seed_turn(&fixture).await;
            fixture.pin.take();
            fixture.ledger.drain_managed_for_shutdown().await.unwrap();
            drop(fixture);
            let fixture = open(workspace.path()).await;
            let mut attempted = test_fault::fail(
                fault_points::ACTIVITY_READ,
                &fixture.store.ledger_directory_for_test(CHAT),
            );
            timeout(WAIT, fixture.wiring.deps.metadata.repair())
                .await
                .unwrap();
            timeout(WAIT, attempted.entered()).await.unwrap();
            assert_eq!(activity(&fixture), None);
            fixture
                .pin
                .replace(Some(fixture.store.pin_chat_for_test(CHAT).await.unwrap()));
            assert!(
                !fixture
                    .store
                    .page(CHAT, &view, 10, None)
                    .unwrap()
                    .rows
                    .is_empty()
            );
            let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
            schedule_turn(&fixture, TURN, "Synthetic after contention", None).await;
            finish(&fixture, &producer, TURN).await;
            assert_eq!(activity(&fixture), Some(ChatActivityStatus::Complete));
        })
        .await;
}

#[tokio::test]
async fn held_replacement_recovery_cannot_block_terminal_settlement_or_successor_admission() {
    LocalSet::new()
        .run_until(async {
            for failed in [false, true] {
                settle_turn_during_replacement_recovery(failed).await;
            }
        })
        .await;
}

async fn settle_turn_during_replacement_recovery(failed: bool) {
    let workspace = tempfile::tempdir().unwrap();
    let fixture = open(workspace.path()).await;
    let view = complete_seed_turn(&fixture).await;
    fixture.pin.take();
    fixture.ledger.close_producer(CHAT).unwrap();
    let mut staged = fixture
        .store
        .stage_view_for_test(
            CHAT,
            StageViewInput {
                view_id: transcript_view_id("replacement").unwrap(),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .await
        .unwrap();
    let mut held = test_fault::hold(
        fault_points::ACTIVITY_READ_JOINED,
        &fixture.store.ledger_directory_for_test(CHAT),
    );
    let replaced = fixture
        .ledger
        .replace_managed_current_view(
            &mut staged,
            &fixture.store.pin_chat_for_test(CHAT).await.unwrap(),
        )
        .unwrap();
    assert_ne!(replaced.view_id, view);
    timeout(WAIT, held.entered()).await.unwrap();
    let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();

    let turn = "after-reload";
    schedule_turn(&fixture, turn, "Synthetic after reload", None).await;
    let expected = if failed {
        fail(&fixture, &producer, turn).await;
        ChatActivityStatus::Error
    } else {
        finish(&fixture, &producer, turn).await;
        ChatActivityStatus::Complete
    };
    assert_eq!(activity(&fixture), Some(expected));
    {
        let events = fixture.events.borrow();
        let replacement = events
            .iter()
            .position(|event| {
                matches!(event, ServerWsMessage::ChatTranscriptReplaced(message)
                if message.transcript_view_id == "replacement")
            })
            .unwrap();
        let rows = events
            .iter()
            .position(|event| {
                matches!(event, ServerWsMessage::ChatMessages(message)
                if message.turn_id.as_deref() == Some(turn))
            })
            .unwrap();
        let terminal = events
            .iter()
            .position(|event| match event {
                ServerWsMessage::AgentRunFailed(message) if failed => {
                    message.turn_id.as_deref() == Some(turn)
                }
                ServerWsMessage::AgentRunFinished(message) if !failed => {
                    message.turn_id.as_deref() == Some(turn)
                }
                _ => false,
            })
            .unwrap();
        assert!(replacement < rows && rows < terminal);
    }
    let successor = fixture
        .coordinator
        .reserve_direct_turn(
            &chat_id(CHAT).unwrap(),
            &TurnIdentity {
                turn_id: Some("successor".into()),
                client_request_id: None,
            },
        )
        .unwrap();
    fixture
        .coordinator
        .release_direct_turn(&successor)
        .await
        .unwrap();
    held.release();
    timeout(WAIT, fixture.wiring.wait_for_idle())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(activity(&fixture), Some(expected));
}

#[tokio::test]
async fn queues_recovered_activity_behind_replacement_transcript_fanout() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let outcome = Rc::new(RecoveredFailure::default());
            let (entered, in_fanout) = oneshot::channel();
            let (resume, held) = oneshot::channel::<()>();
            let barrier = RefCell::new(Some((entered, held)));
            let fixture = Fixture::open_with(workspace.path(), |_, _| FixturePorts {
                outcome_reader: Some(outcome.clone()),
                replace_metadata: Some(Rc::new(move |_, _| {
                    let (entered, held) = barrier.take().expect("one replacement");
                    async move {
                        entered.send(()).unwrap();
                        held.await?;
                        Ok(())
                    }.boxed_local()
                })),
                ..Default::default()
            }).await;
            let prior = initialize(&fixture).await;
            fixture.pin.take();
            fixture.ledger.close_producer(CHAT).unwrap();
            let mut staged = fixture.store.stage_view_for_test(CHAT, StageViewInput {
                view_id: transcript_view_id("replacement").unwrap(),
                content_start_ordinal: 1,
                rows: &[],
            }).await.unwrap();
            let replaced = fixture.ledger.replace_managed_current_view(&mut staged, &fixture.store.pin_chat_for_test(CHAT).await.unwrap()).unwrap();
            assert_ne!(replaced.view_id, prior);
            timeout(WAIT, async {
                let (in_fanout, ()) = tokio::join!(in_fanout, outcome.read.notified());
                in_fanout.unwrap();
            }).await.unwrap();
            assert_eq!(activity(&fixture), None);
            assert!(fixture.events.borrow().is_empty());
            resume.send(()).unwrap();
            timeout(WAIT, fixture.wiring.wait_for_idle()).await.unwrap().unwrap();
            assert_eq!(activity(&fixture), Some(ChatActivityStatus::Error));
            let events = fixture.events.borrow();
            assert!(matches!(
                events.first(),
                Some(ServerWsMessage::ChatTranscriptReplaced(message))
                    if message.transcript_view_id == "replacement"
            ));
            assert!(matches!(events.last(), Some(ServerWsMessage::ChatActivityUpdated(message))
                if message.chat_id == CHAT && message.activity_status == Some(ChatActivityStatus::Error)));
        })
        .await;
}
