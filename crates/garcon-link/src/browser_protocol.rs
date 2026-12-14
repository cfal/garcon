use garcon_contract::browser::{BrowserEvent, BrowserFrame};
use garcon_interface::domain_error::DomainError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename = "browser", tag = "type")]
pub struct BrowserNotification {
    pub event: BrowserEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename = "browser-frame", tag = "type")]
pub struct BrowserFrameNotification {
    pub frame: BrowserFrame,
}

pub fn parse_browser_notification(value: &Value) -> Result<BrowserNotification, DomainError> {
    BrowserNotification::deserialize(value)
        .map_err(|_| DomainError::new_validation("Invalid browser notification."))
}

pub fn parse_browser_frame_notification(
    value: &Value,
) -> Result<BrowserFrameNotification, DomainError> {
    BrowserFrameNotification::deserialize(value)
        .map_err(|_| DomainError::new_validation("Invalid browser frame notification."))
}

#[cfg(test)]
mod tests {
    use garcon_contract::browser::BrowserCloseReason;
    use serde_json::json;

    use super::*;

    #[test]
    fn notifications_round_trip_with_their_frame_kind() {
        let notification = BrowserNotification {
            event: BrowserEvent::TabClosed {
                runtime_id: "r".into(),
                tab_id: "t".into(),
                reason: BrowserCloseReason::Idle,
            },
        };
        let wire = serde_json::to_value(&notification).expect("serializes");
        assert_eq!(
            wire,
            json!({"type": "browser", "event": {"event": "tab-closed", "runtimeId": "r", "tabId": "t", "reason": "idle"}})
        );
        assert_eq!(
            parse_browser_notification(&wire).expect("parses"),
            notification
        );
        assert!(
            parse_browser_notification(&json!({"type": "browser", "event": {"event": "x"}}))
                .is_err()
        );
    }

    #[test]
    fn frames_have_their_own_kind() {
        let notification = BrowserFrameNotification {
            frame: BrowserFrame {
                runtime_id: "r".into(),
                tab_id: "t".into(),
                seq: 3,
                data_base64: "AA==".into(),
                width: 2,
                height: 1,
                viewport_width: 2.0,
                viewport_height: 1.0,
            },
        };
        let wire = serde_json::to_value(&notification).expect("serializes");
        assert_eq!(wire["type"], "browser-frame");
        assert_eq!(wire["frame"]["tabId"], "t");
        assert_eq!(
            parse_browser_frame_notification(&wire).expect("parses"),
            notification
        );
        assert!(
            parse_browser_frame_notification(&json!({"type": "browser-frame", "frame": {}}))
                .is_err()
        );
    }
}
