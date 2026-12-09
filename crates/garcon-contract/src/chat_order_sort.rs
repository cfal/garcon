//! Chat order sort keys and the newest-first chat comparison, shared with
//! `contract/chat-order-sort.ts`.

use garcon_js::date_parse::date_parse;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_id::{CHAT_ID_LENGTH, chat_id_created_at};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatOrderSortKey {
    Created,
    Activity,
}

pub const CHAT_ORDER_SORT_KEYS: &[ChatOrderSortKey] =
    &[ChatOrderSortKey::Created, ChatOrderSortKey::Activity];

pub fn is_chat_order_sort_key(value: &Value) -> Option<ChatOrderSortKey> {
    match value.as_str()? {
        "created" => Some(ChatOrderSortKey::Created),
        "activity" => Some(ChatOrderSortKey::Activity),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatOrderTimestamps {
    pub id: String,
    pub created_at: Option<String>,
    pub last_activity_at: Option<String>,
}

pub type ChatOrderIdComparator<'a> = dyn Fn(&str, &str) -> f64 + 'a;

fn chat_id_time_ms(id: &str) -> Option<i64> {
    if id.len() != CHAT_ID_LENGTH || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    chat_id_created_at(id).ok()
}

pub fn chat_creation_time_ms(chat: &ChatOrderTimestamps) -> i64 {
    chat.created_at
        .as_deref()
        .and_then(date_parse)
        .or_else(|| chat_id_time_ms(&chat.id))
        .unwrap_or_default()
}

pub fn chat_activity_time_ms(chat: &ChatOrderTimestamps) -> i64 {
    let last_activity = chat
        .last_activity_at
        .as_deref()
        .and_then(date_parse)
        .unwrap_or_default();
    let created = chat
        .created_at
        .as_deref()
        .and_then(date_parse)
        .unwrap_or_default();
    let id = chat_id_time_ms(&chat.id).unwrap_or_default();
    last_activity.max(created).max(id)
}

pub fn compare_chat_order_newest_first(
    sort_key: ChatOrderSortKey,
) -> impl Fn(&ChatOrderTimestamps, &ChatOrderTimestamps) -> f64 {
    let time_for = match sort_key {
        ChatOrderSortKey::Created => chat_creation_time_ms,
        ChatOrderSortKey::Activity => chat_activity_time_ms,
    };
    move |left, right| time_for(right) as f64 - time_for(left) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chat(id: &str, created_at: Option<&str>, activity_at: Option<&str>) -> ChatOrderTimestamps {
        ChatOrderTimestamps {
            id: id.into(),
            created_at: created_at.map(str::to_owned),
            last_activity_at: activity_at.map(str::to_owned),
        }
    }

    const CHAT: &str = "1735689600000000";
    const CREATED_2024: &str = "2024-01-01T00:00:00.000Z";
    const CREATED_2025: &str = "2025-01-01T00:00:00.000Z";

    #[test]
    fn recognizes_supported_sort_keys() {
        assert_eq!(
            is_chat_order_sort_key(&json!("created")),
            Some(ChatOrderSortKey::Created)
        );
        assert_eq!(
            is_chat_order_sort_key(&json!("activity")),
            Some(ChatOrderSortKey::Activity)
        );
        assert_eq!(is_chat_order_sort_key(&json!("oldest")), None);
        assert_eq!(is_chat_order_sort_key(&Value::Null), None);
    }

    #[test]
    fn prefers_valid_metadata_creation_over_the_id_timestamp() {
        assert_eq!(
            chat_creation_time_ms(&chat(CHAT, Some(CREATED_2024), None)),
            1_704_067_200_000
        );
    }

    #[test]
    fn falls_back_from_invalid_creation_metadata_to_the_chat_id_timestamp() {
        assert_eq!(
            chat_creation_time_ms(&chat(CHAT, Some("invalid"), None)),
            1_735_689_600_000
        );
    }

    #[test]
    fn uses_the_newest_valid_activity_source() {
        assert_eq!(
            chat_activity_time_ms(&chat(
                CHAT,
                Some(CREATED_2025),
                Some("2025-01-03T00:00:00.000Z")
            )),
            1_735_862_400_000
        );
    }

    #[test]
    fn includes_the_chat_id_timestamp_when_it_is_newer_than_metadata() {
        assert_eq!(
            chat_activity_time_ms(&chat(
                CHAT,
                Some(CREATED_2024),
                Some("2024-02-01T00:00:00.000Z")
            )),
            1_735_689_600_000
        );
    }

    #[test]
    fn does_not_throw_for_malformed_timestamps_and_ids() {
        assert_eq!(
            chat_creation_time_ms(&chat("legacy-id", Some("bad"), None)),
            0
        );
        assert_eq!(
            chat_activity_time_ms(&chat("0000000000000000", Some("bad"), Some("also-bad"))),
            0
        );
    }

    #[test]
    fn sorts_both_keys_newest_first() {
        let input = [
            chat(
                "older",
                Some(CREATED_2025),
                Some("2025-01-03T00:00:00.000Z"),
            ),
            chat(
                "newer",
                Some("2025-01-02T00:00:00.000Z"),
                Some("2025-01-04T00:00:00.000Z"),
            ),
        ];
        for &key in CHAT_ORDER_SORT_KEYS {
            let mut sorted = input.clone();
            let compare = compare_chat_order_newest_first(key);
            sorted.sort_by(|left, right| compare(left, right).total_cmp(&0.0));
            assert_eq!(sorted.map(|chat| chat.id), ["newer", "older"]);
        }
    }

    #[test]
    fn keeps_equal_ranks_stable() {
        let mut chats = ["z", "a", "c"].map(|id| ChatOrderTimestamps {
            id: id.to_owned(),
            created_at: None,
            last_activity_at: None,
        });
        let compare = compare_chat_order_newest_first(ChatOrderSortKey::Created);
        chats.sort_by(|left, right| compare(left, right).total_cmp(&0.0));
        assert_eq!(chats.map(|chat| chat.id), ["z", "a", "c"]);
    }
}
