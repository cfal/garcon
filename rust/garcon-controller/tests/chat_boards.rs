use std::{collections::BTreeMap, net::SocketAddr, rc::Rc, time::Duration};

use garcon_contract::{
    chat_boards::{ChatBoardCatalog, ChatBoardInvalidationReason, CreateChatBoardResponse},
    ws_events::{ServerWsMessage, parse_server_ws_message},
};
use garcon_controller::{
    config::{ConfigEnvironment, parse_server_config},
    server::{Controller, UnavailableLocalExecutor},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::LocalSet,
};

#[tokio::test]
async fn broadcasts_board_revision_after_persisting_the_catalog() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("workspace");
            let args = [
                "--port=0".to_string(),
                "--bind-address=0.0.0.0".to_string(),
                format!("--config-dir={}", root.path().join("config").display()),
                format!("--workspace-dir={}", workspace.display()),
            ];
            let mut config = parse_server_config(
                &args,
                &ConfigEnvironment {
                    variables: &BTreeMap::new(),
                    server_root: "/fixture",
                    process_home: "/fixture/home",
                },
            )
            .unwrap();
            config.auth_disabled = true;
            let controller = Controller::start(config, Rc::new(UnavailableLocalExecutor))
                .await
                .unwrap();
            let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut ws = TcpStream::connect(address).await.unwrap();
                ws.write_all(b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")
                    .await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(ws.read_u8().await.unwrap());
                }
                assert!(head.starts_with(b"HTTP/1.1 101 "));

                let mut http = TcpStream::connect(address).await.unwrap();
                let body = r#"{"name":"Board","expectedRevision":0}"#;
                http.write_all(format!(
                    "POST /api/v1/chat-boards HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len(),
                ).as_bytes()).await.unwrap();
                let mut reply = String::new();
                http.read_to_string(&mut reply).await.unwrap();
                let (head, body) = reply.split_once("\r\n\r\n").unwrap();
                assert!(head.starts_with("HTTP/1.1 201 "), "{reply}");
                let created: CreateChatBoardResponse = garcon_js::json::from_str(body).unwrap();

                assert_eq!(ws.read_u8().await.unwrap(), 0x81);
                let size = ws.read_u8().await.unwrap() as usize;
                assert!(size < 126);
                let mut frame = vec![0; size];
                ws.read_exact(&mut frame).await.unwrap();
                let frame = garcon_js::json::from_slice(&frame).unwrap();
                let Some(ServerWsMessage::ChatBoardsInvalidated(invalidated)) =
                    parse_server_ws_message(&frame).unwrap()
                else {
                    panic!("expected chat board invalidation, got {frame}");
                };
                assert_eq!(invalidated.revision, created.response.catalog.revision);
                assert_eq!(invalidated.reason, ChatBoardInvalidationReason::Created);
                let disk = fs::read(workspace.join("chat-boards.json")).await.unwrap();
                let disk: ChatBoardCatalog = garcon_js::json::from_slice(&disk).unwrap();
                assert_eq!(disk, created.response.catalog);
            }).await.unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}
