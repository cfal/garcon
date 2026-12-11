use garcon_stores::settings::SettingsStore;

use super::*;

const CHATS: &str = "/api/v1/chats";
const NATIVE_CONTENT: &str = "{\"type\":\"message\"}\n";

pub(super) async fn seed(workspace: &Path, native: Option<&Path>) {
    fs::create_dir(workspace).await.unwrap();
    fs::write(
        workspace.join("workspace-version.json"),
        r#"{"version":10}"#,
    )
    .await
    .unwrap();
    fs::write(
        workspace.join("api-provider-assignments.json"),
        r#"{"version":1,"revision":0,"assignments":{}}"#,
    )
    .await
    .unwrap();
    let mut entry = json!({
        "agentId": "claude", "agentSessionId": null, "nativeSession": null,
        "agentOwnershipEpoch": "fixture-epoch", "agentSettingsById": {},
        "projectPath": "/synthetic/project", "model": "", "tags": [],
        "carryOverSegments": [], "nativeSeedReceipt": null,
        "carryOverMigrationQuarantine": null, "pendingPreambleBoundary": null,
        "preambleSelection": {"revision":0,"orderedPreambleIds":[]},
        "parentChatId":null,"lineage":null,
    });
    if let Some(path) = native {
        entry["agentSessionId"] = json!("44444444-4444-4444-8444-444444444444");
        entry["nativeSession"] =
            json!({"ownerId":"claude","schemaVersion":1,"value":{"path":path}});
    }
    fs::write(
        workspace.join("chats.json"),
        json!({"version":6,"sessions":{(CHAT):entry}}).to_string(),
    )
    .await
    .unwrap();
    let settings = open_settings(workspace).await;
    settings
        .set_session_name(CHAT, "Custom title")
        .await
        .unwrap();
    settings
        .ensure_in_normal(&CHAT.parse().unwrap())
        .await
        .unwrap();
}

async fn open_settings(workspace: &Path) -> Rc<SettingsStore> {
    SettingsStore::open(workspace.to_str().unwrap(), Default::default())
        .await
        .unwrap()
}

async fn deleting_chat(query: bool, has_native: bool) {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let native = root.path().join("synthetic-session.jsonl");
            if has_native {
                fs::write(&native, NATIVE_CONTENT).await.unwrap();
            }
            seed(&workspace, has_native.then_some(native.as_path())).await;
            let controller = controller(root.path()).await;
            let address = client_addr(&controller);
            timeout(Duration::from_secs(10), async {
                let (status, reply) = request(address, "GET", CHATS, Value::Null).await;
                assert_eq!(status, 200);
                assert_eq!(reply["sessions"][0]["id"], CHAT);
                assert_eq!(reply["sessions"][0]["title"], "Custom title");
                let (path, body) = if query {
                    (format!("{CHATS}?chatId={CHAT}"), Value::Null)
                } else {
                    (CHATS.to_owned(), json!({"chatId":CHAT}))
                };
                assert_eq!(
                    request(address, "DELETE", &path, body).await,
                    (200, json!({"success":true}))
                );
                let (status, reply) = request(address, "GET", CHATS, Value::Null).await;
                assert_eq!(status, 200);
                assert_eq!(reply["sessions"], json!([]));
            })
            .await
            .unwrap();
            controller.shutdown().await.unwrap();
            let settings = open_settings(&workspace).await;
            assert_eq!(settings.chat_name(CHAT), None);
            let order = settings.snapshot();
            assert!(order.normal_chat_ids.is_empty());
            assert!(order.pinned_chat_ids.is_empty());
            assert!(order.archived_chat_ids.is_empty());
            if has_native {
                assert_eq!(fs::read_to_string(native).await.unwrap(), NATIVE_CONTENT);
            }
        })
        .await;
}

#[tokio::test]
async fn removes_session_name_when_deleting_a_chat() {
    deleting_chat(false, false).await;
}

#[tokio::test]
async fn does_not_delete_provider_native_transcript_files() {
    deleting_chat(false, true).await;
}

#[tokio::test]
async fn keeps_query_chatid_compatibility_when_deleting_a_chat() {
    deleting_chat(true, false).await;
}
