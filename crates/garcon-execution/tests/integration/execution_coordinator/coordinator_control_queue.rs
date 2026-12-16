use garcon_execution::types::{AcceptedQueueCreate, ServerControlDisposition};

use super::*;

fn signal(token: &CancellationToken) -> ControlInputSignal<'_> {
    ControlInputSignal {
        token,
        reason: &|| "cancelled".into(),
    }
}

#[tokio::test]
async fn admits_queued_schedules_under_the_current_execution_policy() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("queued-schedule");
            let snapshot = execution.reserve_transcript_snapshot(CHAT).unwrap();
            let ledger = Rc::new(
                CommandLedger::new(Default::default(), Rc::new(ManualClock::new(60_123))).unwrap(),
            );
            let LedgerAcceptResult::Accepted { record } = ledger
                .accept(&LedgerAcceptInput {
                    command_type: "queue-entry-create".into(),
                    chat_id: CHAT.into(),
                    client_request_id: "schedule-request".into(),
                    payload: json!({}).into(),
                    turn_id: None,
                    entry_id: Some("schedule-entry".into()),
                })
                .await
                .unwrap()
            else {
                panic!("expected a new queued schedule");
            };
            execution
                .enqueue_accepted(AcceptedQueueCreate {
                    expected_queue_destination: None,
                    handoff: None,
                    owner: None,
                    command: AcceptedExecutionCommand {
                        key: record.key,
                        chat_id: coordinator_chat_id(),
                        client_request_id: "schedule-request".into(),
                        turn_id: None,
                        entry_id: "schedule-entry".into(),
                    },
                    content: "printf scheduled".into(),
                    script_profile: ScriptTurnProfile::Unattended,
                    images: Vec::new(),
                    client_message_id: "schedule-input".into(),
                    transcript_view_id: VIEW.into(),
                    excluded_resend_ordinals: None,
                    settlement: Rc::new(ChatCommandSettlement::new(ledger)),
                    admission_deadline: None,
                })
                .await
                .unwrap();
            assert!(ports.effects.borrow().is_empty());
            ports
                .policy_override
                .set(Some(AgentExecutionPolicy::Literal));

            let (released, settled) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(
                    execution.release_transcript_snapshot(&snapshot),
                    settle_launched(&execution, &ports)
                )
            })
            .await
            .unwrap();
            released.unwrap();
            settled.unwrap();
            execution.wait_for_dispatches().await.unwrap();
            assert_eq!(
                ports.dispatched_script_profile.get(),
                ScriptTurnProfile::Unattended
            );
            assert!(matches!(
                &ports.effects.borrow()[..],
                [admitted, run] if admitted == &json!(["queued-admission"])
                    && run[0] == "run" && run[1] == "printf scheduled"
            ));
        })
        .await;
}

#[tokio::test]
async fn queues_inter_agent_control_input_behind_a_shared_pause_without_steering() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("hidden-paused");
            let token = CancellationToken::new();
            let input = control_input();
            assert!(matches!(
                execution
                    .deliver_server_control_input(CHAT, input.clone(), signal(&token))
                    .await
                    .unwrap(),
                ServerControlDisposition::Queued
            ));
            execution.wait_for_dispatches().await.unwrap();
            assert_eq!(ports.target_captures.get(), 0);
            assert_eq!(ports.project_checks.get(), 0);
            assert!(ports.effects.borrow().is_empty());
            let control = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert_eq!(control.pause.unwrap().id, "pause");
            assert!(matches!(
                &control.control_entries[..],
                [entry] if entry.input.content == input.content
            ));
        })
        .await;
}

#[tokio::test]
async fn drains_preserved_control_input_after_the_public_queue_is_cleared() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("clear-public-control");
            let snapshot = execution.reserve_transcript_snapshot(CHAT).unwrap();
            execution
                .create_chat_queue_entry(CHAT, "public tail".into(), None)
                .await
                .unwrap();
            let token = CancellationToken::new();
            execution
                .deliver_server_control_input(CHAT, control_input(), signal(&token))
                .await
                .unwrap();

            let cleared = execution.clear_chat_queue(CHAT).await.unwrap();
            assert!(cleared.entries.is_empty());
            assert_eq!(cleared.control_entries.len(), 1);
            assert!(ports.effects.borrow().is_empty());
            let (released, settled) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(
                    execution.release_transcript_snapshot(&snapshot),
                    settle_launched(&execution, &ports)
                )
            })
            .await
            .unwrap();
            released.unwrap();
            settled.unwrap();
            execution.wait_for_dispatches().await.unwrap();
            execution.wait_for_execution_owners().await;
            let final_state = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(final_state.control_entries.is_empty());
            assert!(matches!(
                &ports.effects.borrow()[..],
                [receipt, run] if receipt == &json!(["receipt", "control"])
                    && run[0] == "run" && run[1] == "control"
            ));
        })
        .await;
}

#[tokio::test]
async fn preserves_a_control_entry_when_view_validation_fails_with_a_storage_error() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("view-storage-error");
            let snapshot = execution.reserve_transcript_snapshot(CHAT).unwrap();
            let token = CancellationToken::new();
            let mut input = control_input();
            input.receipt = None;
            execution.deliver_server_control_input(CHAT, input.clone(), signal(&token)).await.unwrap();
            execution.release_transcript_snapshot(&snapshot).await.unwrap();
            tokio::time::timeout(Duration::from_secs(3), execution.wait_for_execution_owners())
                .await.unwrap();
            let control = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(matches!(&control.control_entries[..], [entry] if entry.input.content == input.content));
            assert!(ports.effects.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn continues_the_control_lane_after_dispatch_failure_without_pausing_the_user_queue() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("control-launch-failure");
            let snapshot = execution.reserve_transcript_snapshot(CHAT).unwrap();
            let token = CancellationToken::new();
            for content in ["first control", "second control"] {
                let mut input = control_input();
                input.content = content.into();
                execution
                    .deliver_server_control_input(CHAT, input, signal(&token))
                    .await
                    .unwrap();
            }
            execution
                .release_transcript_snapshot(&snapshot)
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if ports
                        .effects
                        .borrow()
                        .iter()
                        .any(|event| event[0] == "run" && event[1] == "second control")
                    {
                        break;
                    }
                    ports.launched.notified().await;
                }
                let id = ports.last_turn.borrow().clone().unwrap();
                execution
                    .on_agent_turn_terminal(
                        CHAT,
                        Some(&turn(&id)),
                        AgentTurnSettlementOutcome::Finished,
                    )
                    .await
                    .unwrap();
                ports.released.notify_one();
                execution.wait_for_dispatches().await.unwrap();
                execution.wait_for_execution_owners().await;
            })
            .await
            .expect("the second control still runs");
            let state = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(state.control_entries.is_empty());
            assert!(state.pause.is_none());
            let events = ports.effects.borrow();
            let dispatch: Vec<_> = events
                .iter()
                .filter(|event| event[0] == "receipt" || event[0] == "run")
                .map(|event| (event[0].as_str().unwrap(), event[1].as_str().unwrap()))
                .collect();
            assert_eq!(
                dispatch,
                [
                    ("receipt", "first control"),
                    ("run", "first control"),
                    ("receipt", "second control"),
                    ("run", "second control")
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn runs_a_queued_steer_as_the_next_turn_when_no_turn_is_running() {
    LocalSet::new()
        .run_until(async {
            let (execution, ports) = fixture("steer-as-turn");
            ports.ready.set(false);
            queue_fixture_steer(&execution).await;
            assert!(ports.effects.borrow().is_empty());
            ports.ready.set(true);

            let (drained, settled) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(execution.trigger_drain(CHAT), settle_launched(&execution, &ports))
            }).await.unwrap();
            drained.unwrap();
            settled.unwrap();
            execution.wait_for_dispatches().await.unwrap();
            assert_eq!(ports.last_client_message.borrow().as_deref(), Some("message-steer"));
            assert!(matches!(
                &ports.effects.borrow()[..],
                [admitted, run] if admitted == &json!(["queued-admission"])
                    && run[0] == "run" && run[1] == "early guidance" && run[3] == VIEW
            ));
            let control = execution.read_chat_execution_control(CHAT).await.unwrap();
            assert!(control.entries.is_empty());
            assert!(matches!(&control.recently_dispatched[..], [receipt] if receipt.entry_id == "steer-1"));
        })
        .await;
}
