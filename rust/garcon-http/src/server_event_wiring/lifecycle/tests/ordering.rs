use garcon_chats::store::NewChatRegistryEntry;
use garcon_contract::chat_types::{AssistantMessage, ChatMessage, ChatProcessingPhase};
use garcon_execution::command_ledger::CommandLedgerError;
use garcon_interface::producer::AgentProducedRow;
use garcon_js::optional_nullable::OptionalNullable;
use garcon_ledger::{contracts::transcript_view_id, store::StageViewInput};
use tokio::{task::LocalSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);
const AT: &str = "2026-08-12T00:00:00.000Z";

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
async fn queues_processing_and_stop_after_the_committed_prefix_but_before_later_rows() {
    LocalSet::new()
        .run_until(async {
            for stop in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                let chat = chat_id(CHAT).unwrap();
                let view = fixture.initialize_empty_view();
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
            let old = fixture
                .store
                .initialize_current_view(
                    CHAT,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("original").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
            let replacement = fixture
                .store
                .stage_view(
                    CHAT,
                    StageViewInput {
                        view_id: transcript_view_id("replacement").unwrap(),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            fixture
                .ledger
                .replace_current_view(CHAT, &old.view_id, &replacement.view_id)
                .unwrap();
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
