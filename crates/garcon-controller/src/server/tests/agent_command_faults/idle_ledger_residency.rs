//! Idle chats keep their session producers registered while the controller's
//! idle trim retires their writers to the cache size (ADR-035).

use super::*;

const CACHE: usize = 10;
const CHATS: usize = 25;

fn chat_id(index: usize) -> String {
    if index == 0 {
        CHAT.into()
    } else {
        format!("22222222222222{index:02}")
    }
}

async fn add_session_chat(fixture: &Fixture, chat: &str) -> TranscriptViewId {
    let surface = fixture.controller.chats();
    let established = session();
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(chat).unwrap(),
        AGENT.into(),
        MODEL.into(),
        registry_project_path(fixture),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry
        .entry
        .agent_settings_by_id
        .insert(AGENT.into(), settings());
    entry.entry.agent_ownership_epoch = "synthetic-epoch".into();
    entry.entry.agent_session_id = Some(established.agent_session_id.clone());
    entry.entry.native_session = established.native_session.clone();
    let registry = surface.registry();
    registry.add_chat(entry).unwrap();
    registry.flush().await.unwrap();
    let _pin = seed_fixture_writer(&fixture.store, chat).await;
    fixture
        .store
        .initialize_current_view(
            chat,
            InitializeViewInput {
                view_id: None,
                content_start_ordinal: 1,
                rows: &[LedgerRowDraft {
                    at: AT.into(),
                    provider_meta: None,
                    data: LedgerRowData::Session {
                        detail: established,
                    },
                }],
            },
        )
        .unwrap()
        .view_id
}

async fn run_turn(fixture: &Fixture, chat: &str, view: &TranscriptViewId, turn: &str) {
    let (status, _, reply) = fixture
        .http(
            "POST",
            "run",
            json!({
                "chatId": chat, "transcriptViewId": view.as_str(),
                "clientRequestId": format!("{chat}-{turn}-request"),
                "clientMessageId": format!("{chat}-{turn}-message"),
                "command": format!("Synthetic {turn} turn"),
            }),
        )
        .await;
    assert_eq!(status, 202, "{reply}");
}

async fn committed_rows(fixture: &Fixture, chat: &str) -> Vec<LedgerRow> {
    let _pin = probe_fixture_writer(&fixture.store, chat).await;
    fixture.store.current_rows(chat).unwrap()
}

async fn wait_for_rows(fixture: &Fixture, chat: &str, ready: impl Fn(&[LedgerRow]) -> bool) {
    timeout(WAIT, async {
        while !ready(&committed_rows(fixture, chat).await) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{chat} did not commit the expected rows"));
}

fn run_ends(rows: &[LedgerRow]) -> usize {
    rows.iter()
        .filter(|row| matches!(row.data, LedgerRowData::RunEnded { .. }))
        .count()
}

async fn settle_to_cache(fixture: &Fixture) -> Vec<String> {
    timeout(WAIT, async {
        loop {
            let installed = fixture.store.installed_writers_for_test();
            if installed.len() <= CACHE {
                return installed;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("idle writers did not retire to the cache size")
}

fn registry_project_path(fixture: &Fixture) -> String {
    fixture
        .controller
        .chats()
        .registry()
        .get_chat(CHAT)
        .unwrap()
        .project_path
}

/// Retires the chat's writer once nothing pins it; a session lease alone must not.
async fn evict_idle(fixture: &Fixture, chat: &str) {
    let key = fixture.store.capture_chat_key(chat).unwrap();
    timeout(WAIT, async {
        while fixture
            .store
            .installed_writers_for_test()
            .iter()
            .any(|id| id == chat)
        {
            fixture.store.evict_if_idle(&key).await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{chat}'s idle writer stayed pinned"));
}

#[tokio::test]
async fn idle_session_chats_retire_writers_to_the_cache_and_rewarm_for_late_output_and_follow_ups()
{
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let (held, captured) = oneshot::channel();
            provider.held_terminal.set(Some(held));
            let fixture = Fixture::open_using(true, provider.clone()).await;
            let mut views = vec![fixture.view.clone()];
            for index in 1..CHATS {
                views.push(add_session_chat(&fixture, &chat_id(index)).await);
            }

            run_turn(&fixture, CHAT, &views[0], "first").await;
            let late = timeout(WAIT, captured).await.unwrap().unwrap();
            late.finish().unwrap();
            wait_for_rows(&fixture, CHAT, |rows| run_ends(rows) == 1).await;
            for (index, view) in views.iter().enumerate().skip(1) {
                let chat = chat_id(index);
                run_turn(&fixture, &chat, view, "first").await;
                wait_for_rows(&fixture, &chat, |rows| run_ends(rows) == 1).await;
            }

            assert!(settle_to_cache(&fixture).await.len() <= CACHE);
            let follow_up = chat_id(1);
            evict_idle(&fixture, &follow_up).await;
            evict_idle(&fixture, CHAT).await;

            // The session producer outlived its turn; its late output warms the evicted writer.
            assert!(
                !fixture
                    .store
                    .installed_writers_for_test()
                    .iter()
                    .any(|id| id == CHAT)
            );
            late.rows("Synthetic late output").unwrap();
            wait_for_rows(&fixture, CHAT, |rows| {
                rows.last().is_some_and(|row| {
                    matches!(&row.data, LedgerRowData::ProviderRow {
                        message: ChatMessage::Assistant(message),
                    } if message.content == "Synthetic late output")
                })
            })
            .await;

            run_turn(&fixture, &follow_up, &views[1], "second").await;
            wait_for_rows(&fixture, &follow_up, |rows| run_ends(rows) == 2).await;
            assert!(settle_to_cache(&fixture).await.len() <= CACHE);
            fixture.close().await;
        })
        .await;
}
