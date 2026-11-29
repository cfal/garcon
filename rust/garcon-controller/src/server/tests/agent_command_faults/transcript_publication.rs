use std::net::Ipv4Addr;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::*;
use crate::chat_surface::StartedChatSurface;

pub(super) struct Browser(TcpStream);

impl Browser {
    pub(super) async fn connect(controller: &Controller) -> Self {
        let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, controller.address.port()))
            .await
            .unwrap();
        let mut browser = Self(socket);
        browser
            .0
            .write_all(
                concat!(
                    "GET /fixture/ws HTTP/1.1\r\nHost: localhost\r\n",
                    "Upgrade: websocket\r\nConnection: Upgrade\r\n",
                    "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n",
                    "Sec-WebSocket-Version: 13\r\n\r\n",
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(browser.0.read_u8().await.unwrap());
        }
        assert!(headers.starts_with(b"HTTP/1.1 101 "));
        browser
    }

    pub(super) async fn send(&mut self, value: Value) {
        let payload = serde_json::to_vec(&value).unwrap();
        let len = u8::try_from(payload.len()).unwrap();
        assert!(len < 126);
        let mask = [1, 2, 3, 4];
        let mut frame = vec![0x81, 0x80 | len];
        frame.extend(mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        self.0.write_all(&frame).await.unwrap();
    }

    async fn receive(&mut self) -> Value {
        assert_eq!(self.0.read_u8().await.unwrap(), 0x81);
        let length = match self.0.read_u8().await.unwrap() {
            126 => usize::from(self.0.read_u16().await.unwrap()),
            127 => usize::try_from(self.0.read_u64().await.unwrap()).unwrap(),
            n => usize::from(n),
        };
        let mut payload = vec![0; length];
        self.0.read_exact(&mut payload).await.unwrap();
        garcon_js::json::from_slice(&payload).unwrap()
    }

    pub(super) async fn next_matching(&mut self, types: &[&str]) -> Value {
        loop {
            let event = self.receive().await;
            if types.contains(&event["type"].as_str().unwrap()) {
                return event;
            }
        }
    }

    async fn ping(&mut self, request_id: &str) {
        self.send(json!({"type":"ws-ping","clientRequestId":request_id,"sentAt":0}))
            .await;
        let pong = self
            .next_matching(&["ws-pong", "chat-list-refresh-requested"])
            .await;
        assert_eq!(pong["type"], "ws-pong", "{pong}");
        assert_eq!(pong["clientRequestId"], request_id);
    }
}

#[tokio::test]
async fn reload_replies_between_view_replacement_and_activity_on_the_requesting_socket() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            // Cross the ledger read page boundary so replacement fanout yields.
            *fixture.provider.history.borrow_mut() = (0..1_001)
                .map(|i| imported("assistant-message", AT, &format!("Synthetic row {i}")))
                .collect();
            timeout(WAIT, async {
                let mut browser = Browser::connect(&fixture.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"attach","sentAt":0}))
                    .await;
                browser.next_matching(&["ws-pong"]).await;
                fixture.publish("Before replacement");
                browser
                    .send(json!({"type":"chat-reload","chatId":CHAT,"clientRequestId":"reload"}))
                    .await;

                let types = [
                    "chat-messages",
                    "chat-transcript-replaced",
                    "chat-reloaded",
                    "chat-activity-updated",
                    "client-request-error",
                ];
                let rows = browser.next_matching(&types).await;
                assert_eq!(rows["type"], "chat-messages", "{rows}");
                assert_eq!(rows["transcriptViewId"], fixture.view.as_str());
                let replacement = browser.next_matching(&types).await;
                assert_eq!(
                    replacement["type"], "chat-transcript-replaced",
                    "{replacement}"
                );
                let reply = browser.next_matching(&types).await;
                assert_eq!(reply["type"], "chat-reloaded", "{reply}");
                assert_eq!(reply["clientRequestId"], "reload");
                assert_eq!(replacement["chatId"], CHAT);
                assert_eq!(
                    replacement["previousTranscriptViewId"],
                    fixture.view.as_str()
                );
                assert_eq!(replacement["transcriptViewId"], reply["transcriptViewId"]);
                assert_ne!(reply["transcriptViewId"], fixture.view.as_str());
                let activity = browser.next_matching(&types).await;
                assert_eq!(activity["type"], "chat-activity-updated", "{activity}");
                assert_eq!(activity["chatId"], CHAT);
                assert_eq!(activity.get("activityStatus"), Some(&Value::Null));
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn invalidates_the_browser_list_once_after_paced_startup_metadata_repair_completes() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            fixture.publish("Repaired preview");
            let Fixture { controller, provider, _root: root, .. } = fixture;
            controller.shutdown().await.unwrap();

            let mut config = config(root.path());
            config.auth_disabled = true;
            let base = root.path().to_str().unwrap().to_owned();
            config.project_base_path = base.clone();
            let (release, hold) = oneshot::channel();
            StartedChatSurface::hold_next_startup_repair(hold);
            let controller = Controller::start(config, Rc::new(Local::new(base, &provider)))
                .await
                .unwrap();
            timeout(WAIT, async {
                let mut browser = Browser::connect(&controller).await;
                browser.ping("before-repair").await;
                assert_ne!(last_preview(&controller).await, "Repaired preview");
                release.send(()).unwrap();
                let event = browser.next_matching(&["chat-list-refresh-requested"]).await;
                assert_eq!(event, json!({"type":"chat-list-refresh-requested","reason":"metadata-repaired","chatId":null}));
                assert_eq!(last_preview(&controller).await, "Repaired preview");
                browser.ping("after-repair").await;
            })
            .await
            .unwrap();
            controller.shutdown().await.unwrap();
        })
        .await;
}

async fn last_preview(controller: &Controller) -> Value {
    let (status, body) = super::super::get_fixture_route(controller, "/api/v1/chats").await;
    assert!(status.starts_with("HTTP/1.1 200 "), "{status}: {body}");
    let data = garcon_js::json::parse(&body).unwrap();
    assert_eq!(data["sessions"][0]["id"], CHAT);
    data["sessions"][0]["preview"]["lastMessage"].clone()
}
