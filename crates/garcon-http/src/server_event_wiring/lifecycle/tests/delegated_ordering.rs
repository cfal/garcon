use tokio::{task::LocalSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);

#[tokio::test]
async fn child_terminal_settles_waiters_and_broadcasts_before_followup_idle() {
    LocalSet::new()
        .run_until(async {
            for failed in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                let child = chat_id(CHAT).unwrap();
                fixture.accept_run().await;
                fixture.wiring.wait_for_idle().await.unwrap();
                fixture.events.borrow_mut().clear();

                let signal = tokio_util::sync::CancellationToken::new();
                let mut waiting = std::pin::pin!(fixture.commands.wait_for_turn_terminal(
                    CHAT,
                    TURN,
                    &signal,
                    || ()
                ));

                let (release, held) = oneshot::channel::<()>();
                drop(
                    fixture
                        .wiring
                        .queue
                        .schedule(CHAT, "hold child terminal", async {
                            held.await?;
                            Ok(())
                        }),
                );
                let turn = TurnEventMetadata {
                    turn_id: Some(TURN.into()),
                    client_request_id: Some(REQUEST.into()),
                    command_type: Some(TurnCommandType::AgentRun),
                    ..Default::default()
                };
                let terminal = if failed {
                    Terminal::Failed {
                        message: "Synthetic start failure".into(),
                        code: "INTERNAL_ERROR".into(),
                    }
                } else {
                    Terminal::Finished(0, AgentRunCompletionOutcome::Interrupted)
                };
                let ListenerWork::Pending(terminal) = fixture.wiring.agent_terminal(
                    fixture.coordinator.clone(),
                    CHAT,
                    Some(&turn),
                    terminal,
                    fixture.clock.clone(),
                ) else {
                    panic!("terminal settlement must be queued");
                };
                fixture.wiring.schedule_processing(&child);
                assert!(fixture.events.borrow().is_empty());
                assert!(futures::poll!(&mut waiting).is_pending());
                release.send(()).unwrap();
                timeout(WAIT, terminal).await.unwrap().unwrap();
                let record = timeout(WAIT, waiting).await.unwrap().unwrap().unwrap();
                assert_eq!(record.turn_id.as_deref(), Some(TURN));
                assert_eq!(
                    record.status,
                    if failed {
                        CommandLedgerStatus::Failed
                    } else {
                        CommandLedgerStatus::Finished
                    }
                );
                fixture.ledger.drain_commit_notifications().await;
                fixture.wiring.wait_for_idle().await.unwrap();

                let events = fixture.events.borrow();
                let order = events
                    .iter()
                    .filter_map(|event| match event {
                        ServerWsMessage::AgentRunFailed(_)
                        | ServerWsMessage::AgentRunFinished(_) => Some("terminal"),
                        ServerWsMessage::ChatProcessingUpdated(update)
                            if update.chat_id == CHAT && update.phase.is_none() =>
                        {
                            Some("child idle")
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    order,
                    ["child idle", "terminal", "child idle"],
                    "failed={failed}"
                );
            }
        })
        .await;
}
