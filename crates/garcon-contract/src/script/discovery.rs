use super::{SCRIPT_MAX_VALUE_BYTES, script_fits_encoded};
use crate::{chat_id::ChatId, safe_id::is_safe_id};
use serde::{Deserialize, Deserializer, Serialize};

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    decoder: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(decoder).map(Some)
}

fn valid_page(limit: Option<u32>) -> bool {
    limit.is_none_or(|n| (1..=100).contains(&n))
}

fn valid_id(id: &str) -> bool {
    is_safe_id(&serde_json::Value::String(id.into()))
}

fn endpoint(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatStatus {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub chat_id: Option<ChatId>,
}

impl ScriptChatStatus {
    pub fn is_valid(&self) -> bool {
        self.chat_id
            .as_ref()
            .is_none_or(|id| ChatId::parse_str(id.as_str()).is_ok())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListAgents {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset: Option<u32>,
}

impl ScriptListAgents {
    pub fn is_valid(&self) -> bool {
        valid_page(self.limit)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListModels {
    pub agent_id: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit: Option<u32>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset: Option<u32>,
}

impl ScriptListModels {
    pub fn is_valid(&self) -> bool {
        valid_page(self.limit)
            && valid_id(&self.agent_id)
            && self.provider_id.as_deref().is_none_or(valid_id)
            && self.endpoint_id.as_deref().is_none_or(endpoint)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptAgentItem {
    pub agent_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptModelItem {
    pub model: String,
    pub label: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptChatStatusResult {
    pub chat_id: ChatId,
    pub executor_id: String,
    pub agent_id: String,
    pub phase: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub active_turn_id: Option<String>,
    pub queue_count: usize,
    pub queue_paused: bool,
}

impl ScriptChatStatusResult {
    pub fn is_valid(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "idle" | "running" | "stopping" | "reconnecting"
        ) && !self.executor_id.is_empty()
            && valid_id(&self.agent_id)
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListAgentsResult {
    pub executor_id: String,
    pub items: Vec<ScriptAgentItem>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_offset: Option<u32>,
}

impl ScriptListAgentsResult {
    pub fn is_valid(&self) -> bool {
        !self.executor_id.is_empty()
            && self.items.len() <= 100
            && self.items.iter().all(|i| valid_id(&i.agent_id))
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListModelsResult {
    pub executor_id: String,
    pub items: Vec<ScriptModelItem>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_offset: Option<u32>,
}

impl ScriptListModelsResult {
    pub fn is_valid(&self) -> bool {
        !self.executor_id.is_empty()
            && self.items.len() <= 100
            && self.items.iter().all(|i| {
                !i.model.is_empty()
                    && i.provider_id.as_deref().is_none_or(valid_id)
                    && i.endpoint_id.as_deref().is_none_or(endpoint)
            })
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    #[test]
    fn idle_status_omits_turn_and_rejects_oversize() {
        let expected = json!({"chat_id":"1796000000000500","agent_id":"test","executor_id":"local","phase":"idle","queue_count":0,"queue_paused":false});
        let mut status: ScriptChatStatusResult = from_value(expected.clone()).unwrap();
        assert!(status.is_valid());
        assert_eq!(json!(status), expected);
        status.active_turn_id = Some("x".repeat(SCRIPT_MAX_VALUE_BYTES));
        assert!(!status.is_valid());
    }

    #[test]
    fn strict_discovery_options() {
        assert!(
            from_value::<ScriptChatStatus>(json!({}))
                .unwrap()
                .is_valid()
        );
        for invalid in [
            json!({"chat_id":null}),
            json!({"chat_id":"bad"}),
            json!({"executor_id":"local"}),
        ] {
            assert!(from_value::<ScriptChatStatus>(invalid).is_err());
        }
        for n in [0, 101] {
            assert!(
                !from_value::<ScriptListAgents>(json!({"limit":n}))
                    .unwrap()
                    .is_valid()
            );
        }
        assert!(from_value::<ScriptListModels>(json!({})).is_err());
        assert!(
            !from_value::<ScriptListModels>(json!({"agent_id":"codex","endpoint_id":"../bad"}))
                .unwrap()
                .is_valid()
        );
        assert!(
            from_value::<ScriptListModels>(json!({"agent_id":"codex","limit":100,"offset":0}))
                .unwrap()
                .is_valid()
        );
    }
}
