use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::chat_types::ChatProcessingPhase;
use garcon_execution::turn_terminal_settlement::WorkingDirectorySettlementPort;
use tokio::{task::LocalSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);

struct HeldSettlement(Cell<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>);

#[async_trait(?Send)]
impl WorkingDirectorySettlementPort for HeldSettlement {
    async fn settle(
        &self,
        chat: &str,
        turn: &TurnEventMetadata,
        is_current: &dyn Fn() -> bool,
    ) -> ExecutorResult<WorkingDirectorySettlement> {
        assert_eq!(chat, CHAT);
        assert_eq!(turn.turn_id.as_deref(), Some(TURN));
        assert!(is_current());
        let (entered, held) = self.0.take().expect("one settlement of the rejected turn");
        entered.send(()).unwrap();
        held.await?;
        Ok(WorkingDirectorySettlement::Settled)
    }
}

fn commit_refusal(fixture: &Fixture) {
    fixture
        .agents
        .events()
        .track_turn(
            CHAT,
            &TurnEventMetadata {
                turn_id: Some(TURN.into()),
                ..Default::default()
            },
        )
        .unwrap();
    let _producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
    let run = fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
    fixture.ledger.fail_run(CHAT, &run, None).unwrap();
}

#[tokio::test]
async fn compensation_during_terminal_settlement_publishes_deletion_before_idle_and_failure() {
    LocalSet::new()
        .run_until(async {
            timeout(WAIT, async {
                let workspace = tempfile::tempdir().unwrap();
                let (entered, settling) = oneshot::channel();
                let (release, held) = oneshot::channel();
                let fixture = Fixture::build(
                    workspace.path(),
                    |_, _| FixturePorts {
                        working_directory_settlement: Some(Rc::new(HeldSettlement(Cell::new(
                            Some((entered, held)),
                        )))),
                        ..Default::default()
                    },
                    |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
                )
                .await;
                fixture.initialize_empty_view().await;
                let _reservation = fixture
                    .coordinator
                    .reserve_direct_turn(
                        CHAT,
                        &TurnIdentity {
                            turn_id: Some(TURN.into()),
                            client_request_id: None,
                        },
                    )
                    .unwrap();
                fixture.wiring.wait_for_idle().await.unwrap();
                fixture.events.borrow_mut().clear();

                commit_refusal(&fixture);
                settling.await.unwrap();
                assert!(fixture.wiring.queue.capture_fanout(CHAT).is_none());
                assert!(fixture.wiring.deps.registry.has_chat(CHAT));
                assert!(fixture.events.borrow().iter().any(|event| matches!(
                    event, ServerWsMessage::ChatMessages(rows) if rows.turn_id.as_deref() == Some(TURN)
                )));
                fixture
                    .wiring
                    .remove_failed_start(chat_id(CHAT).unwrap())
                    .await
                    .unwrap();
                assert!(!fixture.wiring.deps.registry.has_chat(CHAT));
                let cursor = fixture.events.borrow().len();

                release.send(()).unwrap();
                fixture.ledger.drain_commit_notifications().await;
                fixture.wiring.wait_for_idle().await.unwrap();
                let events = fixture.events.borrow();
                assert!(matches!(
                    &events[cursor..],
                    [
                        ServerWsMessage::ChatSessionDeleted(deleted),
                        ServerWsMessage::ChatProcessingUpdated(idle),
                        ServerWsMessage::AgentRunFailed(failed),
                    ] if deleted.chat_id == CHAT && idle.chat_id == CHAT && idle.phase.is_none()
                        && failed.chat_id == CHAT && failed.turn_id.as_deref() == Some(TURN)
                ), "{events:?}");
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn compensation_during_settlement_leaves_the_replacement_reservation_to_publish() {
    LocalSet::new()
        .run_until(async {
            timeout(WAIT, async {
                let workspace = tempfile::tempdir().unwrap();
                let (entered, settling) = oneshot::channel();
                let (release, held) = oneshot::channel();
                let fixture = Fixture::build(
                    workspace.path(),
                    |_, _| FixturePorts {
                        track_registry: true,
                        working_directory_settlement: Some(Rc::new(HeldSettlement(Cell::new(
                            Some((entered, held)),
                        )))),
                        ..Default::default()
                    },
                    |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
                )
                .await;
                fixture.initialize_empty_view().await;
                let _committed = fixture
                    .coordinator
                    .subscribe_run_ended_committed(fixture.ledger.as_ref());
                let reserve = |turn: &str| {
                    fixture
                        .coordinator
                        .reserve_direct_turn(
                            CHAT,
                            &TurnIdentity {
                                turn_id: Some(turn.into()),
                                client_request_id: None,
                            },
                        )
                        .unwrap()
                };
                let original = reserve(TURN);
                fixture.wiring.wait_for_idle().await.unwrap();

                commit_refusal(&fixture);
                settling.await.unwrap();
                let chat = chat_id(CHAT).unwrap();
                fixture
                    .wiring
                    .remove_failed_start(chat.clone())
                    .await
                    .unwrap();
                fixture
                    .coordinator
                    .fail_direct_turn(&original)
                    .await
                    .unwrap();
                let registry = &fixture.wiring.deps.registry;
                assert!(!registry.has_chat(CHAT));
                assert!(
                    registry
                        .add_chat(NewChatRegistryEntry::new(
                            chat,
                            "shell".into(),
                            "replacement".into(),
                            "/replacement".into(),
                            garcon_contract::preambles::ChatPreambleSelection {
                                revision: 0,
                                ordered_preamble_ids: vec![],
                            },
                        ))
                        .unwrap()
                );
                // ChatAdded must not supply the Running frame this test is looking for.
                assert_eq!(fixture.wiring.deps.processing.phase(CHAT), None);
                let _replacement = reserve("replacement-turn");
                assert_eq!(
                    fixture.wiring.deps.processing.phase(CHAT),
                    Some(ChatProcessingPhase::Running)
                );
                let cursor = fixture.events.borrow().len();

                release.send(()).unwrap();
                fixture.ledger.drain_commit_notifications().await;
                fixture.wiring.wait_for_idle().await.unwrap();
                let events = fixture.events.borrow();
                let order: Vec<_> = events[cursor..]
                    .iter()
                    .filter_map(|event| match event {
                        ServerWsMessage::ChatSessionDeleted(deleted) if deleted.chat_id == CHAT => {
                            Some("deleted")
                        }
                        ServerWsMessage::ChatProcessingUpdated(update)
                            if update.chat_id == CHAT =>
                        {
                            assert_eq!(update.phase, Some(ChatProcessingPhase::Running));
                            Some("replacement running")
                        }
                        ServerWsMessage::AgentRunFailed(failed)
                            if failed.chat_id == CHAT
                                && failed.turn_id.as_deref() == Some(TURN) =>
                        {
                            Some("compensated terminal")
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    order,
                    ["deleted", "replacement running", "compensated terminal"]
                );
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_compensated_terminal_leaves_same_id_replacement_processing_alone() {
    LocalSet::new()
        .run_until(async {
            timeout(WAIT, async {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                fixture.initialize_empty_view().await;
                let (entered, dispatched) = oneshot::channel();
                let (release, held) = oneshot::channel();
                let gate = Cell::new(Some((entered, held)));
                let _pause = fixture.agents.subscribe_transcript_commits(Rc::new(move |event| {
                    if matches!(event.as_ref(), TranscriptCommitEvent::RunEnded { run_id, .. } if run_id == TURN)
                        && let Some((entered, held)) = gate.take()
                    {
                        entered.send(()).unwrap();
                        return ListenerWork::Pending(Box::pin(async move {
                            held.await?;
                            Ok(())
                        }));
                    }
                    ListenerWork::Synchronous(Ok(()))
                }));

                commit_refusal(&fixture);
                dispatched.await.unwrap();
                let chat = chat_id(CHAT).unwrap();
                fixture.wiring.remove_failed_start(chat.clone()).await.unwrap();
                assert!(!fixture.wiring.deps.registry.has_chat(CHAT));
                fixture.processing.1.replace(vec![CHAT.into()]);
                assert!(fixture.wiring.deps.registry.add_chat(NewChatRegistryEntry::new(
                    chat,
                    "shell".into(),
                    "replacement".into(),
                    "/replacement".into(),
                    garcon_contract::preambles::ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                )).unwrap());
                fixture.wiring.wait_for_idle().await.unwrap();
                assert_eq!(fixture.wiring.deps.processing.phase(CHAT), Some(ChatProcessingPhase::Running));
                fixture.events.borrow_mut().clear();
                let idle = Rc::new(Cell::new(false));
                let _idle = fixture.coordinator.on_chat_idle({
                    let idle = idle.clone();
                    move |chat| {
                        assert_eq!(chat, CHAT);
                        idle.set(true);
                        Ok(())
                    }
                });

                release.send(()).unwrap();
                fixture.ledger.drain_commit_notifications().await;
                fixture.wiring.wait_for_idle().await.unwrap();
                let events = fixture.events.borrow();
                assert!(matches!(
                    events.as_slice(),
                    [ServerWsMessage::AgentRunFailed(failed)]
                        if failed.chat_id == CHAT && failed.turn_id.as_deref() == Some(TURN)
                ), "{events:?}");
                assert!(!idle.get(), "the old turn checked the replacement for idle");
                assert_eq!(fixture.wiring.deps.registry.get_chat(CHAT).unwrap().model, "replacement");
                assert_eq!(fixture.wiring.deps.processing.phase(CHAT), Some(ChatProcessingPhase::Running));
            })
            .await
            .unwrap();
        })
        .await;
}
