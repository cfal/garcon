//! Session-scoped producer leases under ADR-035 managed residency: an idle
//! chat's writer retires to the cache size while its lease stays open.

use std::{rc::Rc, time::Duration};

use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_interface::producer::{
    AgentEstablishedSession, AgentProducedRow, AgentProducerEvent, AgentProducerSink,
    AgentRunOutcome,
};
use tokio::task::LocalSet;

use crate::{
    contracts::{LedgerRowData, transcript_view_id},
    producer_lease::WriterReadiness,
    service::TranscriptLedgerService,
    store::{InitializeViewInput, LedgerAdmissionError, TranscriptLedgerStore},
};

const AT: &str = "2026-12-01T00:00:00.000Z";
const OWNER: &str = "synthetic-owner";
const CACHE: usize = 10;
const CHATS: usize = 25;
const WAIT: Duration = Duration::from_secs(10);

fn assistant(content: &str) -> AgentProducerEvent {
    AgentProducerEvent::Rows {
        rows: vec![AgentProducedRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: content.into(),
                questions: None,
            }),
            provider_meta: None,
        }],
    }
}

fn run_ended(run: &str) -> AgentProducerEvent {
    AgentProducerEvent::RunEnded {
        run_id: run.into(),
        outcome: AgentRunOutcome::Finished {
            final_response: None,
        },
        working_directory: None,
    }
}

fn session(id: &str) -> AgentProducerEvent {
    AgentProducerEvent::Session {
        session: AgentEstablishedSession {
            agent_session_id: id.into(),
            native_session: None,
            native_seed_receipt: None,
        },
    }
}

async fn settle_to_cache(store: &TranscriptLedgerStore) -> Vec<String> {
    tokio::time::timeout(WAIT, async {
        loop {
            let mut installed = store.installed_writers_for_test();
            if installed.len() <= CACHE {
                installed.sort();
                return installed;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("idle writers did not retire to the cache size")
}

async fn rows(store: &Rc<TranscriptLedgerStore>, chat: &str) -> Vec<(&'static str, String)> {
    store
        .with_pin_for_test(chat, |pinned| pinned.current_rows(chat))
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            let kind = row.data.kind();
            let detail = match row.data {
                LedgerRowData::ProviderRow {
                    message: ChatMessage::Assistant(message),
                } => message.content,
                LedgerRowData::Session { detail } => detail.agent_session_id,
                _ => String::new(),
            };
            (kind, detail)
        })
        .collect()
}

#[tokio::test]
async fn idle_session_leases_retire_writers_to_the_cache_and_rewarm_for_late_and_next_turn_events()
{
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let service = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                Default::default(),
            ));
            let trim = tokio::task::spawn_local({
                let service = service.clone();
                async move { service.trim_idle_writers().await }
            });
            let chats: Vec<_> = (0..CHATS).map(|index| format!("idle-{index:02}")).collect();
            let mut leases = Vec::new();
            for chat in &chats {
                store
                    .seed_view_for_test(
                        chat,
                        InitializeViewInput {
                            view_id: Some(transcript_view_id(chat).unwrap()),
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .await
                    .unwrap();
                let key = service.capture_chat_key(chat).unwrap();
                let pin = service.ensure_open_pinned(&key).await.unwrap();
                let lease = service.open_producer(chat, OWNER).unwrap();
                service.begin_run(chat, Some("first")).unwrap();
                drop(pin);
                lease.publish(assistant("first turn")).unwrap();
                lease.publish(run_ended("first")).unwrap();
                leases.push(lease);
            }

            // Every session lease stays open, yet only the most recent writers stay warm.
            assert_eq!(settle_to_cache(&store).await, chats[CHATS - CACHE..]);
            assert!(leases.iter().all(|lease| !lease.closed()));

            let (late_chat, late) = (&chats[0], &leases[0]);
            assert!(matches!(late.ready_writer(), WriterReadiness::Cold));
            let refused = late.publish(assistant("inline")).unwrap_err();
            assert_eq!(
                refused.downcast_ref(),
                Some(&LedgerAdmissionError::NotInstalled)
            );
            assert!(!store.installed_writers_for_test().contains(late_chat));
            let warm = late.warm_writer().await.unwrap().expect("existing ledger");
            assert!(store.installed_writers_for_test().contains(late_chat));
            late.publish(assistant("late output")).unwrap();
            late.publish(session("late-session")).unwrap();
            drop(warm);

            let (next_chat, next) = (&chats[1], &leases[1]);
            assert!(matches!(next.ready_writer(), WriterReadiness::Cold));
            let key = service.capture_chat_key(next_chat).unwrap();
            let pin = service.ensure_open_pinned(&key).await.unwrap();
            service.begin_run(next_chat, Some("second")).unwrap();
            drop(pin);
            assert!(matches!(next.ready_writer(), WriterReadiness::Ready(None)));
            next.publish(assistant("second turn")).unwrap();
            next.publish(run_ended("second")).unwrap();

            assert_eq!(settle_to_cache(&store).await.len(), CACHE);
            assert_eq!(
                rows(&store, late_chat).await,
                [
                    ("provider-row", "first turn".to_owned()),
                    ("run-ended", String::new()),
                    ("provider-row", "late output".to_owned()),
                    ("session", "late-session".to_owned()),
                ]
            );
            assert_eq!(
                rows(&store, next_chat).await,
                [
                    ("provider-row", "first turn".to_owned()),
                    ("run-ended", String::new()),
                    ("provider-row", "second turn".to_owned()),
                    ("run-ended", String::new()),
                ]
            );
            trim.abort();
            for lease in &leases {
                lease.close().unwrap();
            }
            store.close_for_test().await.unwrap();
        })
        .await;
}
