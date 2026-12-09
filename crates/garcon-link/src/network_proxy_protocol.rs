//! Network proxy requests and the executor-to-controller packet frame.
//!
//! Sessions, requests, and notifications travel on the bulk lane, so guest
//! downloads queue behind Files and Git traffic rather than chat and terminal
//! output. Wisp packets cross as base64 because link frames are JSON text.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use garcon_base::domain_error::DomainError;
use garcon_js::is_safe_integer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One packet's decoded size limit, above the Wisp client's 64 KiB coalescing.
pub const MAX_NETWORK_PROXY_PACKET_BYTES: usize = 256 * 1024;

/// Names the session before it opens: the executor's first packets can
/// arrive ahead of the open reply, so the controller routes them by this ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkProxyOpenRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkProxySendRequest {
    pub session_id: String,
    pub packets: Vec<String>,
    pub delivered_bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkProxyCloseRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum NetworkProxyEvent {
    Packets { packets: Vec<String> },
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename = "network-proxy", tag = "type", rename_all = "camelCase")]
pub struct NetworkProxyNotification {
    pub session_id: String,
    pub event: NetworkProxyEvent,
}

fn invalid(message: &str) -> DomainError {
    DomainError::new_validation(message)
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

pub fn encode_packets(packets: &[Vec<u8>]) -> Vec<String> {
    packets
        .iter()
        .map(|packet| STANDARD.encode(packet))
        .collect()
}

pub fn decode_packets(packets: &[String]) -> Result<Vec<Vec<u8>>, DomainError> {
    packets
        .iter()
        .map(|packet| {
            if packet.len() > MAX_NETWORK_PROXY_PACKET_BYTES.div_ceil(3) * 4 {
                return Err(invalid("Network proxy packet is too large."));
            }
            STANDARD
                .decode(packet)
                .map_err(|_| invalid("Invalid network proxy packet."))
        })
        .collect()
}

pub fn parse_network_proxy_send(value: &Value) -> Result<(String, Vec<Vec<u8>>, u64), DomainError> {
    let request = NetworkProxySendRequest::deserialize(value)
        .map_err(|_| invalid("Invalid network proxy send request."))?;
    if !valid_session_id(&request.session_id)
        || !(is_safe_integer(request.delivered_bytes) && request.delivered_bytes >= 0.0)
    {
        return Err(invalid("Invalid network proxy send request."));
    }
    let packets = decode_packets(&request.packets)?;
    Ok((request.session_id, packets, request.delivered_bytes as u64))
}

pub fn parse_network_proxy_close(value: &Value) -> Result<String, DomainError> {
    NetworkProxyCloseRequest::deserialize(value)
        .ok()
        .map(|request| request.session_id)
        .filter(|id| valid_session_id(id))
        .ok_or_else(|| invalid("Invalid network proxy close request."))
}

pub fn parse_network_proxy_open(value: &Value) -> Result<String, DomainError> {
    NetworkProxyOpenRequest::deserialize(value)
        .ok()
        .map(|request| request.session_id)
        .filter(|id| valid_session_id(id))
        .ok_or_else(|| invalid("Invalid network proxy open request."))
}

pub fn parse_network_proxy_notification(
    value: &Value,
) -> Result<NetworkProxyNotification, DomainError> {
    NetworkProxyNotification::deserialize(value)
        .ok()
        .filter(|notification| valid_session_id(&notification.session_id))
        .ok_or_else(|| invalid("Invalid network proxy notification."))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn notifications_round_trip_with_their_frame_kind() {
        let notification = NetworkProxyNotification {
            session_id: "s-1".into(),
            event: NetworkProxyEvent::Packets {
                packets: encode_packets(&[vec![3, 0, 0, 0, 0, 32, 0, 0, 0]]),
            },
        };
        let wire = serde_json::to_value(&notification).unwrap();
        assert_eq!(
            wire,
            json!({"type": "network-proxy", "sessionId": "s-1", "event": {"kind": "packets", "packets": ["AwAAAAAgAAAA"]}})
        );
        assert_eq!(
            parse_network_proxy_notification(&wire).unwrap(),
            notification
        );
        let closed =
            json!({"type": "network-proxy", "sessionId": "s-1", "event": {"kind": "closed"}});
        assert_eq!(
            parse_network_proxy_notification(&closed).unwrap().event,
            NetworkProxyEvent::Closed
        );
        assert!(
            parse_network_proxy_notification(
                &json!({"type": "network-proxy", "sessionId": "", "event": {"kind": "closed"}})
            )
            .is_err()
        );
    }

    #[test]
    fn validates_send_requests() {
        let (id, packets, delivered) = parse_network_proxy_send(
            &json!({"sessionId": "s-1", "packets": ["AQ=="], "deliveredBytes": 1024.0}),
        )
        .unwrap();
        assert_eq!(
            (id.as_str(), packets, delivered),
            ("s-1", vec![vec![1]], 1024)
        );
        for invalid in [
            json!({"sessionId": "s-1", "packets": ["%%"], "deliveredBytes": 0}),
            json!({"sessionId": "s-1", "packets": [], "deliveredBytes": -1}),
            json!({"sessionId": "s-1", "packets": [], "deliveredBytes": 0.5}),
            json!({"sessionId": "bad id", "packets": [], "deliveredBytes": 0}),
            json!({"sessionId": "s-1", "packets": ["A".repeat(MAX_NETWORK_PROXY_PACKET_BYTES * 2)], "deliveredBytes": 0}),
        ] {
            assert!(parse_network_proxy_send(&invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            parse_network_proxy_close(&json!({"sessionId": "s-2"})).unwrap(),
            "s-2"
        );
        assert!(parse_network_proxy_close(&json!({})).is_err());
    }
}
