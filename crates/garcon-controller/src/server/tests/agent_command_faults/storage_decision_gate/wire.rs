use std::net::SocketAddr;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::{super::transcript_publication::Browser, *};

#[derive(Clone)]
pub(super) struct Client {
    address: SocketAddr,
    token: String,
}

impl Client {
    pub(super) async fn register(address: SocketAddr) -> Self {
        Self::authenticate(address, "auth/register").await
    }

    pub(super) async fn login(address: SocketAddr) -> Self {
        Self::authenticate(address, "auth/login").await
    }

    async fn authenticate(address: SocketAddr, route: &str) -> Self {
        let mut client = Self {
            address,
            token: String::new(),
        };
        let response = client
            .request(
                "POST",
                route,
                json!({
                    "username": "storage-gate", "password": "synthetic-gate-password",
                }),
            )
            .await;
        client.token = response["token"]
            .as_str()
            .expect("authentication returned no token")
            .into();
        client
    }

    pub(super) async fn request(&self, method: &str, route: &str, body: Value) -> Value {
        let (status, reply) = self.exchange(method, route, body).await;
        assert_eq!(status, 200, "{method} {route}: {reply}");
        reply
    }

    pub(super) async fn exchange(&self, method: &str, route: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let auth = if self.token.is_empty() {
            String::new()
        } else {
            format!("Authorization: Bearer {}\r\n", self.token)
        };
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        stream.set_nodelay(true).unwrap();
        let request = format!(
            "{method} /fixture/api/v1/{route} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len(),
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        let (head, data) = response
            .split_once("\r\n\r\n")
            .expect("incomplete HTTP response");
        let status = head
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, garcon_js::json::from_str(data).unwrap())
    }

    pub(super) async fn socket(&self) -> Browser {
        Browser::connect_at(self.address, Some(&self.token)).await
    }

    pub(super) async fn subscribe(&self, chat: &str, view: &str, after: u64) -> Browser {
        let mut browser = self.socket().await;
        browser
            .send(json!({
                "type": "chat-subscribe", "chatId": chat, "clientRequestId": "subscribed",
                "transcriptViewId": view, "afterOrdinal": after,
            }))
            .await;
        let event = browser
            .next_matching(&["chat-subscribed", "client-request-error"])
            .await;
        assert_eq!(event["type"], "chat-subscribed", "{event}");
        assert_eq!(event["chatId"], chat);
        assert_eq!(event["clientRequestId"], "subscribed");
        browser
    }

    pub(super) async fn append(&self, chat: &str, view: &str, id: &str) -> u64 {
        self.append_attempt(chat, view, id)
            .await
            .expect("warm append was refused")
    }

    pub(super) async fn append_attempt(&self, chat: &str, view: &str, id: &str) -> Option<u64> {
        let (status, reply) = self.append_reply(chat, view, id).await;
        if status == 503 && reply["errorCode"] == "TRANSCRIPT_WORK_BUSY" {
            assert_eq!(reply["retryable"], true);
            return None;
        }
        assert_eq!(status, 200, "POST chats/rows: {reply}");
        assert_eq!(reply["status"], "appended", "{reply}");
        assert_eq!(reply["chatId"], chat);
        assert_eq!(reply["transcriptViewId"], view);
        assert_eq!(reply["clientMessageId"], id);
        Some(reply["ordinal"].as_u64().unwrap())
    }

    pub(super) async fn append_reply(&self, chat: &str, view: &str, id: &str) -> (u16, Value) {
        self.exchange("POST", "chats/rows", json!({
            "chatId": chat, "transcriptViewId": view, "clientRequestId": id, "clientMessageId": id,
            "presentation": { "style": "notice" }, "format": "plain", "disclosure": "expanded", "content": row_content(id),
        })).await
    }
}

pub(super) fn row_content(id: &str) -> String {
    format!("Synthetic storage gate row {id}. {}", "x".repeat(768))
}

pub(super) fn check_frame<'a>(event: &'a Value, chat: &str, view: &str, ordinal: u64) -> &'a str {
    assert_eq!(event["chatId"], chat);
    assert_eq!(event["transcriptViewId"], view);
    assert_eq!(event["firstOrdinal"], ordinal);
    assert_eq!(event["lastOrdinal"], ordinal);
    assert_eq!(event["messages"].as_array().unwrap().len(), 1);
    assert_eq!(event["messages"][0]["ordinal"], ordinal);
    event["messages"][0]["message"]["content"].as_str().unwrap()
}

pub(super) fn verify_rows(db: &rusqlite::Connection, view: &str, rows: &[(u64, String)]) {
    garcon_ledger::ledger_inspection::attach_tail_rows(db).unwrap();
    let mut statement = db
        .prepare("SELECT client_message_id FROM ledger_rows WHERE view_id = ? AND ordinal = ?")
        .unwrap();
    for (ordinal, id) in rows {
        let found: String = statement
            .query_row((view, i64::try_from(*ordinal).unwrap()), |row| row.get(0))
            .unwrap();
        assert_eq!(&found, id);
    }
}
