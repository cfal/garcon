use serde_json::json;
use tokio::sync::Notify;

use super::*;

#[derive(Default)]
pub(crate) struct RecordingTelegram {
    updates: RefCell<Value>,
    messages: RefCell<Vec<Value>>,
    delivered: Notify,
}

impl RecordingTelegram {
    pub(crate) fn install() -> Rc<Self> {
        let transport = Rc::new(Self::default());
        NEXT_TRANSPORT.with_borrow_mut(|next| *next = Some(transport.clone()));
        transport
    }

    pub(crate) fn answer_updates(&self, updates: Value) {
        self.updates.replace(updates);
    }

    pub(crate) fn count(&self) -> usize {
        self.messages.borrow().len()
    }

    pub(crate) async fn first_message(&self) -> Value {
        loop {
            if let Some(message) = self.messages.borrow().first().cloned() {
                return message;
            }
            self.delivered.notified().await;
        }
    }
}

#[async_trait(?Send)]
impl Transport for RecordingTelegram {
    async fn post(&self, url: String, body: Vec<u8>, _: Option<Instant>) -> Result<Reply> {
        let result = match url.rsplit('/').next() {
            Some("getMe") => json!({"id":123,"username":"Garcon_bot","first_name":"Garcon"}),
            Some("getUpdates") => self.updates.borrow().clone(),
            Some("sendMessage") => {
                self.messages
                    .borrow_mut()
                    .push(garcon_js::json::from_slice(&body)?);
                self.delivered.notify_one();
                Value::Null
            }
            method => panic!("unexpected Telegram method: {method:?}"),
        };
        Ok(Reply {
            status: 200,
            body: Box::pin(async move { Ok(json!({ "ok": true, "result": result }).to_string()) }),
        })
    }
}
