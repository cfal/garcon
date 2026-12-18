use super::ScriptChatTurn;
use crate::{chat_id::ChatId, garcon_agent_request::is_agent_reference};
use serde::{Deserialize, Serialize};

const PAGE_BYTES: u32 = 10_000;
pub(crate) const MAX_TURNS: usize = 16;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptReplyParent {
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptReplyParentResult {
    pub turn_id: String,
    pub delivery: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptWatchTurns {
    pub turns: Vec<ScriptChatTurn>,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default)]
    pub archive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptWatchTurnsResult {
    pub watch_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptGetTurn {
    pub chat_id: ChatId,
    pub turn_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptGetTurnResult {
    pub chat_id: ChatId,
    pub turn_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u32>,
    pub best_effort: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn valid_delivery(value: &str) -> bool {
    matches!(value, "started" | "steered")
}

impl ScriptChatTurn {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.turn_id) && self.delivery.as_deref().is_none_or(valid_delivery)
    }
}

impl ScriptReplyParentResult {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.turn_id) && valid_delivery(&self.delivery)
    }
}

impl ScriptWatchTurnsResult {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.watch_id)
    }
}

impl ScriptWatchTurns {
    pub(super) fn is_valid(&self) -> bool {
        (1..=MAX_TURNS).contains(&self.turns.len())
            && self.reference.as_deref().is_none_or(is_agent_reference)
            && self.turns.iter().enumerate().all(|(i, turn)| {
                turn.is_valid()
                    && !self.turns[..i]
                        .iter()
                        .any(|prev| prev.chat_id == turn.chat_id && prev.turn_id == turn.turn_id)
            })
    }
}

impl ScriptGetTurn {
    pub fn page_bytes(&self) -> usize {
        self.limit_bytes.unwrap_or(PAGE_BYTES).min(PAGE_BYTES) as usize
    }

    pub(super) fn is_valid(&self) -> bool {
        valid_id(&self.turn_id)
            && self
                .limit_bytes
                .is_none_or(|n| (1..=PAGE_BYTES).contains(&n))
    }
}

impl ScriptGetTurnResult {
    pub fn matches_request(&self, request: &ScriptGetTurn) -> bool {
        let bytes = self.text.as_deref().unwrap_or_default().len();
        request.is_valid()
            && self.chat_id == request.chat_id
            && self.turn_id == request.turn_id
            && matches!(
                self.status.as_str(),
                "running" | "completed" | "failed" | "interrupted" | "unknown"
            )
            && bytes <= request.page_bytes()
            && self.next_offset.is_none_or(|next| {
                bytes > 0
                    && request.offset.unwrap_or_default().checked_add(bytes as u32) == Some(next)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_page_clamps_projection_without_accepting_invalid_limits() {
        let mut request = ScriptGetTurn {
            chat_id: ChatId::parse_str("1700000000000001").unwrap(),
            turn_id: "turn".into(),
            offset: None,
            limit_bytes: None,
        };
        for (limit, bytes, valid) in [
            (None, 10_000, true),
            (Some(0), 0, false),
            (Some(1), 1, true),
            (Some(10_000), 10_000, true),
            (Some(10_001), 10_000, false),
        ] {
            request.limit_bytes = limit;
            assert_eq!(request.page_bytes(), bytes);
            assert_eq!(request.is_valid(), valid);
        }
    }
}
