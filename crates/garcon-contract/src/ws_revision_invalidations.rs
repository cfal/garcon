use serde::Serialize;
use serde_json::Value;

use crate::ws_value_parsing::non_negative_int;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevisionInvalidationType {
    TicketsInvalidated,
    PullRequestReviewsInvalidated,
    WorkflowsInvalidated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TicketsInvalidatedMessage {
    pub revision: u64,
    #[serde(rename = "type")]
    message_type: RevisionInvalidationType,
}

impl TicketsInvalidatedMessage {
    pub fn new(revision: u64) -> Self {
        Self {
            revision,
            message_type: RevisionInvalidationType::TicketsInvalidated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PullRequestReviewsInvalidatedMessage {
    pub revision: u64,
    #[serde(rename = "type")]
    message_type: RevisionInvalidationType,
}

impl PullRequestReviewsInvalidatedMessage {
    pub fn new(revision: u64) -> Self {
        Self {
            revision,
            message_type: RevisionInvalidationType::PullRequestReviewsInvalidated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WorkflowsInvalidatedMessage {
    pub revision: u64,
    #[serde(rename = "type")]
    message_type: RevisionInvalidationType,
}

impl WorkflowsInvalidatedMessage {
    pub fn new(revision: u64) -> Self {
        Self {
            revision,
            message_type: RevisionInvalidationType::WorkflowsInvalidated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RevisionInvalidationMessage {
    TicketsInvalidated(TicketsInvalidatedMessage),
    PullRequestReviewsInvalidated(PullRequestReviewsInvalidatedMessage),
    WorkflowsInvalidated(WorkflowsInvalidatedMessage),
}

pub fn is_revision_invalidation_type(value: &Value) -> Option<RevisionInvalidationType> {
    match value.as_str()? {
        "tickets-invalidated" => Some(RevisionInvalidationType::TicketsInvalidated),
        "pull-request-reviews-invalidated" => {
            Some(RevisionInvalidationType::PullRequestReviewsInvalidated)
        }
        "workflows-invalidated" => Some(RevisionInvalidationType::WorkflowsInvalidated),
        _ => None,
    }
}

pub fn parse_revision_invalidation(value: &Value) -> Option<RevisionInvalidationMessage> {
    let record = value.as_object()?;
    let message_type = is_revision_invalidation_type(record.get("type")?)?;
    if record.len() != 2 {
        return None;
    }
    let revision = non_negative_int(record.get("revision")?)?;
    Some(match message_type {
        RevisionInvalidationType::TicketsInvalidated => {
            RevisionInvalidationMessage::TicketsInvalidated(TicketsInvalidatedMessage::new(
                revision,
            ))
        }
        RevisionInvalidationType::PullRequestReviewsInvalidated => {
            RevisionInvalidationMessage::PullRequestReviewsInvalidated(
                PullRequestReviewsInvalidatedMessage::new(revision),
            )
        }
        RevisionInvalidationType::WorkflowsInvalidated => {
            RevisionInvalidationMessage::WorkflowsInvalidated(WorkflowsInvalidatedMessage::new(
                revision,
            ))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_only_a_bounded_revision_only_websocket_invalidation() {
        use crate::ws_events::parse_server_ws_message;

        let valid = json!(TicketsInvalidatedMessage::new(3));
        assert_eq!(json!(parse_server_ws_message(&valid).unwrap()), valid);
        for revision in [
            json!(-1),
            json!(0.5),
            json!("3"),
            json!(9_007_199_254_740_992_u64),
            Value::Null,
        ] {
            assert!(
                parse_server_ws_message(
                    &json!({"type": "tickets-invalidated", "revision": revision})
                )
                .unwrap()
                .is_none()
            );
        }
        assert!(
            parse_server_ws_message(
                &json!({"type": "tickets-invalidated", "revision": 3, "body": "private"})
            )
            .unwrap()
            .is_none()
        );
        assert!(
            parse_server_ws_message(&json!({"type": "tickets-invalidated"}))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn parses_every_invalidation_with_only_the_revision() {
        for kind in [
            "tickets-invalidated",
            "pull-request-reviews-invalidated",
            "workflows-invalidated",
        ] {
            let valid = json!({"type":kind,"revision":3});
            assert_eq!(json!(parse_revision_invalidation(&valid)), valid);
            for invalid in [
                json!({"type":kind,"revision":3,"extra":true}),
                json!({"type":kind}),
                json!({"type":kind,"revision":-1}),
                json!({"type":kind,"revision":1.5}),
                json!({"type":kind,"revision":"3"}),
                json!({"type":kind,"revision":9_007_199_254_740_992_u64}),
            ] {
                assert_eq!(parse_revision_invalidation(&invalid), None);
            }
        }
    }
}
