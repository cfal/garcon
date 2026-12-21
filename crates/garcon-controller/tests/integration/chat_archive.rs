use std::{path::Path, time::Duration};

use garcon_contract::ws_events::{EventKey, ServerWsMessage};
use serde_json::{Value, json};
use tokio::{fs, task::LocalSet, time::timeout};

use super::catalog_routes::{
    client_addr, controller, next_event, ping, read_json, request, subscription,
};

pub(super) const CHAT: &str = "1000000000000001";

pub(super) async fn seed_files(root: &Path, fixture: &str) {
    let files: Value = garcon_js::json::from_str(fixture).unwrap();
    fs::create_dir(root.join("workspace")).await.unwrap();
    for (path, value) in files.as_object().unwrap() {
        fs::write(root.join(path), value.to_string()).await.unwrap();
    }
}

#[tokio::test]
async fn publishes_archive_invalidations_after_save_and_only_on_change() {
    timeout(
        Duration::from_secs(10),
        LocalSet::new().run_until(async {
            let root = tempfile::tempdir().unwrap();
            seed_files(root.path(), include_str!("../fixtures/chat-archive.json")).await;
            let controller = controller(root.path()).await;
            let address = client_addr(&controller);
            let mut ws = subscription(address).await;
            let path = "/api/v1/chats/archive";
            let settings = root.path().join("workspace/project-settings.json");
            for (method, archived, changed) in [
                ("PUT", true, true),
                ("PUT", true, false),
                ("PUT", false, true),
                ("PUT", false, false),
                ("POST", true, true),
            ] {
                let toggle = method == "POST";
                let (status, reply) = if toggle {
                    request(address, "POST", path, json!({"chatId":CHAT})).await
                } else {
                    request(
                        address,
                        "PUT",
                        path,
                        json!({"chatId":CHAT,"isArchived":archived}),
                    )
                    .await
                };
                assert_eq!(status, 200, "{reply}");
                if toggle {
                    assert_eq!(reply, json!({"success":true,"isArchived":true}));
                } else {
                    assert_eq!(reply["changed"], changed, "{reply}");
                }
                ping(&mut ws, "archive").await;
                let mut events = Vec::new();
                loop {
                    match next_event(
                        &mut ws,
                        &[EventKey::ChatListRefreshRequested, EventKey::WsPong],
                    )
                    .await
                    {
                        ServerWsMessage::ChatListRefreshRequested(event)
                            if event.chat_id.as_deref() == Some(CHAT) =>
                        {
                            assert_eq!(
                                serde_json::to_value(event.reason).unwrap(),
                                "archive-toggled"
                            );
                            let saved = read_json(&settings).await;
                            assert_eq!(
                                saved["archivedChatIds"],
                                if archived { json!([CHAT]) } else { json!([]) }
                            );
                            assert_eq!(saved["pinnedChatIds"], json!([]));
                            events.push(event);
                        }
                        ServerWsMessage::Session(_) => break,
                        _ => {}
                    }
                }
                assert_eq!(events.len(), usize::from(changed));
            }
            let (status, reply) = request(
                address,
                "POST",
                "/api/v1/chats/read",
                json!({"entries":[{"chatId":CHAT}]}),
            )
            .await;
            assert_eq!(status, 200, "{reply}");
            let ServerWsMessage::ChatReadUpdatedV1(event) =
                next_event(&mut ws, &[EventKey::ChatReadUpdatedV1]).await
            else {
                panic!("expected a read update");
            };
            assert_eq!(event.chat_id, CHAT);
            assert_eq!(
                reply,
                json!({"success":true,"results":[{"chatId":CHAT,"lastReadAt":event.last_read_at}]})
            );
            drop(ws);
            controller.shutdown().await.unwrap();
        }),
    )
    .await
    .unwrap();
}
