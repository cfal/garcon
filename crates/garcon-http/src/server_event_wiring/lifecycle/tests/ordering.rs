use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::chat_types::{AssistantMessage, ChatMessage, ChatProcessingPhase};
use garcon_execution::command_ledger::CommandLedgerError;
use garcon_execution::turn_terminal_settlement::WorkingDirectorySettlementPort;
use garcon_execution::types::ChatExecutionCommands;
use garcon_interface::producer::AgentProducedRow;
use garcon_js::optional_nullable::OptionalNullable;
use garcon_ledger::{
    contracts::{TranscriptViewId, transcript_view_id},
    service::TranscriptNoticeInput,
    store::StageViewInput,
};
use tokio::{task::LocalSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);
const AT: &str = "2026-08-12T00:00:00.000Z";
const CWD_FAILURE: &str = "Synthetic working directory failure";

fn append_failure_notice(ledger: &TranscriptLedgerService, view: &TranscriptViewId) {
    ledger
        .append_notice(
            CHAT,
            view,
            TranscriptNoticeInput {
                title: Some("Working directory not saved"),
                content: CWD_FAILURE,
                detail: None,
                at: Some(AT),
            },
        )
        .unwrap();
}

struct FailedDirectorySettlement {
    ledger: Rc<TranscriptLedgerService>,
    view: TranscriptViewId,
    before_notice: Box<dyn Fn()>,
}

#[async_trait(?Send)]
impl WorkingDirectorySettlementPort for FailedDirectorySettlement {
    async fn settle(
        &self,
        chat_id: &str,
        _: &TurnEventMetadata,
        is_current: &dyn Fn() -> bool,
    ) -> ExecutorResult<WorkingDirectorySettlement> {
        assert_eq!(chat_id, CHAT);
        assert!(is_current());
        (self.before_notice)();
        append_failure_notice(&self.ledger, &self.view);
        Ok(WorkingDirectorySettlement::Failed {
            message: CWD_FAILURE.into(),
        })
    }
}

#[tokio::test]
async fn publishes_working_directory_notice_and_idle_phase_before_reporting_failure() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let view = transcript_view_id("cwd-settlement").unwrap();
            let (release, held) = oneshot::channel::<()>();
            let (entered, waiting) = oneshot::channel();
            let barrier = RefCell::new(Some((entered, held)));
            let queue = Rc::new(std::cell::OnceCell::<Rc<crate::server_event_wiring::ChatTaskQueue>>::new());
            let fixture = Fixture::build(
                workspace.path(),
                |_, ledger| FixturePorts {
                    working_directory_settlement: Some(Rc::new(FailedDirectorySettlement {
                        ledger: ledger.clone(),
                        view: view.clone(),
                        before_notice: Box::new({
                            let queue = queue.clone();
                            move || {
                                let (entered, held) = barrier.take().unwrap();
                                drop(queue.get().unwrap().schedule(CHAT, "hold notice fanout", async move {
                                    entered.send(()).unwrap();
                                    held.await?;
                                    Ok(())
                                }));
                            }
                        }),
                    })),
                    ..Default::default()
                },
                |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
            )
            .await;
            assert!(queue.set(fixture.wiring.queue.clone()).is_ok());
            fixture
                .pin
                .replace(Some(fixture.store.pin_chat_for_test(CHAT).await.unwrap()));
            fixture.store.initialize_current_view(CHAT, InitializeViewInput {
                view_id: Some(view),
                content_start_ordinal: 1,
                rows: &[],
            }).unwrap();
            fixture.accept_run().await;
            fixture.coordinator.reserve_direct_turn(CHAT, &TurnIdentity {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
            }).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture.events.borrow_mut().clear();

            let turn = TurnEventMetadata {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
                command_type: Some(TurnCommandType::AgentRun),
                ..Default::default()
            };
            let ListenerWork::Pending(terminal) = fixture.wiring.agent_terminal(
                fixture.coordinator.clone(),
                CHAT,
                Some(&turn),
                Terminal::Finished(0, AgentRunCompletionOutcome::Finished),
                fixture.clock.clone(),
            ) else {
                panic!("terminal settlement must be queued");
            };
            let mut terminal = Box::pin(terminal);
            timeout(WAIT, waiting).await.unwrap().unwrap();
            timeout(WAIT, fixture.ledger.capture_after_commit_dispatch(CHAT, || ()))
                .await
                .unwrap();
            assert!(futures::poll!(&mut terminal).is_pending());
            assert!(fixture.events.borrow().iter().all(|event| !matches!(
                event,
                ServerWsMessage::ChatMessages(_)
                    | ServerWsMessage::ChatProcessingUpdated(_)
                    | ServerWsMessage::AgentRunFailed(_)
                    | ServerWsMessage::AgentRunFinished(_)
            )));
            release.send(()).unwrap();
            timeout(WAIT, terminal).await.unwrap().unwrap();

            let order = fixture.events.borrow().iter().filter_map(|event| match event {
                ServerWsMessage::ChatMessages(rows) => {
                    assert!(matches!(rows.messages.as_slice(), [row]
                        if matches!(&row.message, ChatMessage::Notice(notice) if notice.content == CWD_FAILURE)));
                    Some("notice")
                }
                ServerWsMessage::ChatProcessingUpdated(update) if update.phase.is_none() => Some("idle"),
                ServerWsMessage::AgentRunFailed(failed) => {
                    assert_eq!(failed.error, CWD_FAILURE);
                    Some("failed")
                }
                ServerWsMessage::AgentRunFinished(_) => panic!("settlement failure published success"),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(order, ["notice", "idle", "failed"]);
            let receipt = fixture.commands.get_turn_record(CHAT, TURN).await.unwrap();
            assert_eq!(receipt.status, CommandLedgerStatus::Failed);
            assert_eq!(receipt.error_code().map(String::as_str), Some("PROJECT_PATH_DESTINATION_REJECTED"));
            fixture.wiring.wait_for_idle().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn queues_a_dispatch_failure_behind_a_notice_that_has_not_dispatched_yet() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let view = fixture.initialize_empty_view().await;
            append_failure_notice(&fixture.ledger, &view);
            fixture.wiring.queue_failure(
                chat_id(CHAT).unwrap(),
                "Synthetic queued dispatch failure".into(),
                TurnEventMetadata::default(),
                fixture.clock.clone(),
            );
            timeout(WAIT, fixture.wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap();
            let order = fixture
                .events
                .borrow()
                .iter()
                .filter_map(|event| match event {
                    ServerWsMessage::ChatMessages(_) => Some("notice"),
                    ServerWsMessage::ChatProcessingUpdated(update) if update.phase.is_none() => {
                        Some("idle")
                    }
                    ServerWsMessage::AgentRunFailed(_) => Some("failed"),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(order, ["notice", "idle", "failed"]);
        })
        .await;
}

#[tokio::test]
async fn queued_launch_refusal_enqueues_the_committed_failure_before_drain_cleanup() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::build(
                workspace.path(),
                |_, _| FixturePorts {
                    reject_queue_launch: true,
                    ..Default::default()
                },
                |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
            )
            .await;
            fixture.initialize_empty_view().await;
            let _producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
            let _terminal_commit = fixture.coordinator.subscribe_run_ended_committed(fixture.ledger.as_ref());
            let (entered, dispatched) = oneshot::channel();
            let (release, held) = oneshot::channel::<()>();
            let gate = RefCell::new(Some((entered, held)));
            let _hold_terminal_enqueue = fixture.agents.subscribe_transcript_commits(Rc::new(move |event| {
                if matches!(event.as_ref(), TranscriptCommitEvent::RunEnded { .. }) {
                    let (entered, held) = gate.take().unwrap();
                    entered.send(()).unwrap();
                    ListenerWork::Pending(async move {
                        held.await?;
                        Ok(())
                    }.boxed_local())
                } else {
                    ListenerWork::Synchronous(Ok(()))
                }
            }));
            fixture.coordinator.create_chat_queue_entry(CHAT, "Synthetic queued input".into(), None).await.unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture.events.borrow_mut().clear();

            let mut drain = Box::pin(fixture.coordinator.trigger_drain(CHAT));
            timeout(WAIT, async {
                tokio::select! {
                    biased;
                    result = &mut drain => panic!("drain released before terminal enqueue: {result:?}"),
                    result = dispatched => result.unwrap(),
                }
            }).await.unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            assert!(!fixture.events.borrow().iter().any(|event| matches!(event, ServerWsMessage::ChatProcessingUpdated(_))));
            assert!(matches!(fixture.events.borrow().last(), Some(ServerWsMessage::ChatActivityUpdated(activity))
                if activity.activity_status == Some(garcon_contract::chat_activity::ChatActivityStatus::Working)));

            release.send(()).unwrap();
            timeout(WAIT, drain).await.unwrap().unwrap();
            fixture.ledger.drain_commit_notifications().await;
            fixture.wiring.wait_for_idle().await.unwrap();
            let order = fixture.events.borrow().iter().filter_map(|event| match event {
                ServerWsMessage::ChatMessages(_) => Some("rows"),
                ServerWsMessage::ChatProcessingUpdated(update) if update.phase.is_none() => Some("idle"),
                ServerWsMessage::AgentRunFailed(_) => Some("failed"),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(order, ["rows", "rows", "idle", "failed", "idle"]);
        })
        .await;
}

#[tokio::test]
async fn queues_a_settlement_failure_behind_a_notice_that_has_not_dispatched_yet() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let view = fixture.initialize_empty_view().await;
            let chat = chat_id(CHAT).unwrap();
            append_failure_notice(&fixture.ledger, &view);
            fixture.wiring.schedule_processing(&chat);
            timeout(
                WAIT,
                fixture.wiring.defer_settlement_failure(
                    chat,
                    CWD_FAILURE.into(),
                    ErrorCode::PROJECT_PATH_DESTINATION_REJECTED.as_str().into(),
                    None,
                    None,
                    fixture.clock.clone(),
                ),
            )
            .await
            .unwrap();
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatMessages(_),
                ServerWsMessage::ChatProcessingUpdated(idle),
                ServerWsMessage::ChatActivityUpdated(_),
                ServerWsMessage::AgentRunFailed(failed),
            ] if idle.phase.is_none() && failed.error == CWD_FAILURE));
        })
        .await;
}

#[tokio::test]
async fn stop_outcome_precedes_the_terminal_but_its_final_phase_waits_for_terminal_enqueue() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open_with_ledger_interrupts(workspace.path()).await;
            fixture.initialize_empty_view().await;
            fixture.accept_run().await;
            let initial_turn = TurnIdentity {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
            };
            let reservation = fixture
                .coordinator
                .reserve_direct_turn(CHAT, &initial_turn)
                .unwrap();
            fixture
                .agents
                .events()
                .track_turn(
                    CHAT,
                    &TurnEventMetadata {
                        turn_id: Some(TURN.into()),
                        client_request_id: Some(REQUEST.into()),
                        command_type: Some(TurnCommandType::AgentRun),
                        ..Default::default()
                    },
                )
                .unwrap();
            let _producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
            fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
            fixture
                .coordinator
                .complete_direct_turn(&reservation)
                .await
                .unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture.events.borrow_mut().clear();

            let (enter, entered) = oneshot::channel();
            let (release, held) = oneshot::channel::<()>();
            let barrier = RefCell::new(Some((enter, held)));
            let _subscription =
                fixture
                    .agents
                    .subscribe_transcript_commits(Rc::new(move |event| {
                        if !matches!(event.as_ref(), TranscriptCommitEvent::RunEnded { .. }) {
                            return ListenerWork::Synchronous(Ok(()));
                        }
                        let (enter, held) = barrier.take().unwrap();
                        enter.send(()).unwrap();
                        ListenerWork::Pending(
                            async move {
                                held.await?;
                                Ok(())
                            }
                            .boxed_local(),
                        )
                    }));
            let stopping = tokio::task::spawn_local({
                let coordinator = fixture.coordinator.clone();
                async move { coordinator.stop_active_turn(CHAT).await.unwrap().outcome }
            });
            let order = || {
                fixture
                    .events
                    .borrow()
                    .iter()
                    .filter_map(|event| match event {
                        ServerWsMessage::ChatMessages(_) => Some("rows"),
                        ServerWsMessage::ChatSessionStopped(_) => Some("stop"),
                        ServerWsMessage::ChatProcessingUpdated(_) => Some("phase"),
                        ServerWsMessage::AgentRunFinished(_) => Some("end"),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            timeout(WAIT, entered).await.unwrap().unwrap();
            timeout(WAIT, fixture.wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(order(), ["rows", "stop", "phase"]);
            assert!(!stopping.is_finished());
            fixture.coordinator.check_chat_idle(CHAT).await.unwrap();

            // Stop waits for the terminal to enqueue. Hold that task, which owns
            // its projection, behind the fanout barrier until Stop finalizes.
            let (release_browser, hold_browser) = oneshot::channel::<()>();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(CHAT, "hold terminal fanout", async {
                        hold_browser.await?;
                        Ok(())
                    }),
            );
            release.send(()).unwrap();
            assert_eq!(
                timeout(WAIT, stopping).await.unwrap().unwrap(),
                ChatStopOutcome::InterruptRequested
            );
            assert_eq!(order(), ["rows", "stop", "phase"]);
            release_browser.send(()).unwrap();
            timeout(WAIT, fixture.wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                timeout(WAIT, fixture.coordinator.stop_active_turn(CHAT))
                    .await
                    .unwrap()
                    .unwrap()
                    .outcome,
                ChatStopOutcome::AlreadyIdle
            );
            timeout(WAIT, fixture.wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                order(),
                [
                    "rows", "stop", "phase", "phase", "end", "phase", "phase", "phase", "stop",
                    "phase"
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn interrupted_terminal_keeps_its_phase_when_a_successor_activates_before_fanout() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture.initialize_empty_view().await;
            fixture.agents.events().track_turn(CHAT, &TurnEventMetadata {
                turn_id: Some(TURN.into()),
                ..Default::default()
            }).unwrap();
            let (release, held) = oneshot::channel::<()>();
            drop(fixture.wiring.queue.schedule(CHAT, "hold interrupted terminal", async {
                held.await?;
                Ok(())
            }));
            let (enqueued, terminal_enqueued) = oneshot::channel();
            let publishing = tokio::task::spawn_local({
                let agents = fixture.agents.clone();
                async move {
                    let mut publication = Box::pin(agents.events().publish_run_ended(
                        CHAT,
                        TURN,
                        garcon_execution::event_bus::CommittedRunOutcome::Completed(
                            AgentRunCompletionOutcome::Interrupted,
                        ),
                        None,
                    ));
                    assert!(publication.as_mut().now_or_never().is_none());
                    enqueued.send(()).unwrap();
                    publication.await;
                }
            });
            timeout(WAIT, terminal_enqueued).await.unwrap().unwrap();
            fixture.processing.1.replace(vec![CHAT.into()]);
            release.send(()).unwrap();
            timeout(WAIT, publishing).await.unwrap().unwrap();

            let events = fixture.events.borrow();
            let phase = events.iter().position(|event| {
                matches!(event, ServerWsMessage::ChatProcessingUpdated(update) if update.phase.is_none())
            }).unwrap();
            let terminal = events.iter().position(|event| {
                matches!(event, ServerWsMessage::AgentRunFinished(_))
            }).unwrap();
            assert!(phase < terminal);
        })
        .await;
}

#[tokio::test]
async fn provider_interruption_retires_running_before_publishing() {
    assert_interrupted_terminal_clears_processing(false).await;
}

#[tokio::test]
async fn terminal_during_stop_retires_stopping_before_abort_returns() {
    assert_interrupted_terminal_clears_processing(true).await;
}

async fn assert_interrupted_terminal_clears_processing(stop_requested: bool) {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let (release_abort, abort_return) = oneshot::channel();
            let fixture = Fixture::build(
                workspace.path(),
                |_, _| FixturePorts {
                    abort_commits_terminal: stop_requested,
                    abort_return: Some(abort_return),
                    ..Default::default()
                },
                |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
            )
            .await;
            fixture.initialize_empty_view().await;
            fixture
                .coordinator
                .reserve_direct_turn(
                    CHAT,
                    &TurnIdentity {
                        turn_id: Some(TURN.into()),
                        client_request_id: None,
                    },
                )
                .unwrap();
            let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
            fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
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
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture.events.borrow_mut().clear();
            let initial_phase = Rc::new(Cell::new(None));
            let _observed = fixture.agents.subscribe_transcript_commits(Rc::new({
                let initial_phase = initial_phase.clone();
                let wiring = Rc::downgrade(&fixture.wiring);
                move |event| {
                    if matches!(event.as_ref(), TranscriptCommitEvent::RunEnded { .. }) {
                        initial_phase.set(wiring.upgrade().unwrap().deps.processing.phase(CHAT));
                    }
                    ListenerWork::Synchronous(Ok(()))
                }
            }));
            let (done, finished) = oneshot::channel();
            let done = RefCell::new(Some(done));
            let _terminal =
                fixture
                    .agents
                    .events()
                    .on_finished(Rc::new(move |_, _, _, outcome| {
                        assert_eq!(outcome, AgentRunCompletionOutcome::Interrupted);
                        done.take().unwrap().send(()).unwrap();
                        ListenerWork::Synchronous(Ok(()))
                    }));
            let stopping = if stop_requested {
                let coordinator = fixture.coordinator.clone();
                Some(tokio::task::spawn_local(async move {
                    coordinator.stop_active_turn(CHAT).await.unwrap().outcome
                }))
            } else {
                producer
                    .sink()
                    .publish(AgentProducerEvent::RunEnded {
                        run_id: TURN.into(),
                        working_directory: None,
                        outcome: AgentRunOutcome::Interrupted,
                    })
                    .unwrap();
                None
            };
            timeout(WAIT, finished).await.unwrap().unwrap();
            assert_eq!(
                initial_phase.get(),
                Some(if stop_requested {
                    ChatProcessingPhase::Stopping
                } else {
                    ChatProcessingPhase::Running
                })
            );
            assert_eq!(fixture.wiring.deps.processing.phase(CHAT), None);
            assert!(matches!(
                fixture.events.borrow().last(),
                Some(ServerWsMessage::AgentRunFinished(_))
            ));
            assert!(
                matches!(fixture.events.borrow().iter().rev().find(|event| matches!(
                    event, ServerWsMessage::ChatProcessingUpdated(_)
                )), Some(ServerWsMessage::ChatProcessingUpdated(update)) if update.phase.is_none())
            );
            if let Some(stopping) = stopping {
                assert!(!stopping.is_finished());
                release_abort.send(()).unwrap();
                assert_eq!(
                    timeout(WAIT, stopping).await.unwrap().unwrap(),
                    ChatStopOutcome::InterruptRequested
                );
            }
            fixture.wiring.wait_for_idle().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn terminal_processing_includes_a_control_turn_waiting_for_retirement() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open_with_coordinator_reservations(workspace.path()).await;
            let identity = TurnIdentity {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
            };
            fixture
                .coordinator
                .reserve_direct_turn(CHAT, &identity)
                .unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture.events.borrow_mut().clear();

            let settled = Rc::new(tokio::sync::Notify::new());
            let _subscription = fixture.coordinator.on_turn_settled({
                let settled = settled.clone();
                move |chat, turn| {
                    if chat == CHAT && turn.turn_id.as_deref() == Some(TURN) {
                        settled.notify_one();
                    }
                    Ok(())
                }
            });
            let successor = tokio::task::spawn_local({
                let coordinator = fixture.coordinator.clone();
                async move {
                    settled.notified().await;
                    coordinator
                        .reserve_direct_turn(
                            CHAT,
                            &TurnIdentity {
                                turn_id: Some("control".into()),
                                client_request_id: None,
                            },
                        )
                        .unwrap()
                }
            });
            let turn = TurnEventMetadata {
                turn_id: identity.turn_id,
                client_request_id: identity.client_request_id,
                ..Default::default()
            };
            let ListenerWork::Pending(terminal) = fixture.wiring.agent_terminal(
                fixture.coordinator.clone(),
                CHAT,
                Some(&turn),
                Terminal::Finished(0, AgentRunCompletionOutcome::Finished),
                fixture.clock.clone(),
            ) else {
                panic!("terminal settlement must be queued");
            };
            timeout(WAIT, terminal).await.unwrap().unwrap();
            let successor = timeout(WAIT, successor).await.unwrap().unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();

            let order: Vec<_> = fixture
                .events
                .borrow()
                .iter()
                .filter_map(|event| match event {
                    ServerWsMessage::ChatProcessingUpdated(event) => {
                        Some(("processing", event.phase))
                    }
                    ServerWsMessage::AgentRunFinished(_) => Some(("finished", None)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                order,
                [
                    ("processing", Some(ChatProcessingPhase::Running)),
                    ("finished", None)
                ]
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
async fn terminal_projects_idle_before_a_successor_arrives_from_io() {
    use std::{io::Write, pin::pin};
    use tokio::{io::AsyncReadExt, net::TcpListener};

    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open_with_coordinator_reservations(workspace.path()).await;
            let identity = TurnIdentity {
                turn_id: Some(TURN.into()),
                client_request_id: None,
            };
            fixture
                .coordinator
                .reserve_direct_turn(CHAT, &identity)
                .unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture.events.borrow_mut().clear();

            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let peer =
                RefCell::new(std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap());
            let (mut socket, _) = listener.accept().await.unwrap();
            let (armed, waiting) = oneshot::channel();
            let successor = tokio::task::spawn_local({
                let coordinator = fixture.coordinator.clone();
                async move {
                    let mut byte = [0];
                    let mut read = pin!(socket.read_exact(&mut byte));
                    assert!(futures::poll!(&mut read).is_pending());
                    armed.send(()).unwrap();
                    read.await.unwrap();
                    coordinator
                        .reserve_direct_turn(
                            CHAT,
                            &TurnIdentity {
                                turn_id: Some("later-io-turn".into()),
                                client_request_id: None,
                            },
                        )
                        .unwrap()
                }
            });
            waiting.await.unwrap();
            let _retired = fixture.coordinator.on_turn_settled(move |_, turn| {
                if turn.turn_id.as_deref() == Some(TURN) {
                    peer.borrow_mut().write_all(b"x")?;
                }
                Ok(())
            });
            let turn = TurnEventMetadata {
                turn_id: identity.turn_id,
                ..Default::default()
            };
            let ListenerWork::Pending(terminal) = fixture.wiring.agent_terminal(
                fixture.coordinator.clone(),
                CHAT,
                Some(&turn),
                Terminal::Finished(0, AgentRunCompletionOutcome::Finished),
                fixture.clock.clone(),
            ) else {
                panic!("terminal settlement must be queued")
            };
            timeout(WAIT, terminal).await.unwrap().unwrap();
            let successor = timeout(WAIT, successor).await.unwrap().unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();

            let order: Vec<_> = fixture
                .events
                .borrow()
                .iter()
                .filter_map(|event| match event {
                    ServerWsMessage::ChatProcessingUpdated(event) if event.phase.is_none() => {
                        Some("idle")
                    }
                    ServerWsMessage::ChatProcessingUpdated(_) => Some("running"),
                    ServerWsMessage::AgentRunFinished(_) => Some("finished"),
                    _ => None,
                })
                .collect();
            assert_eq!(order, ["idle", "finished", "running"]);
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
async fn queues_processing_and_stop_after_the_committed_prefix_but_before_later_rows() {
    LocalSet::new()
        .run_until(async {
            for stop in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                let chat = chat_id(CHAT).unwrap();
                let view = fixture.initialize_empty_view().await;
                let append = |client_message_id| {
                    fixture
                        .ledger
                        .append_chat_row(
                            CHAT,
                            AppendChatRowInput {
                                view_id: &view,
                                client_message_id,
                                presentation: &CliPresentation::Info,
                                format: CliRowFormat::Plain,
                                disclosure: CliBodyDisclosure::Expanded,
                                title: None,
                                content: "Synthetic row",
                            },
                        )
                        .unwrap();
                };
                append("prior-row");
                if stop {
                    fixture.wiring.session_stopped(
                        chat.clone(),
                        ChatStopOutcome::AlreadyIdle,
                        ChatStopIntent::Stop,
                        None,
                    );
                } else {
                    fixture.processing.1.replace(vec![CHAT.into()]);
                    fixture.wiring.schedule_processing(&chat);
                    fixture.processing.1.borrow_mut().clear();
                }
                append("later-row");
                assert!(fixture.events.borrow().is_empty());

                timeout(WAIT, fixture.wiring.wait_for_idle())
                    .await
                    .unwrap()
                    .unwrap();
                let mut order = Vec::new();
                for event in fixture.events.borrow().iter() {
                    match event {
                        ServerWsMessage::ChatMessages(row) => order.push(match row.first_ordinal {
                            1 => "prior-row",
                            2 => "later-row",
                            ordinal => panic!("Unexpected row ordinal {ordinal}"),
                        }),
                        ServerWsMessage::ChatProcessingUpdated(event) => {
                            assert_eq!(
                                event.phase,
                                (!stop).then_some(ChatProcessingPhase::Running)
                            );
                            order.push("processing");
                        }
                        ServerWsMessage::ChatSessionStopped(_) => order.push("stop"),
                        _ => {}
                    }
                }
                let expected = if stop {
                    &["prior-row", "processing", "stop", "later-row"][..]
                } else {
                    &["prior-row", "processing", "later-row"][..]
                };
                assert_eq!(order, expected);
            }
        })
        .await;
}

#[tokio::test]
async fn republishes_the_processing_phase_of_running_chats_whose_executor_starts_reconnecting() {
    const REMOTE_CHAT: &str = "1000000000000002";
    const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let reconnecting = Rc::new(Cell::new(false));
            let fixture = Fixture::open_with(workspace.path(), |_, _| FixturePorts {
                reconnecting_chat: Some((REMOTE_CHAT, reconnecting.clone())),
                ..Default::default()
            })
            .await;
            let remote = chat_id(REMOTE_CHAT).unwrap();
            let mut chat = NewChatRegistryEntry::new(
                remote.clone(),
                "shell".into(),
                "fixture-model".into(),
                "/fixture".into(),
                garcon_contract::preambles::ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            );
            chat.entry.executor_id = OptionalNullable::some(REMOTE.into());
            fixture.wiring.deps.registry.add_chat(chat).unwrap();
            fixture.wiring.wait_for_idle().await.unwrap();
            fixture.events.borrow_mut().clear();
            fixture.processing.1.replace(vec![CHAT.into(), REMOTE_CHAT.into()]);
            assert_eq!(fixture.wiring.deps.processing.phase(CHAT), Some(ChatProcessingPhase::Running));

            let (release, hold) = oneshot::channel::<()>();
            drop(fixture.wiring.queue.schedule(&remote, "hold remote chat fanout", async {
                hold.await?;
                Ok(())
            }));
            reconnecting.set(true);
            fixture.wiring.executor_processing_invalidated(REMOTE);
            reconnecting.set(false);
            let mut idle = Box::pin(fixture.wiring.wait_for_idle());
            assert!(futures::poll!(&mut idle).is_pending());
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            timeout(WAIT, idle).await.unwrap().unwrap();
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatProcessingUpdated(event),
                ServerWsMessage::ChatActivityUpdated(activity),
            ] if event.chat_id == REMOTE_CHAT && event.phase == Some(ChatProcessingPhase::Reconnecting)
                && activity.chat_id == REMOTE_CHAT));
        })
        .await;
}

#[tokio::test]
async fn broadcasts_a_view_replacement_before_rows_from_the_replacement_producer() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let (enter, entered) = oneshot::channel();
            let (release, hold) = oneshot::channel::<()>();
            let barrier = RefCell::new(Some((enter, hold)));
            let fixture = Fixture::open_with(workspace.path(), |_, _| FixturePorts {
                replace_metadata: Some(Rc::new(move |chat, view| {
                    let (enter, hold) = barrier.take().expect("one replacement");
                    async move {
                        assert_eq!(chat.as_str(), CHAT);
                        assert_eq!(view, "replacement");
                        enter.send(()).unwrap();
                        hold.await?;
                        Ok(())
                    }
                    .boxed_local()
                })),
                ..Default::default()
            })
            .await;
            fixture
                .pin
                .replace(Some(fixture.store.pin_chat_for_test(CHAT).await.unwrap()));
            let old = fixture.store.initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("original").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                ).unwrap();
            fixture.pin.take();
            fixture.ledger.close_producer(CHAT).unwrap();
            let mut replacement = fixture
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
            let replaced = fixture
                .ledger
                .replace_managed_current_view(&mut replacement, &fixture.store.pin_chat_for_test(CHAT).await.unwrap())
                .unwrap();
            fixture.pin.replace(Some(fixture.store.pin_chat_for_test(CHAT).await.unwrap()));
            assert_ne!(replaced.view_id, old.view_id);
            timeout(WAIT, entered).await.unwrap().unwrap();
            fixture
                .ledger
                .open_producer(CHAT, "shell")
                .unwrap()
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: ChatMessage::Assistant(AssistantMessage {
                            timestamp: AT.into(),
                            content: "Synthetic replacement row".into(),
                            questions: None,
                        }),
                        provider_meta: None,
                    }],
                })
                .unwrap();
            timeout(WAIT, fixture.ledger.drain_commit_notifications())
                .await
                .unwrap();
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            timeout(WAIT, fixture.wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatTranscriptReplaced(replaced),
                ServerWsMessage::ChatActivityUpdated(activity),
                ServerWsMessage::ChatMessages(rows),
            ] if replaced.previous_transcript_view_id == "original"
                && replaced.transcript_view_id == "replacement"
                && activity.activity_status.is_none()
                && rows.transcript_view_id == "replacement"
                && rows.first_ordinal == 1 && rows.last_ordinal == 1
                && matches!(rows.messages.as_slice(), [row]
                    if row.ordinal == Number(1.0) && matches!(&row.message, ChatMessage::Assistant(message)
                        if message.content == "Synthetic replacement row"))));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn reload_captures_its_replacement_without_waiting_for_rows_behind_its_reply() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let old = fixture.initialize_empty_view().await;
            fixture.pin.take();
            fixture.ledger.close_producer(CHAT).unwrap();
            let mut replacement = fixture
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
            let replacement = fixture
                .ledger
                .replace_managed_current_view(
                    &mut replacement,
                    &fixture.store.pin_chat_for_test(CHAT).await.unwrap(),
                )
                .unwrap();
            fixture
                .pin
                .replace(Some(fixture.store.pin_chat_for_test(CHAT).await.unwrap()));
            assert_ne!(replacement.view_id, old);
            let (replied, reply) = oneshot::channel();
            let fanout =
                fixture
                    .wiring
                    .order_reload_reply(CHAT.into(), replacement.view_id.clone(), reply);
            fixture
                .ledger
                .append_chat_row(
                    CHAT,
                    AppendChatRowInput {
                        view_id: &replacement.view_id,
                        client_message_id: "replacement-input",
                        presentation: &CliPresentation::Info,
                        format: CliRowFormat::Plain,
                        disclosure: CliBodyDisclosure::Expanded,
                        title: None,
                        content: "Synthetic row",
                    },
                )
                .unwrap();
            let later = fixture.wiring.capture_commit_fanout(CHAT);

            timeout(WAIT, fanout).await.unwrap();
            assert!(timeout(WAIT, later).await.is_err());
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [ServerWsMessage::ChatTranscriptReplaced(_)]
            ));

            drop(replied);
            timeout(WAIT, fixture.wiring.wait_for_idle())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                fixture.events.borrow().as_slice(),
                [
                    ServerWsMessage::ChatTranscriptReplaced(_),
                    ServerWsMessage::ChatActivityUpdated(_),
                    ServerWsMessage::ChatMessages(_),
                ]
            ));
        })
        .await;
}

#[tokio::test]
async fn reports_task_failures_through_the_shutdown_drain() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let clock = Rc::new(ManualClock::new(1_000_000_000_000));
            let fixture = Fixture::open_with(workspace.path(), |_, _| FixturePorts {
                command_clock: Some(clock.clone()),
                ..Default::default()
            })
            .await;
            fixture.accept_run().await;
            let release = fixture.commit_row().await;
            let turn = TurnEventMetadata {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
                command_type: Some(TurnCommandType::AgentRun),
                ..Default::default()
            };
            let ListenerWork::Pending(terminal) = fixture.wiring.agent_terminal(
                fixture.coordinator.clone(),
                CHAT,
                Some(&turn),
                Terminal::Finished(0, AgentRunCompletionOutcome::Finished),
                fixture.clock.clone(),
            ) else {
                panic!("terminal settlement must be queued");
            };
            clock.set(i64::MAX);
            let mut drained = Box::pin(fixture.wiring.wait_for_idle());
            assert!(futures::poll!(&mut drained).is_pending());
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            let error = timeout(WAIT, drained).await.unwrap().unwrap_err();
            assert!(matches!(
                error.downcast_ref::<CommandLedgerError>(),
                Some(CommandLedgerError::InvalidTime(_))
            ));
            terminal.await.unwrap();
            assert!(matches!(
                fixture.events.borrow().first(),
                Some(ServerWsMessage::ChatMessages(_))
            ));
            assert!(
                fixture
                    .events
                    .borrow()
                    .iter()
                    .all(|event| !matches!(event, ServerWsMessage::AgentRunFinished(_)))
            );
            fixture.wiring.wait_for_idle().await.unwrap();
        })
        .await;
}
