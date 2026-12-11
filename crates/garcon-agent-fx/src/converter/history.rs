use garcon_contract::chat_types::ChatMessage;
use garcon_interface::resources::ExecutorResult;
use serde_json::{Map, Value};

use super::EventNormalizer;

pub struct FxHistoryReplay {
    session_id: String,
    normalizer: EventNormalizer,
}

impl FxHistoryReplay {
    pub fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            normalizer: EventNormalizer::new(true),
        }
    }

    pub fn push(
        &mut self,
        params: &Map<String, Value>,
        timestamp: &str,
    ) -> ExecutorResult<Vec<ChatMessage>> {
        if params.get("sessionId").and_then(Value::as_str) != Some(self.session_id.as_str()) {
            return Err("fx history update belongs to a different session".into());
        }
        self.normalizer.push(params, timestamp)
    }

    pub fn finish(&mut self, timestamp: &str) -> Vec<ChatMessage> {
        self.normalizer.flush(timestamp)
    }

    pub fn expect_continuation(&mut self) {
        self.normalizer.continuation = true;
    }
}
