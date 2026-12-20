use std::sync::LazyLock;

use garcon_js::trim;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;

use crate::strict_json;
use crate::{
    chat_command_contracts::AgentHandoffTarget,
    chat_execution_command_parsing::parse_agent_handoff_target, request_json::RequestJson,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueEntryKind {
    Turn,
    Steer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueEntryAttachment {
    pub name: String,
    #[serde(deserialize_with = "nonempty")]
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueEntry {
    #[serde(
        default,
        deserialize_with = "handoff_message_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub handoff_message_id: Option<String>,
    #[serde(deserialize_with = "trimmed_id")]
    pub id: String,
    pub content: String,
    pub kind: QueueEntryKind,
    pub attachments: Vec<QueueEntryAttachment>,
    #[serde(
        default,
        deserialize_with = "queue_owner",
        skip_serializing_if = "Option::is_none"
    )]
    pub owner: Option<AgentHandoffTarget>,
    #[serde(deserialize_with = "positive_revision")]
    pub revision: u64,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
    #[serde(deserialize_with = "nonempty")]
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PendingSteerOutcome {
    Submitted,
    Confirmed,
    NotSent,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentlyDispatchedQueueEntry {
    #[serde(
        default,
        deserialize_with = "steer_outcome",
        skip_serializing_if = "Option::is_none"
    )]
    pub steer_outcome: Option<PendingSteerOutcome>,
    #[serde(
        default,
        deserialize_with = "handoff_message_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub handoff_message_id: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub entry_id: String,
    #[serde(deserialize_with = "positive_revision")]
    pub revision: u64,
    #[serde(deserialize_with = "nonempty")]
    pub dispatched_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PauseFields")]
pub struct QueuePause {
    pub id: String,
    #[serde(flatten)]
    pub kind: QueuePauseKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum QueuePauseKind {
    Manual {
        paused_at: String,
    },
    QueuedTurnFailed {
        entry_id: String,
        paused_at: String,
    },
    TurnFailed {
        turn_id: String,
        paused_at: String,
    },
    CompletionUncertain {
        entry_id: String,
        paused_at: String,
    },
    Unknown {
        #[serde(skip_serializing_if = "Option::is_none")]
        entry_id: Option<String>,
        paused_at: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutomaticQueuePauseKind {
    QueuedTurnFailed,
    CompletionUncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatQueueState {
    pub entries: Vec<QueueEntry>,
    #[serde(deserialize_with = "steering_entry_id")]
    pub steering_entry_id: Option<String>,
    #[serde(deserialize_with = "recently_dispatched")]
    pub recently_dispatched: Vec<RecentlyDispatchedQueueEntry>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub pause: Option<QueuePause>,
    pub reorder_revision: u64,
}

pub const MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES: usize = 32;

pub fn empty_chat_queue_state() -> ChatQueueState {
    ChatQueueState {
        entries: Vec::new(),
        steering_entry_id: None,
        recently_dispatched: Vec::new(),
        pause: None,
        reorder_revision: 0,
    }
}

fn nonempty<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let text = String::deserialize(d)?;
    if text.is_empty() {
        return Err(D::Error::custom("empty queue field"));
    }
    Ok(text)
}

fn trimmed_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let text = String::deserialize(d)?;
    let id = trim(&text);
    if id.is_empty() {
        return Err(D::Error::custom("blank queue identity"));
    }
    Ok(id.to_owned())
}

fn positive_revision<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let revision = crate::js_safe_u64::JsSafeU64::deserialize(d)?.get();
    if revision == 0 {
        return Err(D::Error::custom("zero queue revision"));
    }
    Ok(revision)
}

fn parse_queue_entry_owner(value: &Value) -> Option<AgentHandoffTarget> {
    let owner = value.as_object()?;
    owner.get("executorId")?.as_str()?;
    let model = owner.get("model")?.as_str()?;
    for field in [
        "projectPath",
        "permissionMode",
        "thinkingMode",
        "agentSettings",
    ] {
        if owner.get(field).is_some_and(Value::is_null) {
            return None;
        }
    }
    parse_agent_handoff_target(owner, model).ok()
}

fn queue_owner<'de, D: Deserializer<'de>>(d: D) -> Result<Option<AgentHandoffTarget>, D::Error> {
    let value = RequestJson::deserialize(d)?;
    parse_queue_entry_owner(value.as_value())
        .map(Some)
        .ok_or_else(|| D::Error::custom("invalid queue owner"))
}

fn handoff_message_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let id = String::deserialize(d)?;
    if trim(&id).is_empty() {
        return Err(D::Error::custom("blank handoff message identity"));
    }
    Ok(Some(id))
}

fn steering_entry_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let id = Option::<String>::deserialize(d)?;
    if id.as_deref().is_some_and(|text| trim(text).is_empty()) {
        return Err(D::Error::custom("blank steering entry identity"));
    }
    Ok(id)
}

fn steer_outcome<'de, D: Deserializer<'de>>(d: D) -> Result<Option<PendingSteerOutcome>, D::Error> {
    PendingSteerOutcome::deserialize(d).map(Some)
}

fn recently_dispatched<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<RecentlyDispatchedQueueEntry>, D::Error> {
    let mut entries = Vec::<RecentlyDispatchedQueueEntry>::deserialize(d)?;
    let excess = entries
        .len()
        .saturating_sub(MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES);
    drop(entries.drain(..excess));
    Ok(entries)
}

static CANONICAL_ISO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([0-9]{4}|[+-][0-9]{6})-([0-9]{2})-([0-9]{2})T(?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]\.[0-9]{3}Z$")
        .expect("canonical ISO pattern compiles")
});

pub(crate) fn canonical_iso_timestamp(text: &str) -> Option<&str> {
    let captures = CANONICAL_ISO.captures(text)?;
    let year_text = captures.get(1)?.as_str();
    let year: i32 = year_text.parse().ok()?;
    if (year_text.starts_with('+') && year < 10_000) || (year_text.starts_with('-') && year == 0) {
        return None;
    }
    let month: u8 = captures.get(2)?.as_str().parse().ok()?;
    let day: u8 = captures.get(3)?.as_str().parse().ok()?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=month_days).contains(&day) {
        return None;
    }
    let in_range = match year {
        -271_821 => text >= "-271821-04-20T00:00:00.000Z",
        275_760 => text <= "+275760-09-13T00:00:00.000Z",
        other => (-271_821..275_760).contains(&other),
    };
    in_range.then_some(text)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PauseFields {
    #[serde(deserialize_with = "trimmed_id")]
    id: String,
    kind: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    paused_at: Option<String>,
    #[serde(default, deserialize_with = "optional_identity")]
    entry_id: Option<String>,
    #[serde(default, deserialize_with = "optional_identity")]
    turn_id: Option<String>,
}

fn optional_identity<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(nonempty(d).ok())
}

impl TryFrom<PauseFields> for QueuePause {
    type Error = &'static str;

    fn try_from(fields: PauseFields) -> Result<Self, Self::Error> {
        if let Some(at) = &fields.paused_at {
            canonical_iso_timestamp(at).ok_or("invalid queue pause timestamp")?;
        }
        let kind = if fields.kind == "unknown" {
            QueuePauseKind::Unknown {
                entry_id: fields.entry_id,
                paused_at: fields.paused_at,
            }
        } else {
            let paused_at = fields.paused_at.ok_or("missing queue pause timestamp")?;
            let entry_id = || {
                fields
                    .entry_id
                    .as_deref()
                    .map(trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .ok_or("missing queue entry identity")
            };
            match fields.kind.as_str() {
                "manual" => QueuePauseKind::Manual { paused_at },
                "turn-failed" => QueuePauseKind::TurnFailed {
                    turn_id: fields.turn_id.ok_or("missing turn identity")?,
                    paused_at,
                },
                "queued-turn-failed" => QueuePauseKind::QueuedTurnFailed {
                    entry_id: entry_id()?,
                    paused_at,
                },
                "completion-uncertain" => QueuePauseKind::CompletionUncertain {
                    entry_id: entry_id()?,
                    paused_at,
                },
                _ => return Err("invalid queue pause kind"),
            }
        };
        Ok(Self {
            id: fields.id,
            kind,
        })
    }
}

pub fn parse_queue_pause(value: Option<&Value>) -> Option<Option<QueuePause>> {
    strict_json::decode(value?).ok()
}

pub fn parse_chat_queue_state(value: &Value) -> Option<ChatQueueState> {
    strict_json::decode(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn baseline() -> Value {
        json!({"entries":[],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0})
    }

    #[test]
    fn pause_identities_follow_the_pause_kind() {
        let mut pause = json!({"id":" p ", "kind":"unknown", "pausedAt":null, "entryId":false});
        let parsed = parse_queue_pause(Some(&pause)).unwrap().unwrap();
        assert_eq!(parsed.id, "p");
        assert_eq!(
            parsed.kind,
            QueuePauseKind::Unknown {
                entry_id: None,
                paused_at: None
            }
        );
        pause.as_object_mut().unwrap().remove("pausedAt");
        assert!(parse_queue_pause(Some(&pause)).is_none());
        pause["pausedAt"] = json!("2026-01-01T00:00:00.000Z");
        pause["kind"] = json!("queued-turn-failed");
        for id in [json!(false), json!(" "), Value::Null] {
            pause["entryId"] = id;
            assert!(parse_queue_pause(Some(&pause)).is_none());
        }
        pause["entryId"] = json!(" e ");
        let parsed = parse_queue_pause(Some(&pause)).unwrap().unwrap();
        assert!(
            matches!(parsed.kind,QueuePauseKind::QueuedTurnFailed {entry_id,..} if entry_id=="e")
        );
        pause["kind"] = json!("turn-failed");
        assert!(parse_queue_pause(Some(&pause)).is_none());
        pause["turnId"] = json!(" t ");
        let parsed = parse_queue_pause(Some(&pause)).unwrap().unwrap();
        assert!(matches!(parsed.kind,QueuePauseKind::TurnFailed {turn_id,..} if turn_id==" t "));
    }

    #[test]
    fn initializes_a_zero_reorder_revision() {
        let queue = empty_chat_queue_state();
        assert_eq!(queue.reorder_revision, 0);
        assert_eq!(queue.steering_entry_id, None);
        assert_eq!(json!(queue), baseline());
    }

    #[test]
    fn requires_an_explicit_steering_entry_identity() {
        let mut queue = baseline();
        queue["steeringEntryId"] = json!(" entry-1 ");
        assert_eq!(
            parse_chat_queue_state(&queue)
                .unwrap()
                .steering_entry_id
                .as_deref(),
            Some(" entry-1 ")
        );
        queue["steeringEntryId"] = json!("");
        assert_eq!(parse_chat_queue_state(&queue), None);
        queue.as_object_mut().unwrap().remove("steeringEntryId");
        assert_eq!(parse_chat_queue_state(&queue), None);
    }

    #[test]
    fn parses_non_negative_safe_reorder_revisions() {
        for revision in [0, 42, 9_007_199_254_740_991_u64] {
            let mut queue = baseline();
            queue["reorderRevision"] = json!(revision);
            assert_eq!(
                parse_chat_queue_state(&queue).unwrap().reorder_revision,
                revision
            );
        }
    }

    #[test]
    fn rejects_missing_and_malformed_reorder_revisions() {
        let mut queue = baseline();
        for rejected in [json!(-1), json!(1.5), json!(9_007_199_254_740_992_u64)] {
            queue["reorderRevision"] = rejected;
            assert_eq!(parse_chat_queue_state(&queue), None);
        }
        queue.as_object_mut().unwrap().remove("reorderRevision");
        assert_eq!(parse_chat_queue_state(&queue), None);
    }

    #[test]
    fn requires_each_entry_to_say_whether_it_starts_a_turn_or_steers_the_active_one() {
        let mut queue = baseline();
        let entry = |kind| {
            json!({
                "id": "entry", "content": "guidance", "kind": kind, "attachments": [], "revision": 1,
                "createdAt": "2026-07-22T00:00:00.000Z", "updatedAt": "2026-07-22T00:00:00.000Z"
            })
        };
        queue["entries"] = json!([entry("turn"), entry("steer")]);
        let queue_kinds: Vec<_> = parse_chat_queue_state(&queue)
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| entry.kind)
            .collect();
        assert_eq!(queue_kinds, [QueueEntryKind::Turn, QueueEntryKind::Steer]);
        queue["entries"][0]["kind"] = json!({"turn":null});
        assert_eq!(parse_chat_queue_state(&queue), None);
        queue["entries"] = json!([entry("later")]);
        assert_eq!(parse_chat_queue_state(&queue), None);
        queue["entries"][0].as_object_mut().unwrap().remove("kind");
        assert_eq!(parse_chat_queue_state(&queue), None);
    }

    #[test]
    fn preserves_pinned_owners_and_handoff_receipts_in_queue_snapshots() {
        let mut queue = baseline();
        let at = "2026-07-22T00:00:00.000Z";
        queue["entries"] = json!([{
            "id":"entry","content":"test","kind":"turn","attachments":[],"revision":1,
            "createdAt":at,"updatedAt":at,"handoffMessageId":"first",
            "owner":{"executorId":"local","agentId":"synthetic","model":"","projectPath":"/project"}
        }]);
        queue["recentlyDispatched"] = json!([{
            "entryId":"previous","revision":1,"dispatchedAt":at,"handoffMessageId":"prior"
        }]);
        assert_eq!(json!(parse_chat_queue_state(&queue).unwrap()), queue);
        for (path, invalid) in [
            ("/entries/0/owner", Value::Null),
            ("/entries/0/handoffMessageId", Value::Null),
            ("/recentlyDispatched/0/handoffMessageId", Value::Null),
            ("/entries/0/owner/executorId", Value::Null),
            ("/entries/0/owner/model", Value::Null),
            ("/entries/0/owner/projectPath", Value::Null),
            ("/entries/0/handoffMessageId", json!(" ")),
            ("/recentlyDispatched/0/handoffMessageId", json!(43)),
        ] {
            let mut bad = queue.clone();
            *bad.pointer_mut(path).unwrap() = invalid;
            assert!(parse_chat_queue_state(&bad).is_none(), "{path}");
        }
    }

    #[test]
    fn preserves_only_known_pending_steer_outcomes() {
        let mut queue = baseline();
        queue["recentlyDispatched"] =
            json!([{"entryId":"entry","revision":1,"dispatchedAt":"now"}]);
        for value in ["submitted", "confirmed", "not-sent", "unknown"] {
            queue["recentlyDispatched"][0]["steerOutcome"] = json!(value);
            assert_eq!(json!(parse_chat_queue_state(&queue).unwrap()), queue);
        }
        for value in [Value::Null, json!("sent")] {
            queue["recentlyDispatched"][0]["steerOutcome"] = value;
            assert!(parse_chat_queue_state(&queue).is_none());
        }
    }

    #[test]
    fn requires_dispatched_markers_to_retain_the_dispatched_content_revision() {
        let mut queue = baseline();
        queue["recentlyDispatched"] = json!([{ "entryId": "entry-1", "revision": 3, "dispatchedAt": "2026-07-22T00:00:00.000Z" }]);
        assert_eq!(
            json!(parse_chat_queue_state(&queue).unwrap().recently_dispatched),
            queue["recentlyDispatched"]
        );
        queue["recentlyDispatched"][0]
            .as_object_mut()
            .unwrap()
            .remove("revision");
        assert_eq!(parse_chat_queue_state(&queue), None);
    }

    #[test]
    fn keeps_only_the_latest_dispatched_markers_after_validation() {
        let mut queue = baseline();
        queue["recentlyDispatched"] = Value::Array((1..=33)
            .map(|revision| json!({"entryId": "entry", "revision": revision, "dispatchedAt": "timestamp"})).collect());
        let parsed = parse_chat_queue_state(&queue).unwrap();
        assert_eq!(parsed.recently_dispatched.len(), 32);
        assert_eq!(parsed.recently_dispatched[0].revision, 2);
        queue["recentlyDispatched"][0]["revision"] = json!(0);
        assert_eq!(parse_chat_queue_state(&queue), None);
    }
}
