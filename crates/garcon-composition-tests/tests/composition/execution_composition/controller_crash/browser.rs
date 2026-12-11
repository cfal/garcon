use futures::{SinkExt, StreamExt};
use garcon_contract::ws_requests::{ChatReloadRequest, ChatSubscribeRequest};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use super::{CHAT, Controller, TcpStream, Value};

pub(super) struct Browser(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Browser {
    pub(crate) async fn connect(controller: &Controller) -> Self {
        let (socket, _) = connect_async(format!("ws://127.0.0.1:{}/ws", controller.port))
            .await
            .unwrap();
        Self(socket)
    }

    pub(crate) async fn request(&mut self, id: &str, body: Value) -> Value {
        self.0
            .send(Message::Text(serde_json::to_string(&body).unwrap().into()))
            .await
            .unwrap();
        loop {
            let value = self.next_event().await;
            if value["clientRequestId"] == id && value["type"] != "chat-reload-progress" {
                return value;
            }
        }
    }

    pub(crate) async fn next_event(&mut self) -> Value {
        loop {
            match self
                .0
                .next()
                .await
                .expect("controller WebSocket closed")
                .unwrap()
            {
                Message::Text(text) => return garcon_js::json::from_str(&text).unwrap(),
                Message::Close(frame) => panic!("controller closed WebSocket: {frame:?}"),
                _ => {}
            }
        }
    }

    pub(crate) async fn reload(&mut self, id: &str) -> Value {
        let body = ChatReloadRequest::new(Some(id.into()), Some(CHAT.into()));
        self.request(id, serde_json::to_value(body).unwrap()).await
    }

    pub(crate) async fn replay(
        &mut self,
        id: &str,
        view: &str,
        after: u64,
        through: Option<u64>,
    ) -> Value {
        let body = ChatSubscribeRequest::new(
            Some(id.into()),
            Some(CHAT.into()),
            view.into(),
            after,
            through,
        );
        let reply = self.request(id, serde_json::to_value(body).unwrap()).await;
        assert_eq!(reply["type"], "chat-subscribed", "{reply}");
        assert_eq!(reply["transcriptViewId"], view);
        reply
    }
}
