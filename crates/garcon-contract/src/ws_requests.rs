use std::collections::HashSet;

use garcon_js::{Number, trim};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::Value;

use crate::js_safe_u64::JsSafeU64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommandImage {
    #[serde(deserialize_with = "non_empty_attachment_data")]
    pub data: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_string"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_string"
    )]
    pub mime_type: Option<String>,
}

fn non_empty_attachment_data<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let data = String::deserialize(deserializer)?;
    if data.is_empty() {
        Err(D::Error::custom("expected non-empty attachment data"))
    } else {
        Ok(data)
    }
}

fn present_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn optional_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Value::deserialize(d)?.as_str().map(str::to_owned))
}

fn ordinal<'de, D: Deserializer<'de>>(d: D) -> Result<JsSafeU64, D::Error> {
    JsSafeU64::from_f64(f64::deserialize(d)?)
        .ok_or_else(|| D::Error::custom("invalid replay ordinal"))
}

fn present_ordinal<'de, D: Deserializer<'de>>(d: D) -> Result<Option<JsSafeU64>, D::Error> {
    ordinal(d).map(Some)
}

fn ping_time<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(Value::deserialize(d)?
        .as_f64()
        .filter(|n| n.is_finite())
        .unwrap_or_default())
}

const MAX_RECONNECT_CONTROL_CHAT_IDS: usize = 256;

fn reconnect_control_chat_ids<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let Value::Array(value) = Value::deserialize(d)? else {
        return Ok(Vec::new());
    };
    let mut seen = HashSet::new();
    Ok(value
        .iter()
        .filter_map(Value::as_str)
        .map(trim)
        .filter(|id| !id.is_empty() && seen.insert(*id))
        .take(MAX_RECONNECT_CONTROL_CHAT_IDS)
        .map(str::to_owned)
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconnectStateQueryRequest {
    pub client_request_id: Option<String>,
    pub control_chat_ids: Vec<String>,
    #[serde(rename = "type")]
    message_type: &'static str,
}

impl ReconnectStateQueryRequest {
    pub const TYPE: &'static str = "reconnect-state-query";

    pub fn new(client_request_id: Option<String>, control_chat_ids: Vec<String>) -> Self {
        Self {
            client_request_id,
            control_chat_ids,
            message_type: Self::TYPE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSubscribeRequest {
    pub client_request_id: Option<String>,
    pub chat_id: Option<String>,
    pub transcript_view_id: String,
    pub after_ordinal: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub through_ordinal: Option<u64>,
    #[serde(rename = "type")]
    message_type: &'static str,
}

impl ChatSubscribeRequest {
    pub const TYPE: &'static str = "chat-subscribe";

    pub fn new(
        client_request_id: Option<String>,
        chat_id: Option<String>,
        transcript_view_id: String,
        after_ordinal: u64,
        through_ordinal: Option<u64>,
    ) -> Self {
        Self {
            client_request_id,
            chat_id,
            transcript_view_id,
            after_ordinal,
            through_ordinal,
            message_type: Self::TYPE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatReloadRequest {
    pub client_request_id: Option<String>,
    pub chat_id: Option<String>,
    #[serde(rename = "type")]
    message_type: &'static str,
}

impl ChatReloadRequest {
    pub const TYPE: &'static str = "chat-reload";

    pub fn new(client_request_id: Option<String>, chat_id: Option<String>) -> Self {
        Self {
            client_request_id,
            chat_id,
            message_type: Self::TYPE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatReloadCancelRequest {
    pub chat_id: Option<String>,
    pub reload_request_id: Option<String>,
    #[serde(rename = "type")]
    message_type: &'static str,
}

impl ChatReloadCancelRequest {
    pub const TYPE: &'static str = "chat-reload-cancel";

    pub fn new(chat_id: Option<String>, reload_request_id: Option<String>) -> Self {
        Self {
            chat_id,
            reload_request_id,
            message_type: Self::TYPE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WsPingRequest {
    pub client_request_id: Option<String>,
    pub sent_at: Number,
    #[serde(rename = "type")]
    message_type: &'static str,
}

impl WsPingRequest {
    pub const TYPE: &'static str = "ws-ping";

    pub fn new(client_request_id: Option<String>, sent_at: Number) -> Self {
        Self {
            client_request_id,
            sent_at,
            message_type: Self::TYPE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ClientWsMessage {
    ReconnectStateQuery(ReconnectStateQueryRequest),
    ChatSubscribe(ChatSubscribeRequest),
    ChatReload(ChatReloadRequest),
    ChatReloadCancel(ChatReloadCancelRequest),
    WsPing(WsPingRequest),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("null is not an object (evaluating 'data.type')")]
pub struct NullClientWsMessage;

pub fn parse_client_ws_message(
    data: &Value,
) -> Result<Option<ClientWsMessage>, NullClientWsMessage> {
    if data.is_null() {
        return Err(NullClientWsMessage);
    }
    if !data["type"].is_string() {
        return Ok(None);
    }
    Ok(ClientRequest::deserialize(data)
        .ok()
        .and_then(ClientRequest::into_message))
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum ClientRequest {
    ReconnectStateQuery {
        #[serde(default, deserialize_with = "optional_id")]
        client_request_id: Option<String>,
        #[serde(default, deserialize_with = "reconnect_control_chat_ids")]
        control_chat_ids: Vec<String>,
    },
    ChatSubscribe {
        #[serde(default, deserialize_with = "optional_id")]
        client_request_id: Option<String>,
        #[serde(default, deserialize_with = "optional_id")]
        chat_id: Option<String>,
        transcript_view_id: String,
        #[serde(deserialize_with = "ordinal")]
        after_ordinal: JsSafeU64,
        #[serde(default, deserialize_with = "present_ordinal")]
        through_ordinal: Option<JsSafeU64>,
    },
    ChatReload {
        #[serde(default, deserialize_with = "optional_id")]
        client_request_id: Option<String>,
        #[serde(default, deserialize_with = "optional_id")]
        chat_id: Option<String>,
    },
    ChatReloadCancel {
        #[serde(default, deserialize_with = "optional_id")]
        chat_id: Option<String>,
        #[serde(default, deserialize_with = "optional_id")]
        reload_request_id: Option<String>,
    },
    WsPing {
        #[serde(default, deserialize_with = "optional_id")]
        client_request_id: Option<String>,
        #[serde(default, deserialize_with = "ping_time")]
        sent_at: f64,
    },
}

impl ClientRequest {
    fn into_message(self) -> Option<ClientWsMessage> {
        Some(match self {
            Self::ReconnectStateQuery {
                client_request_id,
                control_chat_ids,
            } => ClientWsMessage::ReconnectStateQuery(ReconnectStateQueryRequest::new(
                client_request_id,
                control_chat_ids,
            )),
            Self::ChatSubscribe {
                client_request_id,
                chat_id,
                transcript_view_id,
                after_ordinal,
                through_ordinal,
            } => {
                if transcript_view_id.is_empty()
                    || through_ordinal.is_some_and(|end| end < after_ordinal)
                {
                    return None;
                }
                ClientWsMessage::ChatSubscribe(ChatSubscribeRequest::new(
                    client_request_id,
                    chat_id,
                    transcript_view_id,
                    after_ordinal.get(),
                    through_ordinal.map(JsSafeU64::get),
                ))
            }
            Self::ChatReload {
                client_request_id,
                chat_id,
            } => ClientWsMessage::ChatReload(ChatReloadRequest::new(client_request_id, chat_id)),
            Self::ChatReloadCancel {
                chat_id,
                reload_request_id,
            } => ClientWsMessage::ChatReloadCancel(ChatReloadCancelRequest::new(
                chat_id,
                reload_request_id,
            )),
            Self::WsPing {
                client_request_id,
                sent_at,
            } => ClientWsMessage::WsPing(WsPingRequest::new(client_request_id, Number(sent_at))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn subscribe() -> Value {
        json!({
            "type":"chat-subscribe","clientRequestId":"request-2","chatId":"chat-1",
            "transcriptViewId":"view-1","afterOrdinal":220,"throughOrdinal":500
        })
    }

    #[test]
    fn agent_command_images_read_present_strings_and_round_trip() {
        let image: AgentCommandImage =
            serde_json::from_value(json!({"data":" ","name":"screen.png"})).unwrap();
        assert_eq!(
            image,
            AgentCommandImage {
                data: " ".into(),
                name: Some("screen.png".into()),
                mime_type: None,
            }
        );
        assert_eq!(
            serde_json::from_value::<AgentCommandImage>(serde_json::to_value(&image).unwrap())
                .unwrap(),
            image
        );
        for value in [
            json!({}),
            json!({"data":""}),
            json!({"data":1}),
            json!({"data":"x","name":null}),
            json!({"data":"x","mimeType":7}),
        ] {
            assert!(
                serde_json::from_value::<AgentCommandImage>(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn preserves_a_continuation_watermark_on_subscribe_requests() {
        let parsed = parse_client_ws_message(&subscribe()).unwrap().unwrap();
        let ClientWsMessage::ChatSubscribe(parsed) = parsed else {
            panic!("expected chat-subscribe");
        };
        assert_eq!(parsed.after_ordinal, 220);
        assert_eq!(parsed.through_ordinal, Some(500));
        assert_eq!(json!(parsed), subscribe());
    }

    #[test]
    fn rejects_a_continuation_watermark_behind_its_replay_cursor() {
        let mut value = subscribe();
        value["afterOrdinal"] = json!(501);
        assert_eq!(parse_client_ws_message(&value), Ok(None));
    }

    #[test]
    fn rejects_malformed_replay_cursors_instead_of_restarting_from_ordinal_zero() {
        let mut value = subscribe();
        for invalid in [
            Value::Null,
            json!("220"),
            json!(-1),
            json!(1.5),
            json!(9_007_199_254_740_992_u64),
        ] {
            value["afterOrdinal"] = invalid;
            assert_eq!(parse_client_ws_message(&value), Ok(None));
        }
        value.as_object_mut().unwrap().remove("afterOrdinal");
        assert_eq!(parse_client_ws_message(&value), Ok(None));
    }

    #[test]
    fn rejects_malformed_continuation_watermarks() {
        let mut value = subscribe();
        for invalid in [
            Value::Null,
            json!("500"),
            json!(-1),
            json!(1.5),
            json!(9_007_199_254_740_992_u64),
        ] {
            value["throughOrdinal"] = invalid;
            assert_eq!(parse_client_ws_message(&value), Ok(None));
        }
        value.as_object_mut().unwrap().remove("throughOrdinal");
        assert_eq!(json!(parse_client_ws_message(&value).unwrap()), value);
    }

    #[test]
    fn parses_the_reload_it_cancels() {
        let good = json!({"type":"chat-reload-cancel","chatId":"chat-1","reloadRequestId":"r-1"});
        assert_eq!(json!(parse_client_ws_message(&good).unwrap()), good);
        let malformed = json!({"type":"chat-reload-cancel","chatId":"chat-1","reloadRequestId":7});
        assert_eq!(
            json!(parse_client_ws_message(&malformed).unwrap()),
            json!({"type":"chat-reload-cancel","chatId":"chat-1","reloadRequestId":null})
        );
    }

    #[test]
    fn caps_reconnect_ids_after_trimming_and_deduplicating() {
        let mut ids = vec![
            Value::Null,
            json!("  test  "),
            json!("test"),
            json!("\u{feff}"),
        ];
        ids.extend((0..256).map(|n| json!(format!("id-{n}"))));
        let input = json!({"type":"reconnect-state-query","controlChatIds":ids});
        let parsed = parse_client_ws_message(&input).unwrap().unwrap();
        let ClientWsMessage::ReconnectStateQuery(parsed) = parsed else {
            panic!("expected reconnect-state-query");
        };
        assert_eq!(parsed.control_chat_ids.len(), 256);
        assert_eq!(parsed.control_chat_ids[0], "test");
        assert_eq!(parsed.control_chat_ids[255], "id-254");
    }

    #[test]
    fn keeps_fractional_ping_timestamps_and_defaults_non_numeric_values() {
        let value = json!({"type":"ws-ping","clientRequestId":"r-1","sentAt":1.5});
        assert_eq!(json!(parse_client_ws_message(&value).unwrap()), value);
        let bad = json!({"type":"ws-ping","clientRequestId":42,"sentAt":"1"});
        assert_eq!(
            json!(parse_client_ws_message(&bad).unwrap()),
            json!({"type":"ws-ping","clientRequestId":null,"sentAt":0})
        );
    }

    #[test]
    fn preserves_tolerant_ids_but_requires_string_tags_and_nonempty_views() {
        let reload = json!({"type":"chat-reload","clientRequestId":[],"chatId":false});
        assert_eq!(
            json!(parse_client_ws_message(&reload).unwrap()),
            json!({"type":"chat-reload","clientRequestId":null,"chatId":null})
        );
        assert_eq!(parse_client_ws_message(&json!({"type":0})), Ok(None));
        let mut value = subscribe();
        value["transcriptViewId"] = json!("");
        assert_eq!(parse_client_ws_message(&value), Ok(None));
        value["transcriptViewId"] = json!(" ");
        value["afterOrdinal"] = json!(500.0);
        assert!(parse_client_ws_message(&value).unwrap().is_some());
    }

    #[test]
    fn accepts_replay_bounds_from_the_socket_json_reader() {
        let raw = garcon_js::json::parse(
            r#"{"type":"chat-subscribe","transcriptViewId":"view","afterOrdinal":10,"throughOrdinal":12}"#,
        ).unwrap();
        let Some(ClientWsMessage::ChatSubscribe(request)) = parse_client_ws_message(&raw).unwrap()
        else {
            panic!("expected subscription");
        };
        assert_eq!(
            (request.after_ordinal, request.through_ordinal),
            (10, Some(12))
        );
    }

    #[test]
    fn distinguishes_null_from_an_unrecognized_message() {
        assert_eq!(
            parse_client_ws_message(&Value::Null),
            Err(NullClientWsMessage)
        );
        assert_eq!(parse_client_ws_message(&json!(1)), Ok(None));
    }
}
