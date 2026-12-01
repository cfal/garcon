use std::{net::SocketAddr, path::PathBuf, rc::Rc, time::Duration};

use garcon_base::workspace_lease::WORKSPACE_LOCK_NAME;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    task::LocalSet,
    time::timeout,
};

use super::{Controller, UnavailableLocalExecutor, add_chat, config};

const CHAT: &str = "1787000000000001";
const PARENT: &str = "1787000000000002";

pub(super) async fn start_with_http_chats(
    chats: &[&str],
) -> (tempfile::TempDir, PathBuf, Controller) {
    let root = tempfile::tempdir().unwrap();
    let mut config = config(root.path());
    config.auth_disabled = true;
    let workspace = PathBuf::from(&config.workspace_dir);
    let controller = Controller::start(config, Rc::new(UnavailableLocalExecutor))
        .await
        .unwrap();
    for chat in chats {
        add_chat(&controller.chats().registry(), chat);
    }
    (root, workspace, controller)
}

async fn assert_late_body_is_refused(method: &str, path: &str, body: Value) {
    LocalSet::new()
        .run_until(async {
            let (_root, workspace, mut controller) = start_with_http_chats(&[CHAT, PARENT]).await;
            let body = body.to_string();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            let mut client = BufReader::new(TcpStream::connect(address).await.unwrap());
            client
                .write_all(
                    format!(
                        "{method} /fixture/api/v1{path} HTTP/1.1\r\nHost: localhost\r\n\
                         Content-Type: application/json\r\nContent-Length: {}\r\n\
                         Expect: 100-continue\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            // Hyper sends Continue only after the admitted handler polls the body.
            let mut header = String::new();
            timeout(Duration::from_secs(3), async {
                client.read_line(&mut header).await.unwrap();
                client.read_line(&mut header).await.unwrap();
            })
            .await
            .unwrap();
            assert_eq!(header, "HTTP/1.1 100 Continue\r\n\r\n");

            // Hold the listener open at the point between chat disposal and listener stop.
            controller.shutting_down.set(true);
            let surface = controller.resources.chats.take().unwrap();
            let quiesced = surface.quiesce_execution();
            surface.dispose(quiesced).await.unwrap();
            let chats_file = workspace.join("chats.json");
            let settings_file = workspace.join("project-settings.json");
            let chats_before = tokio::fs::read(&chats_file).await.unwrap();
            let settings_before = tokio::fs::read(&settings_file).await.ok();

            client.write_all(body.as_bytes()).await.unwrap();
            let mut response = String::new();
            timeout(Duration::from_secs(3), client.read_to_string(&mut response))
                .await
                .unwrap()
                .unwrap();
            controller.shutdown().await.unwrap();

            assert!(response.starts_with("HTTP/1.1 503 "), "{response}");
            let (_, body) = response.split_once("\r\n\r\n").unwrap();
            assert_eq!(
                garcon_js::json::parse(body).unwrap()["errorCode"],
                "SERVER_SHUTTING_DOWN"
            );
            assert_eq!(tokio::fs::read(chats_file).await.unwrap(), chats_before);
            assert_eq!(tokio::fs::read(settings_file).await.ok(), settings_before);
            assert!(!workspace.join(WORKSPACE_LOCK_NAME).exists());
        })
        .await;
}

#[tokio::test]
async fn shutdown_refuses_tag_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/chats/tags",
        json!({"chatId": CHAT, "tags": ["late"]}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_parent_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/chats/parent",
        json!({"chatId": CHAT, "parentChatId": PARENT}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_delete_body_released_after_chat_disposal() {
    assert_late_body_is_refused("DELETE", "/chats", json!({"chatId": CHAT})).await;
}

#[tokio::test]
async fn shutdown_refuses_order_toggle_body_released_after_chat_disposal() {
    assert_late_body_is_refused("POST", "/chats/pin", json!({"chatId": CHAT})).await;
}

#[tokio::test]
async fn shutdown_refuses_order_state_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/chats/pin",
        json!({"chatId": CHAT, "isPinned": true}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_session_name_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/app/session-name",
        json!({"chatId": CHAT, "title": "Late title"}),
    )
    .await;
}

#[tokio::test]
async fn shutdown_refuses_app_settings_body_released_after_chat_disposal() {
    assert_late_body_is_refused(
        "PUT",
        "/app/settings",
        json!({"paths": {"lastDir": "/late"}}),
    )
    .await;
}
