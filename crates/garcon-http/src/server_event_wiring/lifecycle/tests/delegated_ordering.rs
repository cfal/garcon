use garcon_chats::{
    agent_child_turn_replies::{AgentChildTurnReplies, ChildAdmission},
    agent_command_composition::AgentCommandLedgerNotices,
    agent_command_replies::{AgentCommandContext, AgentCommandReplyContext, AgentCommandSource},
    store::NewChatRegistryEntry,
};
use garcon_contract::{
    garcon_agent_result::parse_agent_child_outcome, preambles::ChatPreambleSelection,
};
use garcon_execution::agent_command_ports::AgentCommandQueue;
use tokio::{task::LocalSet, time::timeout};

use super::*;

const WAIT: Duration = Duration::from_secs(5);
const AT: &str = "2026-08-12T00:00:00.000Z";

#[tokio::test]
async fn child_terminal_fans_out_the_parent_result_before_followup_child_idle() {
    const PARENT: &str = "1000000000000002";
    LocalSet::new()
        .run_until(async {
            for failed in [false, true] {
                let workspace = tempfile::tempdir().unwrap();
                let fixture = Fixture::open(workspace.path()).await;
                let child = chat_id(CHAT).unwrap();
                fixture.wiring.deps.registry.add_chat(NewChatRegistryEntry::new(
                    chat_id(PARENT).unwrap(), "shell".into(), "fixture-model".into(),
                    "/fixture".into(), ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
                )).unwrap();
                fixture
                    .pin
                    .replace(Some(fixture.store.pin_chat_for_test(PARENT).await.unwrap()));
                let view = fixture.store.initialize_current_view(PARENT, InitializeViewInput {
                    view_id: None, content_start_ordinal: 1, rows: &[],
                }).unwrap().view_id;
                fixture.accept_run().await;
                fixture.wiring.wait_for_idle().await.unwrap();
                fixture.events.borrow_mut().clear();

                let tasks = tokio_util::task::TaskTracker::new();
                let replies = AgentChildTurnReplies::new(AgentCommandContext {
                    replies: AgentCommandReplyContext {
                        chat_exists: Rc::new(|_| true),
                        notices: Rc::new(AgentCommandLedgerNotices {
                            store: fixture.store.clone(), service: fixture.ledger.clone(),
                        }),
                        execution: Rc::new(AgentCommandQueue(fixture.coordinator.clone())),
                        chat_mutation_lock: Rc::new(KeyedLock::new()),
                        clock: fixture.clock.clone(),
                        tasks: tasks.clone(),
                    },
                    is_enabled: Rc::new(|| true),
                }, fixture.commands.clone());
                let detail = parse_agent_child_outcome(&json!({
                    "type": "agent-start-outcome", "ref": "synthetic", "async": false,
                    "requestViewId": view, "requestOrdinal": 1, "status": "accepted", "chatId": CHAT,
                })).unwrap();
                let (ready, waiting) = oneshot::channel();
                replies.launch_child(AgentCommandSource {
                    chat_id: PARENT.into(), view_id: view, request_ordinal: 1, run_id: None, at: AT.into(),
                }, |_| async {
                    Ok(Some(ChildAdmission {
                        detail, turn_id: Some(TURN.into()), recorded: false,
                        start: Some(Box::new(move || ready.send(()).unwrap())),
                    }))
                });
                timeout(WAIT, waiting).await.unwrap().unwrap();

                let (release, held) = oneshot::channel::<()>();
                drop(fixture.wiring.queue.schedule(CHAT, "hold child terminal", async {
                    held.await?;
                    Ok(())
                }));
                let turn = TurnEventMetadata {
                    turn_id: Some(TURN.into()), client_request_id: Some(REQUEST.into()),
                    command_type: Some(TurnCommandType::AgentRun), ..Default::default()
                };
                let terminal = if failed {
                    Terminal::Failed { message: "Synthetic start failure".into(), code: "INTERNAL_ERROR".into() }
                } else {
                    Terminal::Finished(0, AgentRunCompletionOutcome::Interrupted)
                };
                let ListenerWork::Pending(terminal) = fixture.wiring.agent_terminal(
                    fixture.coordinator.clone(), CHAT, Some(&turn), terminal, fixture.clock.clone(),
                ) else { panic!("terminal settlement must be queued"); };
                fixture.wiring.schedule_processing(&child);
                assert!(fixture.events.borrow().is_empty());
                release.send(()).unwrap();
                timeout(WAIT, terminal).await.unwrap().unwrap();
                tasks.close();
                timeout(WAIT, tasks.wait()).await.unwrap();
                fixture.ledger.drain_commit_notifications().await;
                fixture.wiring.wait_for_idle().await.unwrap();

                let events = fixture.events.borrow();
                let order = events.iter().filter_map(|event| match event {
                    ServerWsMessage::AgentRunFailed(_) | ServerWsMessage::AgentRunFinished(_) => Some("terminal"),
                    ServerWsMessage::ChatMessages(rows) if rows.chat_id == PARENT => Some("parent result"),
                    ServerWsMessage::ChatProcessingUpdated(update) if update.chat_id == CHAT && update.phase.is_none() => Some("child idle"),
                    _ => None,
                }).collect::<Vec<_>>();
                assert_eq!(order, ["child idle", "terminal", "parent result", "child idle"], "failed={failed}");
            }
        })
        .await;
}
