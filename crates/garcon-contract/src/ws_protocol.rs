pub use crate::browser::{BrowserPreviewClientMessage, BrowserPreviewHeader};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserPreviewControlClientMessage {
    #[serde(rename_all = "camelCase")]
    BrowserPreviewTicketRequest {
        #[serde(deserialize_with = "wire_id")]
        request_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BrowserPreviewControlServerMessage {
    #[serde(rename_all = "camelCase")]
    BrowserPreviewTicket {
        #[serde(deserialize_with = "wire_id")]
        request_id: String,
        #[serde(deserialize_with = "wire_id")]
        ticket: String,
    },
    #[serde(rename_all = "camelCase")]
    BrowserPreviewTicketRefused {
        #[serde(deserialize_with = "wire_id")]
        request_id: String,
        #[serde(deserialize_with = "retry_delay")]
        retry_after_ms: u16,
    },
    #[serde(rename_all = "camelCase")]
    BrowserPreviewRetired {
        #[serde(deserialize_with = "wire_id")]
        request_id: String,
    },
}

fn retry_delay<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let delay = u16::deserialize(deserializer)?;
    if !(1..=1000).contains(&delay) {
        return Err(serde::de::Error::custom("invalid retry delay"));
    }
    Ok(delay)
}

pub(crate) fn wire_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let id = String::deserialize(deserializer)?;
    if !crate::browser::is_valid_browser_id(&id) {
        return Err(serde::de::Error::custom("invalid identifier length"));
    }
    Ok(id)
}

use crate::browser::{
    BrowserStreamClientMessage, BrowserStreamServerMessage, is_browser_stream_client_message_type,
};
use crate::terminal::{
    TerminalStreamClientMessage, TerminalStreamServerMessage, parse_terminal_stream_client_message,
    parse_terminal_stream_server_message,
};
use crate::ws_events::{ServerWsMessage, ServerWsMessageError, parse_server_ws_message};
use crate::ws_requests::{ClientWsMessage, NullClientWsMessage, parse_client_ws_message};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PrimaryWsClientMessage {
    Client(ClientWsMessage),
    Terminal(TerminalStreamClientMessage),
    Browser(BrowserStreamClientMessage),
    BrowserPreviewControl(BrowserPreviewControlClientMessage),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PrimaryWsServerMessage {
    Server(ServerWsMessage),
    Terminal(TerminalStreamServerMessage),
    Browser(BrowserStreamServerMessage),
    BrowserPreviewControl(BrowserPreviewControlServerMessage),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalStreamClientMessageType {
    TerminalAttach,
    TerminalInput,
    TerminalResize,
    TerminalDetach,
}

pub fn is_terminal_stream_client_message_type(value: &Value) -> bool {
    matches!(
        value.as_str(),
        Some("terminal-attach" | "terminal-input" | "terminal-resize" | "terminal-detach")
    )
}

pub fn parse_primary_ws_client_message(
    data: &Value,
) -> Result<Option<PrimaryWsClientMessage>, NullClientWsMessage> {
    if data["type"] == "browser-preview-ticket-request" {
        return Ok(BrowserPreviewControlClientMessage::deserialize(data)
            .ok()
            .map(PrimaryWsClientMessage::BrowserPreviewControl));
    }
    if is_terminal_stream_client_message_type(&data["type"]) {
        return Ok(parse_terminal_stream_client_message(data).map(PrimaryWsClientMessage::Terminal));
    }
    if is_browser_stream_client_message_type(&data["type"]) {
        return Ok(BrowserStreamClientMessage::deserialize(data)
            .ok()
            .map(PrimaryWsClientMessage::Browser));
    }
    Ok(parse_client_ws_message(data)?.map(PrimaryWsClientMessage::Client))
}

pub fn parse_primary_ws_server_message(
    data: &Value,
) -> Result<Option<PrimaryWsServerMessage>, ServerWsMessageError> {
    if data["type"] == "browser-preview-ticket-refused"
        || data["type"] == "browser-preview-ticket"
        || data["type"] == "browser-preview-retired"
    {
        return Ok(BrowserPreviewControlServerMessage::deserialize(data)
            .ok()
            .map(PrimaryWsServerMessage::BrowserPreviewControl));
    }
    if let Some(terminal) = parse_terminal_stream_server_message(data) {
        return Ok(Some(PrimaryWsServerMessage::Terminal(terminal)));
    }
    if data["type"]
        .as_str()
        .is_some_and(|kind| kind.starts_with("browser-"))
    {
        let Ok(message) = BrowserStreamServerMessage::deserialize(data) else {
            return Ok(None);
        };
        if let BrowserStreamServerMessage::BrowserResizeResult {
            runtime_id,
            tab_id,
            ok,
            code,
            message,
            retryable,
            ..
        } = &message
        {
            let valid_status = if *ok {
                code.is_none() && message.is_none() && !retryable
            } else {
                code.as_deref()
                    .is_some_and(crate::browser::is_valid_browser_id)
                    && message.as_ref().is_some_and(|text| {
                        !text.is_empty() && text.len() <= crate::browser::BROWSER_MAX_TEXT_BYTES
                    })
            };
            if !valid_status
                || !crate::executors::is_executor_id(&data["executorId"])
                || !crate::browser::is_valid_browser_id(tab_id)
                || !runtime_id
                    .as_deref()
                    .is_none_or(crate::browser::is_valid_browser_id)
                || ["runtimeId", "code", "message"]
                    .iter()
                    .any(|key| data.get(key).is_none())
            {
                return Ok(None);
            }
        }
        return Ok(Some(PrimaryWsServerMessage::Browser(message)));
    }
    Ok(parse_server_ws_message(data)?.map(PrimaryWsServerMessage::Server))
}
