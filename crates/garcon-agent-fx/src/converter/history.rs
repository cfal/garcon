use garcon_contract::chat_types::ChatMessage;
use garcon_interface::resources::ExecutorResult;
use serde_json::{Map, Value};

use super::EventNormalizer;

pub(crate) struct FxHistoryReplay {
    session_id: String,
    normalizer: EventNormalizer,
}

impl FxHistoryReplay {
    pub(crate) fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            normalizer: EventNormalizer {
                include_users: true,
                ..EventNormalizer::default()
            },
        }
    }

    pub(crate) fn push(
        &mut self,
        params: &Map<String, Value>,
        timestamp: &str,
    ) -> ExecutorResult<Vec<ChatMessage>> {
        if params.get("sessionId").and_then(Value::as_str) != Some(self.session_id.as_str()) {
            return Err("fx history update belongs to a different session".into());
        }
        self.normalizer.push(params, timestamp)
    }

    pub(crate) fn finish(&mut self, timestamp: &str) -> ExecutorResult<Vec<ChatMessage>> {
        if self.normalizer.continuation {
            return Err("fx history ended before the next part of a user message".into());
        }
        Ok(self.normalizer.flush(timestamp))
    }

    pub(crate) fn expect_continuation(&mut self) {
        self.normalizer.continuation = true;
    }
}
