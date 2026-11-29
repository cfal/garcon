use garcon_contract::chat_view::ResendCandidate;
use garcon_interface::producer::AgentRunFailureDetail;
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
