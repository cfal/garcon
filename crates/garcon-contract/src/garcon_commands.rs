use garcon_js::{trim, trim_end, trim_start, utf16};
use serde::Serialize;

use crate::chat_id::ChatId;
use crate::chat_types::{AssistantMessage, ChatMessage};
use crate::garcon_command_envelope::GarconEnvelopeScanner;
use crate::garcon_command_text::normalize_garcon_command_body;

pub(crate) const GARCON_GET_CHAT_ID: &str = "<garcon-get-chat-id />";
pub(crate) const GARCON_MESSAGE_OPEN: &str = "<garcon-message>";
pub(crate) const GARCON_MESSAGE_CLOSE: &str = "</garcon-message>";
pub const INTER_AGENT_MESSAGE_NOTICE_TITLE: &str = "Inter-agent message";
pub const MAX_GARCON_MESSAGE_RECIPIENTS: usize = 16;
pub const GARCON_MESSAGE_BODY_MAX_BYTES: usize = 60 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum GarconEdgeCommand {
    GetChatId,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GarconCommandTransform {
    pub message: Option<AssistantMessage>,
    pub commands: Vec<GarconEdgeCommand>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GarconReceivedMessage {
    pub from_chat_id: Option<ChatId>,
    pub body: String,
}

pub fn extract_garcon_commands(message: &ChatMessage) -> Option<GarconCommandTransform> {
    let ChatMessage::Assistant(message) = message else {
        return None;
    };
    extract_chat_id_requests(message)
}

fn before_trailing_marker(text: &str) -> Option<&str> {
    let before = text.strip_suffix(GARCON_GET_CHAT_ID)?;
    (before.is_empty() || before.ends_with('\n')).then_some(before)
}

pub fn extract_chat_id_requests(message: &AssistantMessage) -> Option<GarconCommandTransform> {
    if message.questions.is_some() {
        return None;
    }

    let mut remainder = message.content.as_str();
    let mut commands = Vec::new();
    while let Some(after) = remainder.strip_prefix(GARCON_GET_CHAT_ID) {
        commands.push(GarconEdgeCommand::GetChatId);
        remainder = trim_start(after);
    }
    let boundary = trim_end(remainder);
    let mut trailing = before_trailing_marker(boundary);
    if trailing.is_some() && !GarconEnvelopeScanner::new(boundary).shields_trailing_marker() {
        while let Some(before) = trailing {
            commands.push(GarconEdgeCommand::GetChatId);
            remainder = trim_end(before);
            trailing = before_trailing_marker(remainder);
        }
    }
    if commands.is_empty() {
        return None;
    }
    Some(GarconCommandTransform {
        message: (!remainder.is_empty()).then(|| AssistantMessage {
            timestamp: message.timestamp.clone(),
            content: remainder.to_owned(),
            questions: None,
        }),
        commands,
    })
}

pub fn garcon_message_content(from_chat_id: Option<&ChatId>, body: &str) -> String {
    let open = from_chat_id.map_or_else(
        || GARCON_MESSAGE_OPEN.to_owned(),
        |id| format!("<garcon-message from=\"{id}\">"),
    );
    format!("{open}\n{body}\n{GARCON_MESSAGE_CLOSE}")
}

pub fn parse_garcon_message(content: &str) -> Option<GarconReceivedMessage> {
    let value = trim(content);
    if !value.ends_with(GARCON_MESSAGE_CLOSE) {
        return None;
    }
    let opener_end = utf16::index_of(value, ">")? as isize + 1;
    let opener = utf16::slice(value, 0, Some(opener_end));
    let from_chat_id = if opener == GARCON_MESSAGE_OPEN {
        None
    } else {
        let from = opener
            .strip_prefix("<garcon-message from=\"")?
            .strip_suffix("\">")?;
        if from.contains('"') {
            return None;
        }
        Some(ChatId::parse_str(from).ok()?)
    };
    let raw_body = utf16::slice(
        value,
        opener_end,
        Some(-(GARCON_MESSAGE_CLOSE.len() as isize)),
    );
    let body = normalize_garcon_command_body(raw_body);
    is_valid_body(body).then(|| GarconReceivedMessage {
        from_chat_id,
        body: body.to_owned(),
    })
}

fn is_valid_body(value: &str) -> bool {
    !trim(value).is_empty() && value.len() <= GARCON_MESSAGE_BODY_MAX_BYTES
}
