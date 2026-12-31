use garcon_execution::types::ServerControlDisposition;
use tokio::sync::oneshot;

use super::*;

fn signal(token: &CancellationToken) -> ControlInputSignal<'_> {
    ControlInputSignal {
        token,
        reason: &|| "cancelled".into(),
    }
}

#[tokio::test]
async fn serializes_a_handoff_decision_against_control_enqueue_without_locking_other_chats() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("handoff-control-barrier");
            let snapshot = execution.reserve_transcript_snapshot(CHAT).unwrap();
            let (deciding, entered) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let mut decision =
                std::pin::pin!(execution.with_chat_execution_control(CHAT, |control| {
                    Box::pin(async move {
                        assert!(control.control_entries.is_empty());
                        deciding.send(()).unwrap();
                        released.await.unwrap();
                        Ok(())
                    })
                }));
            tokio::select! {
                early = &mut decision => panic!("decision settled before release: {early:?}"),
                entered = entered => entered.unwrap(),
            }
            let token = CancellationToken::new();
            let mut delivery = std::pin::pin!(execution.deliver_server_control_input(
                CHAT,
                control_input(),
                signal(&token)
            ));
            let other = execution.with_chat_execution_control("other-chat", |control| {
                Box::pin(async move {
                    assert!(control.control_entries.is_empty());
                    Ok(())
                })
            });
            tokio::time::timeout(Duration::from_secs(3), async {
                tokio::select! {
                    biased;
                    _ = &mut delivery => panic!("control enqueue crossed the same-chat decision"),
                    result = other => result.unwrap(),
                }
            })
            .await
            .expect("another chat can still use its control lock");
            assert!(
                ports
                    .control_repository
                    .load(CHAT)
                    .control_entries
                    .is_empty()
            );
            assert!(futures::poll!(&mut delivery).is_pending());

            release.send(()).unwrap();
            decision.await.unwrap();
            assert!(matches!(
                delivery.await.unwrap(),
                ServerControlDisposition::Queued
            ));
            assert_eq!(ports.control_repository.load(CHAT).control_entries.len(), 1);
            execution.begin_shutdown();
            execution
                .release_transcript_snapshot(&snapshot)
                .await
                .unwrap();
            execution.wait_for_dispatches().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn reports_pending_queue_work_after_unsupported_steering_and_releases_ownership() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("control-unsupported");
            execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first"))
                .unwrap();
            execution
                .create_chat_queue_entry(CHAT, "queued work".into(), None)
                .await
                .unwrap();
            let token = CancellationToken::new();
            let mut control = std::pin::pin!(execution.deliver_control_input(
                crate::fixture_chat_id(CHAT),
                "Synthetic command feedback",
                VIEW,
                Some("first"),
                signal(&token),
                Box::new(|_| panic!("queued user work blocks a hidden control run")),
            ));
            tokio::time::timeout(Duration::from_secs(3), async {
                tokio::select! {
                    _ = &mut control => panic!("control settled before the original attempt ended"),
                    () = ports.steer_entered.notified() => {},
                }
            })
            .await
            .unwrap();
            execution
                .on_agent_turn_terminal(
                    CHAT,
                    Some(&turn("first")),
                    AgentTurnSettlementOutcome::Finished,
                )
                .await
                .unwrap();
            let error = control.await.unwrap_err();
            assert_eq!(error_metadata(error.as_ref()).code, Some("SESSION_BUSY"));
            assert_eq!(*ports.effects.borrow(), [json!(["steer"])]);
            assert!(!execution.owns_execution(CHAT));
            let queued = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(matches!(&queued.entries[..], [entry] if entry.content == "queued work"));
        })
        .await;
}

#[tokio::test]
async fn treats_an_accepted_queued_steer_without_preparation_as_an_unknown_outcome() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("accepted-without-preparation");
            let source = execution
                .reserve_direct_turn(&crate::fixture_chat_id(CHAT), &identity("first"))
                .unwrap();
            let queued = execution
                .create_chat_queue_entry(CHAT, "queued steer".into(), None)
                .await
                .unwrap();
            let entry_id = queued.value.entry_id;
            let revision = queued.value.entry.unwrap().0.revision;
            let target = execution
                .capture_steer_target(CHAT, 1_000.0)
                .await
                .unwrap()
                .unwrap();
            let ledger = Rc::new(
                CommandLedger::new(Default::default(), Rc::new(ManualClock::new(60_123))).unwrap(),
            );
            let LedgerAcceptResult::Accepted { record } = ledger
                .accept(&LedgerAcceptInput {
                    command_type: "agent-steer".into(),
                    chat_id: CHAT.into(),
                    client_request_id: "queued-steer-request".into(),
                    payload: json!({}).into(),
                    turn_id: None,
                    entry_id: Some(entry_id.clone()),
                })
                .await
                .unwrap()
            else {
                panic!("expected a fresh steering receipt")
            };
            let rejected = execution
                .deliver_accepted_queue_entry_steer(AcceptedQueueEntrySteer {
                    steer: AcceptedSteerInput {
                        command: AcceptedExecutionCommand {
                            key: record.key.clone(),
                            chat_id: coordinator_chat_id(),
                            client_request_id: "queued-steer-request".into(),
                            turn_id: None,
                            entry_id: entry_id.clone(),
                        },
                        content: "queued steer".into(),
                        provider_content: "queued steer".into(),
                        client_message_id: "queued-steer-message".into(),
                        transcript_view_id: VIEW.into(),
                        target,
                        settlement: Rc::new(ChatCommandSettlement::new(ledger.clone())),
                        question_reply: None,
                        user_message_presentation: None,
                        script_profile: Default::default(),
                    },
                    expected_revision: revision,
                    expected_reorder_revision: queued.control.reorder_revision,
                })
                .await
                .expect_err("acceptance without preparation does not establish delivery");
            let error = rejected.downcast_ref::<QueueEntrySteerError>().unwrap();
            assert_eq!(error.domain.code, ErrorCode::STEER_OUTCOME_UNKNOWN);
            assert_eq!(error.delivery_outcome, SteerDeliveryOutcome::Unknown);
            let queued = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(queued.entries.is_empty());
            assert!(matches!(&queued.recently_dispatched[..], [receipt]
            if receipt.entry_id == entry_id && receipt.revision == revision));
            let settled = ledger.get_record(&record.key).await.unwrap();
            assert_eq!(
                settled.delivery_outcome(),
                Some(&SteerDeliveryOutcome::Unknown)
            );
            assert_eq!(settled.entry_id.as_deref(), Some(entry_id.as_str()));
            assert!(!ports.effects.borrow().iter().any(|event| event[0] == "run"));
            execution.release_direct_turn(&source).await.unwrap();
        })
        .await;
}
