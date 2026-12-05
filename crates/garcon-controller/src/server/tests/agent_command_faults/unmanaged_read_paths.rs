use super::{
    read_fold_matrix::enable_search_and_wait_for_the_index, transcript_publication::Browser, *,
};

const FORK: &str = "1111111111111181";
const PLAIN_START: &str = "1111111111111182";
const TEXT: &str = "legacyreaderfixture";

#[tokio::test]
async fn unmanaged_controller_preserves_read_publish_search_probe_and_creation_paths() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            assert!(!fixture.ledger.has_managed_lifecycle());
            let mut browser = Browser::connect(&fixture.controller).await;
            timeout(WAIT, async {
                browser.send(json!({
                    "type": "chat-subscribe", "chatId": CHAT, "clientRequestId": "legacy-reader",
                    "transcriptViewId": fixture.view.as_str(), "afterOrdinal": 1,
                })).await;
                let subscribed = browser.next_matching(&["chat-subscribed", "client-request-error"]).await;
                assert_eq!(subscribed["type"], "chat-subscribed", "{subscribed}");

                fixture.publish(TEXT);
                let row = browser.next_matching(&["chat-messages"]).await;
                assert_eq!(row["chatId"], CHAT);
                assert_eq!(row["messages"][0]["message"]["content"], TEXT);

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
                let (status, _, start) = fixture.http("POST", "start", json!({
                    "origin": "interactive", "clientRequestId": "legacy-start", "clientMessageId": "legacy-message",
                    "chatId": PLAIN_START, "agentId": AGENT, "projectPath": fixture._root.path(),
                    "model": MODEL, "agentSettings": settings(), "command": "Synthetic start",
                })).await;
                assert_eq!(status, 202, "{start}");
                assert_eq!(start["chatId"], PLAIN_START);

                fixture.publish(START);
                loop {
                    let notice = browser.next_matching(&["chat-messages"]).await;
                    if notice["chatId"] == CHAT && notice["messages"].as_array().unwrap().iter()
                        .any(|row| row["message"]["detail"]["type"] == "agent-start-outcome")
                    {
                        break;
                    }
                }
                assert!(fixture.store.current_rows(CHAT).unwrap().iter().any(|row|
                    notice_value(row).is_some_and(|value| value["type"] == "agent-start-outcome")));
            }).await.expect("An unmanaged reader, observer, or command did not settle.");
            fixture.close().await;
        })
        .await;
}
