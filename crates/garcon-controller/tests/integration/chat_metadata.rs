use std::time::Duration;

use garcon_contract::ws_events::{EventKey, ServerWsMessage};
use serde_json::{Value, json};
use tokio::{task::LocalSet, time::timeout};

use super::{
    catalog_routes::{client_addr, controller, next_event, ping, read_json, request, subscription},
    chat_archive::{CHAT, seed_files},
};

#[tokio::test]
async fn publishes_tag_and_parent_invalidations_only_after_a_changed_save() {
    timeout(Duration::from_secs(10), LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        seed_files(root.path(), include_str!("../fixtures/chat-metadata.json")).await;
        let controller = controller(root.path()).await;
        let address = client_addr(&controller);
        let mut ws = subscription(address).await;
        let registry = root.path().join("workspace/chats.json");
        let lineage = read_json(&registry).await["sessions"][CHAT]["lineage"].clone();
        assert_eq!(lineage["sourceChatId"], "1000000000000003");
        let parent = "1000000000000002";
        let cases = [
            ("PUT", "tags", json!({"tags":["todo"]}), 200, Some(("tags-updated", "tags", json!(["todo"])))),
            ("PUT", "tags", json!({"tags":["todo"]}), 200, None),
            ("PATCH", "tags", json!({"expectedTags":[],"tags":["other"]}), 409, None),
            ("PATCH", "tags", json!({"expectedTags":["todo"],"tags":["todo","triage"]}), 200, Some(("tags-updated", "tags", json!(["todo","triage"])))),
            ("PATCH", "tags/delta", json!({"removeTags":["triage"]}), 200, Some(("tags-updated", "tags", json!(["todo"])))),
            ("POST", "tag-transition", json!({
                "boardId":"11111111-1111-4111-8111-111111111111",
                "sourceColumnId":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "target":{"kind":"column","columnId":"cccccccc-cccc-4ccc-8ccc-cccccccccccc"},
                "expectedCatalogRevision":3,"expectedTags":["todo"]
            }), 200, Some(("tags-updated", "tags", json!(["done"])))),
            ("PUT", "parent", json!({"parentChatId":parent}), 200, Some(("parent-updated", "parentChatId", json!(parent)))),
            ("PUT", "parent", json!({"parentChatId":parent}), 200, None),
            ("PUT", "parent", json!({"parentChatId":CHAT}), 409, None),
            ("PUT", "parent", json!({"parentChatId":null}), 200, Some(("parent-updated", "parentChatId", Value::Null))),
        ];
        for (method, path, mut payload, status, expected) in cases {
            payload["chatId"] = json!(CHAT);
            let (actual, reply) = request(address, method, &format!("/api/v1/chats/{path}"), payload).await;
            assert_eq!(status, actual, "{method} {path}: {reply}");
            if status == 200 && expected.is_none() {
                assert_eq!(reply["changed"], false, "{reply}");
            }

            ping(&mut ws, "metadata").await;
            let mut seen = 0;
            loop {
                match next_event(&mut ws, &[EventKey::ChatListRefreshRequested, EventKey::WsPong]).await {
                    ServerWsMessage::ChatListRefreshRequested(event) => {
                        let reason = serde_json::to_value(event.reason).unwrap();
                        if !matches!(reason.as_str(), Some("tags-updated" | "parent-updated")) {
                            continue;
                        }
                        let (expected_reason, key, value) = expected.as_ref().unwrap_or_else(|| {
                            panic!("unexpected {reason} for {method} {path}")
                        });
                        assert_eq!(&reason, expected_reason);
                        assert_eq!(event.chat_id.as_deref(), Some(CHAT));
                        let saved = read_json(&registry).await;
                        assert_eq!(&saved["sessions"][CHAT][key], value);
                        assert_eq!(saved["sessions"][CHAT]["lineage"], lineage);
                        seen += 1;
                    }
                    ServerWsMessage::Session(_) => break,
                    _ => {}
                }
            }
            assert_eq!(seen, usize::from(expected.is_some()), "{method} {path}");
        }
        let (status, reply) = request(address, "GET", &format!("/api/v1/chats/tags?chatId={CHAT}"), Value::Null).await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(reply, json!({"success":true,"chatId":CHAT,"tags":["done"]}));
        drop(ws);
        controller.shutdown().await.unwrap();
    })).await.unwrap();
}
