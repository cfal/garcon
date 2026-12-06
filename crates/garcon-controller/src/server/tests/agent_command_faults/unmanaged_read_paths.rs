use super::{
    read_fold_matrix::enable_search_and_wait_for_the_index, transcript_publication::Browser, *,
};

const FORK: &str = "1111111111111181";
const PLAIN_START: &str = "1111111111111182";
const TEXT: &str = "legacyreaderfixture";
const LIVE: &str = "Synthetic live reply";
const SNAPSHOT_START: &str = r#"<garcon-start-agent ref="task" fork="true" async="true" agent="test" model="synthetic-model" title="Synthetic task">Synthetic task.</garcon-start-agent>"#;

#[tokio::test]
async fn unmanaged_controller_preserves_read_publish_search_probe_and_creation_paths() {
    LocalSet::new()
        .run_until(async {
            let mut resources = ControllerResources::default();
            resources.startup_observer.store_constructor = Some(Box::new(TranscriptLedgerStore::new));
            let fixture = Fixture::open_with_resources(
                tempfile::tempdir().unwrap(), true, Rc::new(Provider::default()), None, None, resources,
            ).await;
            assert!(!fixture.ledger.has_managed_lifecycle());
            fixture.publish(TEXT);
            let mut browser = Browser::connect(&fixture.controller).await;
            timeout(WAIT, async {
                browser.send(json!({
                    "type": "chat-subscribe", "chatId": CHAT, "clientRequestId": "legacy-reader",
                    "transcriptViewId": fixture.view.as_str(), "afterOrdinal": 1,
                })).await;
                let subscribed = browser.next_matching(&["chat-subscribed", "client-request-error"]).await;
                assert_eq!(subscribed["type"], "chat-subscribed", "{subscribed}");
                assert_eq!(subscribed["messages"][0]["message"]["content"], TEXT);

                fixture.publish(LIVE);
                let row = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(row["chatId"], CHAT);
                assert_eq!(row["messages"][0]["message"]["content"], LIVE);

                fixture.provider.native_at.set(Some(RESULT_AT));
                let (status, _, page) = fixture.http(
                    "GET", &format!("messages?chatId={CHAT}&purpose=activation"), Value::Null,
                ).await;
                assert_eq!(status, 200, "{page}");
                assert_eq!(page["transcriptViewId"], fixture.view.as_str());
                assert!(page["messages"].as_array().unwrap().iter().any(|row| row["message"]["content"] == TEXT));
                fixture.provider.probed.notified().await;
                let drift = browser.next_matching(&["chat-operational-notice"]).await;
                assert_eq!(drift["chatId"], CHAT);

                enable_search_and_wait_for_the_index(&fixture, &mut browser).await;
                let (status, _, results) = fixture.http("POST", "search", json!({
                    "query": TEXT, "chatIds": [CHAT],
                })).await;
                assert_eq!(status, 200, "{results}");
                assert_eq!(results["results"][0]["chatId"], CHAT);
                assert_eq!(results["results"][0]["matchedMessageCount"], 1);

                let (status, _, fork) = fixture.http("POST", "fork", json!({
                    "sourceChatId": CHAT, "chatId": FORK, "allowHandoffFork": true,
                })).await;
                assert_eq!(status, 200, "{fork}");
                assert_eq!(fork["chat"]["id"], FORK);

                let (entered, launched) = oneshot::channel();
                fixture.provider.start.set(Some(entered));
                let (status, _, start) = fixture.http("POST", "start", json!({
                    "origin": "interactive", "clientRequestId": "legacy-start", "clientMessageId": "legacy-message",
                    "chatId": PLAIN_START, "agentId": AGENT, "projectPath": fixture._root.path(),
                    "model": MODEL, "agentSettings": settings(), "command": "Synthetic start",
                })).await;
                assert_eq!(status, 202, "{start}");
                assert_eq!(start["chatId"], PLAIN_START);
                assert_eq!(launched.await.unwrap().chat, PLAIN_START);

                let (entered, launched) = oneshot::channel();
                fixture.provider.start.set(Some(entered));
                fixture.publish(SNAPSHOT_START);
                let (ordinal, detail) = loop {
                    let notice = browser.next_matching(&["chat-messages"]).await;
                    if notice["chatId"] == CHAT
                        && let Some(row) = notice["messages"].as_array().unwrap().iter().find(|row| {
                            let detail = &row["message"]["detail"];
                            detail["type"] == "agent-start-outcome" && detail["ref"] == "task"
                        })
                    {
                        break (row["ordinal"].as_u64().unwrap(), row["message"]["detail"].clone());
                    }
                };
                assert_eq!(detail["status"], "accepted", "{detail}");
                assert_eq!(detail["requestViewId"], fixture.view.as_str());
                let rows = fixture.store.current_rows(CHAT).unwrap();
                let result = rows.iter().find(|row| row.ordinal == ordinal).unwrap();
                let rendered = garcon_ledger::presentation::ledger_row_to_message(CHAT, result).unwrap();
                assert_eq!(serde_json::to_value(rendered).unwrap()["detail"], detail);
                let child_id = launched.await.unwrap().chat;
                assert_eq!(detail["chatId"], child_id);
                let child = fixture.controller.chats().registry().get_chat(&child_id).unwrap();
                let lineage = child.lineage.unwrap();
                assert_eq!(lineage.source_chat_id.as_str(), CHAT);
                assert_eq!(lineage.transcript_view_id, fixture.view.as_str());
                assert_eq!(Some(lineage.ordinal), detail["requestOrdinal"].as_u64());
                assert!(fixture.store.current_rows(&child_id).unwrap().iter().any(|row|
                    garcon_ledger::projection::message_for_conversation_row(row)
                        .is_some_and(|message| serde_json::to_value(message).unwrap()["content"] == TEXT)));
            }).await.expect("An unmanaged reader, observer, or command did not settle.");
            fixture.close().await;
        })
        .await;
}
