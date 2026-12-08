use garcon_contract::chat_view::ResendCandidate;
use garcon_contract::{
    chat_activity::{ChatActivityStatus, ChatRunOutcome},
    chat_types::ChatProcessingPhase,
};
use garcon_execution::types::ChatExecutionCommands;
use garcon_interface::{execution::AgentExecutionAdmission, producer::AgentRunFailureDetail};
use tokio::{task::LocalSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);

fn mark_catalog(fixture: &Fixture) -> Rc<dyn Fn(&str)> {
    let dirty = fixture.catalog_dirty.clone();
    Rc::new(move |chat| dirty.borrow_mut().push(chat.into()))
}

async fn idle(fixture: &Fixture) {
    timeout(WAIT, fixture.wiring.wait_for_idle())
        .await
        .unwrap()
        .unwrap();
}

async fn report_failure(fixture: &Fixture, from_agent: bool, turn_id: &str, message: &str) {
    let turn = TurnEventMetadata {
        turn_id: Some(turn_id.into()),
        ..Default::default()
    };
    if from_agent {
        fixture.agents.events().track_turn(CHAT, &turn).unwrap();
        timeout(
            WAIT,
            fixture.agents.events().publish_run_failed(
                CHAT,
                turn_id,
                &AgentRunFailureDetail {
                    code: "INTERNAL_ERROR".into(),
                    message: Some(message.into()),
                },
                None,
            ),
        )
        .await
        .unwrap();
    } else {
        fixture.wiring.queue_failure(
            chat_id(CHAT).unwrap(),
            message.into(),
            turn,
            fixture.clock.clone(),
        );
    }
}

#[tokio::test]
async fn broadcasts_session_facts_through_the_same_per_chat_task_queue() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let release = fixture.commit_row().await;
            let mut session = Box::pin(fixture.agents.events().publish_session(CHAT));
            assert!(futures::poll!(&mut session).is_pending());
            assert!(fixture.events.borrow().is_empty());
            assert!(fixture.catalog_dirty.borrow().is_empty());
            release.send(()).unwrap();
            timeout(WAIT, session).await.unwrap();
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatMessages(_),
                ServerWsMessage::ChatSessionCreated(event),
            ] if event.chat_id == CHAT));
            assert_eq!(*fixture.catalog_dirty.borrow(), [CHAT]);
        })
        .await;
}

#[tokio::test]
async fn orders_settings_invalidation_after_pending_transcript_publication_and_skips_deleted_chats()
{
    LocalSet::new()
        .run_until(async {
            for removed in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                let release = fixture.commit_row().await;
                fixture
                    .wiring
                    .notify_chat_settings_updated(&chat_id(CHAT).unwrap(), mark_catalog(&fixture));
                if removed {
                    fixture
                        .wiring
                        .deps
                        .registry
                        .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                        .unwrap();
                }
                assert!(fixture.events.borrow().is_empty());
                release.send(()).unwrap();
                idle(&fixture).await;
                if removed {
                    assert!(matches!(
                        fixture.events.borrow().as_slice(),
                        [ServerWsMessage::ChatSessionDeleted(_)]
                    ));
                    assert!(fixture.catalog_dirty.borrow().is_empty());
                } else {
                    assert!(matches!(fixture.events.borrow().as_slice(), [
                        ServerWsMessage::ChatMessages(_),
                        ServerWsMessage::ChatListRefreshRequested(event),
                    ] if event.chat_id.as_deref() == Some(CHAT)
                        && event.reason == ChatListInvalidationReason::ExecutionSettingsUpdated));
                    assert_eq!(*fixture.catalog_dirty.borrow(), [CHAT]);
                }
                fixture.wiring.deps.registry.flush().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn publishes_handoff_invalidation_without_rotating_the_transcript_view() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let release = fixture.commit_row().await;
            let before = fixture.store.high_watermark(CHAT).unwrap();
            fixture
                .wiring
                .notify_agent_handoff(&chat_id(CHAT).unwrap(), mark_catalog(&fixture));
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            idle(&fixture).await;
            let after = fixture.store.high_watermark(CHAT).unwrap();
            assert_eq!(after.view_id, before.view_id);
            assert_eq!(after.ordinal, before.ordinal);
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatMessages(_),
                ServerWsMessage::ChatListRefreshRequested(event),
            ] if event.chat_id.as_deref() == Some(CHAT)
                && event.reason == ChatListInvalidationReason::AgentHandoff));
            assert_eq!(*fixture.catalog_dirty.borrow(), [CHAT]);
        })
        .await;
}

#[tokio::test]
async fn broadcasts_operational_notices_without_entering_transcript_sequence_space() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let release = fixture.commit_row().await;
            let before = fixture.store.high_watermark(CHAT).unwrap();
            fixture.wiring.notify_operational_notice(
                &chat_id(CHAT).unwrap(),
                ChatOperationalNoticeType::Info,
                "Carryover is being compacted.".into(),
                Some(ChatOperationalNoticeDetail::CarryoverCompactionStarted),
                fixture.clock.as_ref(),
            ).unwrap();
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatOperationalNotice(event),
            ] if event.chat_id == CHAT && event.content == "Carryover is being compacted."
                && event.notice_type == ChatOperationalNoticeType::Info
                && matches!(event.detail, Some(ChatOperationalNoticeDetail::CarryoverCompactionStarted))));
            let after = fixture.store.high_watermark(CHAT).unwrap();
            assert_eq!(after.view_id, before.view_id);
            assert_eq!(after.ordinal, before.ordinal);
            release.send(()).unwrap();
            idle(&fixture).await;
        })
        .await;
}

#[tokio::test]
async fn suppresses_resend_candidates_in_commit_broadcasts_while_processing() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let queried = Rc::new(Cell::new(0));
            let fixture = Fixture::open_with(workspace.path(), |_, _| FixturePorts {
                resend_candidates: Some(Rc::new({
                    let queried = queried.clone();
                    move |chat| {
                        assert_eq!(chat, CHAT);
                        queried.set(queried.get() + 1);
                        Ok(vec![ResendCandidate {
                            ordinal: Number(1.0),
                            content: "Synthetic unsent prompt".into(),
                            attachment_names: vec![],
                        }])
                    }
                })),
                ..Default::default()
            })
            .await;
            let release = fixture.commit_row().await;
            fixture.processing.1.replace(vec![CHAT.into()]);
            release.send(()).unwrap();
            idle(&fixture).await;
            assert_eq!(queried.get(), 0);
            fixture.processing.1.borrow_mut().clear();
            let view = fixture.store.current_view(CHAT).unwrap().unwrap();
            fixture
                .ledger
                .append_chat_row(
                    CHAT,
                    AppendChatRowInput {
                        view_id: &view.view_id,
                        client_message_id: "idle-row",
                        presentation: &CliPresentation::Info,
                        format: CliRowFormat::Plain,
                        disclosure: CliBodyDisclosure::Expanded,
                        title: None,
                        content: "Synthetic idle row",
                    },
                )
                .unwrap();
            timeout(WAIT, fixture.ledger.drain_commit_notifications())
                .await
                .unwrap();
            idle(&fixture).await;
            assert_eq!(queried.get(), 1);
            assert!(matches!(fixture.events.borrow().as_slice(), [
                ServerWsMessage::ChatMessages(active),
                ServerWsMessage::ChatMessages(idle),
            ] if active.resend_candidates.is_empty() && matches!(idle.resend_candidates.as_slice(),
                [candidate] if candidate.content == "Synthetic unsent prompt")));
        })
        .await;
}

#[tokio::test]
async fn direct_input_fanout_keeps_its_processing_gate_after_pre_run_failure() {
    use garcon_ledger::{contracts::LedgerUserInputDetail, service::AppendInput};

    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::build(
                workspace.path(),
                |_, _| FixturePorts {
                    resend_candidates: Some(Rc::new(|_| {
                        Ok(vec![ResendCandidate {
                            ordinal: Number(1.0),
                            content: "Synthetic blocked resume".into(),
                            attachment_names: vec![],
                        }])
                    })),
                    ..Default::default()
                },
                |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
            )
            .await;
            let view = fixture.initialize_empty_view().await;
            let chat = chat_id(CHAT).unwrap();
            let turn = TurnIdentity {
                turn_id: Some(TURN.into()),
                client_request_id: Some("blocked-resume".into()),
            };
            let reservation = fixture
                .coordinator
                .reserve_direct_turn(CHAT, &turn)
                .unwrap();
            let (release, held) = oneshot::channel::<()>();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(CHAT, "hold direct input fanout", async {
                        held.await?;
                        Ok(())
                    }),
            );
            fixture
                .ledger
                .append_input_and_compose(
                    CHAT,
                    AppendInput {
                        view_id: &view,
                        detail: &LedgerUserInputDetail {
                            client_message_id: Some("direct-input".into()),
                            message: UserMessage {
                                timestamp: "2026-08-12T00:00:00.000Z".into(),
                                content: "Synthetic blocked resume".into(),
                                images: None,
                                metadata: None,
                                presentation: None,
                            },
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
            timeout(
                WAIT,
                fixture.ledger.capture_after_commit_dispatch(CHAT, || ()),
            )
            .await
            .unwrap();
            assert_eq!(
                fixture.wiring.deps.processing.phase(CHAT),
                Some(ChatProcessingPhase::Running)
            );
            assert!(
                !fixture
                    .events
                    .borrow()
                    .iter()
                    .any(|event| matches!(event, ServerWsMessage::ChatMessages(_)))
            );

            fixture.wiring.queue_failure(
                chat,
                "Synthetic provider unavailable".into(),
                TurnEventMetadata {
                    turn_id: turn.turn_id,
                    client_request_id: turn.client_request_id,
                    ..Default::default()
                },
                fixture.clock.clone(),
            );
            fixture
                .coordinator
                .fail_direct_turn(&reservation)
                .await
                .unwrap();
            assert_eq!(fixture.wiring.deps.processing.phase(CHAT), None);
            assert_eq!(fixture.store.resend_candidates(CHAT).unwrap()[0].ordinal, 1);
            release.send(()).unwrap();
            idle(&fixture).await;
            let events = fixture.events.borrow();
            let messages = events
                .iter()
                .find_map(|event| match event {
                    ServerWsMessage::ChatMessages(messages) => Some(messages),
                    _ => None,
                })
                .unwrap();
            assert!(
                messages.resend_candidates.is_empty(),
                "{:?}",
                messages.resend_candidates
            );
        })
        .await;
}

#[tokio::test]
async fn failed_start_compensation_runs_after_terminal_rows_before_terminal_activity() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture.initialize_empty_view().await;
            fixture.processing.0.set(true);
            let _producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
            let run = fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
            let (release, held) = oneshot::channel::<()>();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(CHAT, "hold terminal rows", async {
                        held.await?;
                        Ok(())
                    }),
            );
            fixture.ledger.fail_run(CHAT, &run, None).unwrap();
            let mut compensation = fixture.wiring.remove_failed_start(chat_id(CHAT).unwrap());
            assert!(futures::poll!(&mut compensation).is_pending());
            fixture
                .ledger
                .capture_after_commit_dispatch(CHAT, || ())
                .await;
            assert!(fixture.wiring.deps.registry.has_chat(CHAT));
            assert!(fixture.events.borrow().is_empty());

            release.send(()).unwrap();
            // Drive browser work first, without polling the Start continuation.
            idle(&fixture).await;
            assert!(!fixture.wiring.deps.registry.has_chat(CHAT));
            compensation.await.unwrap();
            let events = fixture.events.borrow();
            assert!(
                matches!(
                    &events[..],
                    [ServerWsMessage::ChatMessages(rows), ServerWsMessage::ChatSessionDeleted(_)]
                        if rows.turn_id.as_deref() == Some(TURN) && rows.messages.is_empty()
                ),
                "{events:?}"
            );
        })
        .await;
}

#[tokio::test]
async fn committed_launch_rejection_projects_error_after_direct_reservation_releases() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::build(
                workspace.path(),
                |_, _| FixturePorts {
                    reject_launch: Some(Rc::new(Notify::new())),
                    ..Default::default()
                },
                |coordinator, _| Rc::new(CoordinatorReservations(coordinator.clone())),
            )
            .await;
            let view = fixture.initialize_empty_view().await;
            let lease = fixture.ledger.open_producer(CHAT, "shell").unwrap();
            let _terminal = fixture
                .coordinator
                .subscribe_run_ended_committed(fixture.ledger.as_ref());
            let reservation = fixture
                .coordinator
                .reserve_direct_turn(
                    CHAT,
                    &TurnIdentity {
                        turn_id: Some(TURN.into()),
                        client_request_id: Some(REQUEST.into()),
                    },
                )
                .unwrap();
            idle(&fixture).await;
            assert_eq!(
                fixture.wiring.deps.processing.phase(CHAT),
                Some(ChatProcessingPhase::Running)
            );
            fixture.events.borrow_mut().clear();
            let (release, held) = oneshot::channel::<()>();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(CHAT, "hold accepted input fanout", async {
                        held.await?;
                        Ok(())
                    }),
            );
            let content = "Synthetic rejected input";
            assert!(
                timeout(
                    WAIT,
                    fixture.coordinator.admit_user_input(
                        CHAT,
                        content,
                        &UserInputAdmissionOptions {
                            turn_id: Some(TURN.into()),
                            client_request_id: Some(REQUEST.into()),
                            client_message_id: Some("rejected-input".into()),
                            transcript_view_id: Some(view.to_string()),
                            ..Default::default()
                        },
                    )
                )
                .await
                .unwrap()
                .unwrap()
            );

            let failure = timeout(WAIT, async {
                let mut dispatch = std::pin::pin!(fixture.coordinator.run_reserved_turn(
                    reservation,
                    content.into(),
                    RunAgentTurnOptions {
                        turn_id: Some(TURN.into()),
                        client_request_id: Some(REQUEST.into()),
                        ..Default::default()
                    },
                ));
                let outcome = futures::poll!(&mut dispatch);
                // The dispatch already committed its terminal, but neither
                // the held input nor that terminal has reached the socket.
                assert!(fixture.events.borrow().is_empty());
                release.send(()).unwrap();
                match outcome {
                    std::task::Poll::Ready(result) => result,
                    std::task::Poll::Pending => dispatch.await,
                }
            })
            .await
            .unwrap()
            .unwrap_err();
            assert_eq!(
                failure.to_string(),
                "Synthetic detached run is still active"
            );
            timeout(WAIT, fixture.ledger.drain_commit_notifications())
                .await
                .unwrap();
            idle(&fixture).await;
            let events = fixture.events.borrow();
            let input = events
                .iter()
                .position(|event| {
                    matches!(event,
                        ServerWsMessage::ChatMessages(messages) if messages.first_ordinal == 1
                    )
                })
                .expect("accepted input fanout");
            let terminal = events
                .iter()
                .position(|event| {
                    matches!(event, ServerWsMessage::ChatMessages(messages)
                    if messages.turn_id.as_deref() == Some(TURN))
                })
                .expect("committed terminal fanout");
            assert_eq!(
                events[input + 1..terminal]
                    .iter()
                    .find_map(|event| match event {
                        ServerWsMessage::ChatActivityUpdated(message) =>
                            Some(message.activity_status),
                        _ => None,
                    }),
                Some(Some(ChatActivityStatus::Working))
            );
            let activity = events[terminal + 1..]
                .iter()
                .find_map(|event| match event {
                    ServerWsMessage::ChatActivityUpdated(message) => Some(message.activity_status),
                    _ => None,
                })
                .expect("committed terminal activity");
            assert_eq!(activity, Some(ChatActivityStatus::Error));
            lease.close().unwrap();
        })
        .await;
}

#[tokio::test]
async fn queued_user_row_uses_its_resend_frontier_before_provider_activation() {
    use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
    use garcon_interface::producer::AgentProducedRow;
    use garcon_ledger::{contracts::LedgerUserInputDetail, service::AppendInput};

    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let view = fixture.initialize_empty_view().await;
            let (release, hold) = oneshot::channel::<()>();
            drop(
                fixture
                    .wiring
                    .queue
                    .schedule(CHAT, "hold dequeue fanout", async {
                        hold.await?;
                        Ok(())
                    }),
            );
            let detail = LedgerUserInputDetail {
                message: UserMessage {
                    timestamp: "2026-08-12T00:00:00.000Z".into(),
                    content: "Synthetic queued input".into(),
                    images: None,
                    metadata: None,
                    presentation: None,
                },
                client_message_id: Some("dequeue".into()),
                attachments: vec![],
                steer: false,
                preamble_boundary: None,
                preamble_prefix_receipt: None,
            };
            fixture
                .ledger
                .append_queued_input_and_compose(
                    CHAT,
                    AppendInput {
                        view_id: &view,
                        detail: &detail,
                        excluded_ordinals: None,
                        preamble_boundary: None,
                        preambles: &[],
                    },
                )
                .unwrap();
            fixture.processing.1.replace(vec![CHAT.into()]);
            let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
            fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
            producer
                .sink()
                .publish(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: ChatMessage::Assistant(AssistantMessage {
                            timestamp: "2026-08-12T00:00:00.000Z".into(),
                            content: "Synthetic provider response".into(),
                            questions: None,
                        }),
                        provider_meta: None,
                    }],
                })
                .unwrap();

            timeout(
                WAIT,
                fixture.ledger.capture_after_commit_dispatch(CHAT, || ()),
            )
            .await
            .unwrap();
            assert!(fixture.events.borrow().is_empty());
            assert!(fixture.store.resend_candidates(CHAT).unwrap().is_empty());
            release.send(()).unwrap();
            idle(&fixture).await;
            let events = fixture.events.borrow();
            let [
                ServerWsMessage::ChatMessages(input),
                ServerWsMessage::ChatMessages(output),
            ] = events.as_slice()
            else {
                panic!("expected input and output commits");
            };
            assert_eq!(input.first_ordinal, 1);
            assert_eq!(output.first_ordinal, 2);
            assert_eq!(
                input.resend_candidates,
                [ResendCandidate {
                    ordinal: Number(1.0),
                    content: "Synthetic queued input".into(),
                    attachment_names: vec![],
                }]
            );
            assert!(output.resend_candidates.is_empty());
        })
        .await;
}

#[tokio::test]
async fn broadcasts_committed_output_before_failed_and_interrupted_terminals() {
    LocalSet::new()
        .run_until(async {
            for outcome in [
                AgentRunOutcome::Failed {
                    error: Some(AgentRunFailureDetail {
                        code: "INTERNAL_ERROR".into(),
                        message: Some("Synthetic failed run".into()),
                    }),
                },
                AgentRunOutcome::Interrupted,
            ] {
                let failed = matches!(outcome, AgentRunOutcome::Failed { .. });
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                fixture.accept_run().await;
                let release = fixture.commit_row().await;
                fixture.agents.events().track_turn(CHAT, &TurnEventMetadata {
                    turn_id: Some(TURN.into()),
                    client_request_id: Some(REQUEST.into()),
                    command_type: Some(TurnCommandType::AgentRun),
                    ..Default::default()
                }).unwrap();
                let dispatched = Rc::new(Notify::new());
                let _observer = fixture.agents.subscribe_transcript_commits(Rc::new({
                    let dispatched = dispatched.clone();
                    move |event| {
                        if matches!(event.as_ref(), TranscriptCommitEvent::RunEnded { .. }) {
                            dispatched.notify_one();
                        }
                        ListenerWork::Synchronous(Ok(()))
                    }
                }));
                let producer = fixture.ledger.open_producer(CHAT, "shell").unwrap();
                fixture.ledger.begin_run(CHAT, Some(TURN)).unwrap();
                producer.sink().publish(AgentProducerEvent::RunEnded {
                    run_id: TURN.into(),
                    working_directory: None,
                    outcome,
                }).unwrap();
                timeout(WAIT, dispatched.notified()).await.unwrap();
                assert!(fixture.events.borrow().is_empty());
                release.send(()).unwrap();
                timeout(WAIT, fixture.ledger.drain_commit_notifications()).await.unwrap();
                idle(&fixture).await;
                let events = fixture.events.borrow();
                assert!(matches!(&events[..2], [
                    ServerWsMessage::ChatMessages(rows),
                    ServerWsMessage::ChatMessages(terminal),
                ] if rows.last_ordinal < terminal.first_ordinal
                    && terminal.turn_id.as_deref() == Some(TURN)));
                if failed {
                    assert!(matches!(events.last(), Some(ServerWsMessage::AgentRunFailed(event))
                        if event.error == "Synthetic failed run" && event.turn_id.as_deref() == Some(TURN)
                        && event.client_request_id.as_deref() == Some(REQUEST)));
                    assert!(!events.iter().any(|event| matches!(event, ServerWsMessage::AgentRunFinished(_))));
                } else {
                    assert!(matches!(events.last(), Some(ServerWsMessage::AgentRunFinished(event))
                        if event.outcome == Some(AgentRunFinishedOutcome::Interrupted)
                        && event.turn_id.as_deref() == Some(TURN)
                        && event.client_request_id.as_deref() == Some(REQUEST)));
                    assert!(!events.iter().any(|event| matches!(event, ServerWsMessage::AgentRunFailed(_))));
                }
            }
        })
        .await;
}

#[tokio::test]
async fn publishes_a_dispatch_failure_once_when_the_agent_reports_first() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture.accept_run().await;
            let release = fixture.commit_row().await;
            let turn = TurnEventMetadata {
                turn_id: Some(TURN.into()),
                client_request_id: Some(REQUEST.into()),
                command_type: Some(TurnCommandType::AgentRun),
                ..Default::default()
            };
            fixture.agents.events().track_turn(CHAT, &turn).unwrap();
            let detail = AgentRunFailureDetail {
                code: "INTERNAL_ERROR".into(),
                message: Some("Synthetic agent failure".into()),
            };
            let mut failed = Box::pin(
                fixture
                    .agents
                    .events()
                    .publish_run_failed(CHAT, TURN, &detail, None),
            );
            assert!(futures::poll!(&mut failed).is_pending());
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            timeout(WAIT, failed).await.unwrap();
            fixture.wiring.queue_failure(
                chat_id(CHAT).unwrap(),
                "Synthetic late queue failure".into(),
                turn,
                fixture.clock.clone(),
            );
            idle(&fixture).await;
            let events = fixture.events.borrow();
            assert!(matches!(
                events.first(),
                Some(ServerWsMessage::ChatMessages(_))
            ));
            let reported: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    ServerWsMessage::AgentRunFailed(failed) => Some(failed),
                    _ => None,
                })
                .collect();
            assert!(
                matches!(reported.as_slice(), [event] if event.turn_id.as_deref() == Some(TURN)
            && event.error == "Synthetic agent failure")
            );
        })
        .await;
}

#[tokio::test]
async fn does_not_deduplicate_failures_without_a_turn_or_request_identity() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let release = fixture.commit_row().await;
            for message in ["Synthetic first failure", "Synthetic second failure"] {
                fixture.wiring.queue_failure(
                    chat_id(CHAT).unwrap(),
                    message.into(),
                    TurnEventMetadata::default(),
                    fixture.clock.clone(),
                );
            }
            release.send(()).unwrap();
            idle(&fixture).await;
            let events = fixture.events.borrow();
            assert!(matches!(
                events.first(),
                Some(ServerWsMessage::ChatMessages(_))
            ));
            let failures: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    ServerWsMessage::AgentRunFailed(failure) => Some(failure.error.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                failures,
                ["Synthetic first failure", "Synthetic second failure"]
            );
        })
        .await;
}

#[tokio::test]
async fn shows_a_startup_failure_without_validated_metadata_or_a_ledger_terminal() {
    LocalSet::new().run_until(async {
        for agent in [false, true] {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            let view = fixture.initialize_empty_view().await;
            let chat = chat_id(CHAT).unwrap();
            assert!(fixture.wiring.deps.metadata.get_chat_metadata(&chat).is_none());
            report_failure(&fixture, agent, TURN, "Synthetic startup failure").await;
            idle(&fixture).await;
            assert_eq!(fixture.store.last_run_outcome(&chat, &view).await.unwrap(), None);
            assert_eq!(fixture.wiring.deps.metadata.get_run_outcome(&chat), Some(ChatRunOutcome::Failed));
            let events = fixture.events.borrow();
            assert!(events.iter().any(|event| matches!(event, ServerWsMessage::ChatActivityUpdated(activity)
                if activity.chat_id == CHAT && activity.activity_status == Some(ChatActivityStatus::Error))));
            assert!(events.iter().any(|event| matches!(event, ServerWsMessage::AgentRunFailed(failure)
                if failure.error == "Synthetic startup failure")));
            assert!(!events.iter().any(|event| matches!(event, ServerWsMessage::ChatMessages(_))));
        }
    }).await;
}

#[tokio::test]
async fn clears_the_previous_failure_when_input_is_accepted_while_processing_stays_idle() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            fixture.initialize_empty_view().await;
            let chat = chat_id(CHAT).unwrap();
            fixture.wiring.queue_failure(
                chat.clone(),
                "Synthetic old failure".into(),
                TurnEventMetadata::default(),
                fixture.clock.clone(),
            );
            idle(&fixture).await;
            assert_eq!(
                fixture.wiring.deps.metadata.get_run_outcome(&chat),
                Some(ChatRunOutcome::Failed)
            );
            let cursor = fixture.events.borrow().len();
            fixture
                .coordinator
                .create_chat_queue_entry(CHAT, "Synthetic accepted input".into(), None)
                .await
                .unwrap();
            assert_eq!(fixture.wiring.deps.metadata.get_run_outcome(&chat), None);
            idle(&fixture).await;
            assert!(matches!(&fixture.events.borrow()[cursor..],
                [ServerWsMessage::ChatActivityUpdated(activity)]
                    if activity.chat_id == CHAT && activity.activity_status.is_none()));
        })
        .await;
}

#[tokio::test]
async fn retains_pre_adoption_run_authority_when_an_existing_chat_settles() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            assert!(
                fixture
                    .store
                    .probe_current_view_for_test(CHAT)
                    .await
                    .unwrap()
                    .is_none()
            );
            let reservation = fixture
                .coordinator
                .reserve_direct_turn(
                    CHAT,
                    &TurnIdentity {
                        turn_id: Some(TURN.into()),
                        client_request_id: None,
                    },
                )
                .unwrap();
            fixture
                .coordinator
                .release_direct_turn(&reservation)
                .await
                .unwrap();
            fixture.initialize_empty_view().await;
            let chat = chat_id(CHAT).unwrap();
            let metadata = &fixture.wiring.deps.metadata;
            assert!(
                metadata
                    .capture_failure_attempt(&chat, Some("older-turn"))
                    .is_none()
            );
            let attempt = metadata.capture_failure_attempt(&chat, Some(TURN));
            assert!(metadata.record_failed_attempt(attempt.as_ref()));
            idle(&fixture).await;
        })
        .await;
}

#[tokio::test]
async fn forgets_activity_for_failed_starts_that_never_registered_a_chat() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open(workspace.path()).await;
            for missing in ["1000000000000002", "1000000000000003", "1000000000000004"] {
                assert!(!fixture.wiring.deps.registry.has_chat(missing));
                let reservation = fixture
                    .coordinator
                    .reserve_direct_turn(
                        missing,
                        &TurnIdentity {
                            turn_id: Some(TURN.into()),
                            client_request_id: None,
                        },
                    )
                    .unwrap();
                fixture
                    .coordinator
                    .fail_direct_turn(&reservation)
                    .await
                    .unwrap();
                assert!(!fixture.coordinator.owns_execution(missing));
                fixture.pin.replace(Some(
                    fixture.store.pin_chat_for_test(missing).await.unwrap(),
                ));
                fixture
                    .store
                    .initialize_current_view(
                        missing,
                        InitializeViewInput {
                            view_id: None,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .unwrap();
                let metadata = &fixture.wiring.deps.metadata;
                // An abandoned reservation must not fence a subsequent view's first activity.
                assert!(
                    metadata
                        .capture_failure_attempt(&chat_id(missing).unwrap(), Some("later-turn"))
                        .is_some()
                );
            }
            idle(&fixture).await;
            assert!(fixture.events.borrow().is_empty());
        })
        .await;
}

async fn settle_reserved_attempt(fixture: &Fixture, id: &str) {
    let reservation = fixture
        .coordinator
        .reserve_direct_turn(
            CHAT,
            &TurnIdentity {
                turn_id: Some(id.into()),
                client_request_id: None,
            },
        )
        .unwrap();
    fixture
        .coordinator
        .release_direct_turn(&reservation)
        .await
        .unwrap();
}

#[tokio::test]
async fn records_a_failure_for_a_run_that_executed_while_later_input_was_queued() {
    LocalSet::new()
        .run_until(async {
            for from_agent in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                fixture.initialize_empty_view().await;
                settle_reserved_attempt(&fixture, TURN).await;
                fixture
                    .coordinator
                    .create_chat_queue_entry(CHAT, "Synthetic later input".into(), None)
                    .await
                    .unwrap();
                report_failure(&fixture, from_agent, TURN, "Synthetic failure").await;
                idle(&fixture).await;
                let chat = chat_id(CHAT).unwrap();
                assert_eq!(
                    fixture.wiring.deps.metadata.get_run_outcome(&chat),
                    Some(ChatRunOutcome::Failed)
                );
                assert_eq!(last_activity(&fixture), Some(ChatActivityStatus::Error));
            }
        })
        .await;
}

#[tokio::test]
async fn rejects_a_failure_for_a_run_superseded_by_a_later_start() {
    LocalSet::new()
        .run_until(async {
            for from_agent in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                fixture.initialize_empty_view().await;
                settle_reserved_attempt(&fixture, TURN).await;
                settle_reserved_attempt(&fixture, "later-turn").await;
                report_failure(&fixture, from_agent, TURN, "Synthetic stale failure").await;
                idle(&fixture).await;
                assert_eq!(
                    fixture
                        .wiring
                        .deps
                        .metadata
                        .get_run_outcome(&chat_id(CHAT).unwrap()),
                    None
                );
                assert_ne!(last_activity(&fixture), Some(ChatActivityStatus::Error));
            }
        })
        .await;
}

fn last_activity(fixture: &Fixture) -> Option<ChatActivityStatus> {
    fixture
        .events
        .borrow()
        .iter()
        .rev()
        .find_map(|event| match event {
            ServerWsMessage::ChatActivityUpdated(activity) if activity.chat_id == CHAT => {
                Some(activity.activity_status)
            }
            _ => None,
        })
        .flatten()
}

#[tokio::test]
async fn keeps_stop_behind_transcript_fanout_with_multiple_synchronous_observers() {
    LocalSet::new()
        .run_until(async {
            let workspace = tempfile::tempdir().unwrap();
            let fixture = Fixture::open_with_coordinator_reservations(workspace.path()).await;
            let observers = Rc::new(RefCell::new(Vec::new()));
            let _subscriptions = ["first", "second"].map(|name| {
                let observers = observers.clone();
                fixture
                    .agents
                    .subscribe_transcript_commits(Rc::new(move |_| {
                        observers.borrow_mut().push(name);
                        ListenerWork::Synchronous(Ok(()))
                    }))
            });
            fixture.accept_run().await;
            let reservation = fixture
                .coordinator
                .reserve_direct_turn(
                    CHAT,
                    &TurnIdentity {
                        turn_id: Some(TURN.into()),
                        client_request_id: Some(REQUEST.into()),
                    },
                )
                .unwrap();
            idle(&fixture).await;
            fixture.events.borrow_mut().clear();
            let release = fixture.commit_row().await;
            assert_eq!(*observers.borrow(), ["first", "second"]);

            let stopped = timeout(WAIT, fixture.coordinator.stop_active_turn(CHAT))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stopped.outcome, ChatStopOutcome::InterruptRequested);
            assert!(reservation.execution_admission.signal().is_cancelled());
            assert!(fixture.events.borrow().is_empty());
            release.send(()).unwrap();
            idle(&fixture).await;

            let events = fixture.events.borrow();
            let rows = events
                .iter()
                .position(|event| matches!(event, ServerWsMessage::ChatMessages(_)))
                .unwrap();
            let stopped = events
                .iter()
                .position(|event| {
                    matches!(event, ServerWsMessage::ChatSessionStopped(stopped)
            if stopped.chat_id == CHAT)
                })
                .unwrap();
            let idle = events
                .iter()
                .rposition(|event| {
                    matches!(event, ServerWsMessage::ChatProcessingUpdated(phase)
            if phase.chat_id == CHAT && phase.phase.is_none())
                })
                .unwrap();
            assert!(rows < stopped && stopped < idle);
        })
        .await;
}
