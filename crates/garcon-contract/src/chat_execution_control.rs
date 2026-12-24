use garcon_js::{trim, utf16};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::queue_state::{ChatQueueState, canonical_iso_timestamp, empty_chat_queue_state};
use crate::strict_json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "ControlFields")]
pub struct ChatExecutionControlState {
    pub server_instance_id: String,
    pub queue: ChatQueueState,
    pub version: u64,
    pub updated_at: Option<String>,
}

pub(crate) const MAX_CHAT_EXECUTION_CONTROL_SERVER_INSTANCE_ID_LENGTH: usize = 128;

pub fn parse_execution_control_server_instance_id(value: &Value) -> Option<&str> {
    server_instance_id(value.as_str()?)
}

fn server_instance_id(value: &str) -> Option<&str> {
    if value.is_empty() || utf16::len(value) > MAX_CHAT_EXECUTION_CONTROL_SERVER_INSTANCE_ID_LENGTH
    {
        return None;
    }
    (trim(value) == value).then_some(value)
}

pub fn empty_chat_execution_control_state(server_instance_id: &str) -> ChatExecutionControlState {
    ChatExecutionControlState {
        server_instance_id: server_instance_id.to_owned(),
        queue: empty_chat_queue_state(),
        version: 0,
        updated_at: None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ControlFields {
    queue: ChatQueueState,
    server_instance_id: String,
    version: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    updated_at: Option<String>,
}

impl TryFrom<ControlFields> for ChatExecutionControlState {
    type Error = &'static str;

    fn try_from(fields: ControlFields) -> Result<Self, Self::Error> {
        server_instance_id(&fields.server_instance_id).ok_or("invalid server instance")?;
        if let Some(timestamp) = &fields.updated_at {
            canonical_iso_timestamp(timestamp).ok_or("invalid control timestamp")?;
        }
        Ok(Self {
            server_instance_id: fields.server_instance_id,
            queue: fields.queue,
            version: fields.version,
            updated_at: fields.updated_at,
        })
    }
}

pub fn parse_chat_execution_control_state(value: &Value) -> Option<ChatExecutionControlState> {
    strict_json::decode(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requires_an_explicit_server_instance_for_empty_controls() {
        let control = empty_chat_execution_control_state("server-instance-test");
        assert_eq!(control.server_instance_id, "server-instance-test");
        assert_eq!(control.version, 0);
        assert_eq!(control.updated_at, None);
    }

    #[test]
    fn parses_bounded_opaque_server_instance_ids_without_normalizing_them() {
        assert_eq!(
            parse_execution_control_server_instance_id(&json!("server-a")),
            Some("server-a")
        );
        let bounded = "\u{1f600}".repeat(64);
        assert_eq!(
            parse_execution_control_server_instance_id(&json!(bounded)),
            Some(bounded.as_str())
        );
        for invalid in [
            Value::Null,
            json!(""),
            json!(" server-a"),
            json!("server-a "),
            json!("\u{1f600}".repeat(65)),
        ] {
            assert_eq!(parse_execution_control_server_instance_id(&invalid), None);
        }
    }

    #[test]
    fn rejects_controls_without_a_valid_server_instance_id() {
        let expected = empty_chat_execution_control_state("server-a");
        let mut object = json!(expected);
        assert_eq!(parse_chat_execution_control_state(&object), Some(expected));
        for invalid in [
            Value::Null,
            json!(""),
            json!(" server-a"),
            json!("server-a "),
        ] {
            object["serverInstanceId"] = invalid;
            assert_eq!(parse_chat_execution_control_state(&object), None);
        }
        object.as_object_mut().unwrap().remove("serverInstanceId");
        assert_eq!(parse_chat_execution_control_state(&object), None);
    }

    #[test]
    fn control_requires_a_safe_version_explicit_timestamp_and_valid_queue() {
        let control = json!(empty_chat_execution_control_state("server-a"));
        for (key, bad) in [
            ("version", json!(1.5)),
            ("version", json!(-1)),
            ("version", json!(9_007_199_254_740_992_u64)),
            ("updatedAt", json!("2026-01-01")),
            ("queue", json!([])),
        ] {
            let mut invalid = control.clone();
            invalid[key] = bad;
            assert_eq!(parse_chat_execution_control_state(&invalid), None);
        }
        let mut missing = control;
        missing.as_object_mut().unwrap().remove("updatedAt");
        assert_eq!(parse_chat_execution_control_state(&missing), None);
    }
}
