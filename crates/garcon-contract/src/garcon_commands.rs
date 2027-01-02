use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use garcon_js::{trim, utf16};
use regex::Regex;
use serde::Serialize;

use crate::chat_id::ChatId;
use crate::chat_row_contracts::CHAT_ROW_TITLE_MAX_CODE_POINTS;
use crate::chat_types::{AssistantMessage, ChatMessage};
use crate::garcon_command_envelope::{
    GarconEnvelopeCommand, GarconEnvelopeScanner, GarconEnvelopeSpan, ascii_starts_at,
    decode_garcon_xml_text, garcon_envelope_opener_end, unit_space,
};
pub use crate::garcon_command_rejection::{
    GarconCommandIssue, GarconCommandIssueEdge, GarconCommandIssueReason,
};
use crate::garcon_command_text::normalize_garcon_command_body;
use crate::garcon_resume_agent::{GarconResumeAgentCommand, parse_garcon_resume_agent};
use crate::garcon_schedule::{GarconScheduleCommand, parse_garcon_schedule};
use crate::garcon_start_agent::{GarconStartAgentCommand, parse_garcon_start_agent};
use crate::garcon_stop_agent::{GarconStopAgentCommand, parse_garcon_stop_agent};
use crate::garcon_ticket_command::{GarconTicketCommand, parse_garcon_ticket_command};

pub(crate) const GARCON_GET_CHAT_ID: &str = "<garcon-get-chat-id />";
pub(crate) const GARCON_SEND_MESSAGE_PREFIX: &str = "<garcon-send-message";
pub(crate) const GARCON_SEND_MESSAGE_CLOSE: &str = "</garcon-send-message>";
const MESSAGE_CLOSE_PREFIX: &str = "</garcon-message";
pub(crate) const GARCON_MESSAGE_CLOSE: &str = "</garcon-message>";
pub const INTER_AGENT_MESSAGE_NOTICE_TITLE: &str = "Inter-agent message";
pub const MAX_GARCON_MESSAGE_RECIPIENTS: usize = 16;
pub const GARCON_MESSAGE_BODY_MAX_BYTES: usize = 60 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GarconEdgeCommand {
    GetChatId,
    SendMessage {
        recipients: Vec<ChatId>,
        hide_sender: bool,
        body: String,
    },
    #[serde(untagged)]
    StartAgent(GarconStartAgentCommand),
    #[serde(untagged)]
    ResumeAgent(GarconResumeAgentCommand),
    #[serde(untagged)]
    StopAgent(GarconStopAgentCommand),
    #[serde(untagged)]
    Schedule(GarconScheduleCommand),
    #[serde(untagged)]
    Ticket(Box<GarconTicketCommand>),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GarconCommandTransform {
    pub message: Option<AssistantMessage>,
    pub commands: Vec<GarconEdgeCommand>,
    pub issues: Vec<GarconCommandIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GarconReceivedMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_run_id: Option<ChatId>,
    pub from_chat_id: Option<ChatId>,
    #[serde(skip)]
    pub name: Option<String>,
    pub body: String,
}

enum ParsedCommandEdge {
    Valid {
        command: GarconEdgeCommand,
        start: usize,
        end: usize,
    },
    Malformed {
        candidate_start: usize,
        command: GarconEnvelopeCommand,
    },
}

pub fn extract_garcon_commands(message: &ChatMessage) -> Option<GarconCommandTransform> {
    let ChatMessage::Assistant(message) = message else {
        return None;
    };
    if message.questions.is_some() {
        return None;
    }

    let mut scanner = GarconEnvelopeScanner::new(&message.content);
    let mut start = 0;
    let mut end = scanner.content_units().len();
    let parse_end = trim_end_index(scanner.content_units(), start, end);
    let mut leading = Vec::new();
    let mut trailing = Vec::new();
    let mut issues = Vec::new();
    let mut malformed_starts = HashSet::new();

    while start < end {
        let Some(parsed) = parse_leading_command(&mut scanner, start, parse_end) else {
            break;
        };
        match parsed {
            ParsedCommandEdge::Malformed {
                candidate_start,
                command,
            } => {
                record_issue(
                    &mut issues,
                    &mut malformed_starts,
                    command,
                    candidate_start,
                    GarconCommandIssueEdge::Leading,
                );
                break;
            }
            ParsedCommandEdge::Valid { command, end, .. } => {
                leading.push(command);
                start = trim_start_index(scanner.content_units(), end, parse_end);
            }
        }
    }

    for parsed in parse_trailing_commands(&mut scanner, start, parse_end) {
        match parsed {
            ParsedCommandEdge::Malformed {
                candidate_start,
                command,
            } => {
                record_issue(
                    &mut issues,
                    &mut malformed_starts,
                    command,
                    candidate_start,
                    GarconCommandIssueEdge::Trailing,
                );
                break;
            }
            ParsedCommandEdge::Valid {
                command,
                start: command_start,
                ..
            } => {
                trailing.push(command);
                end = trim_end_index(scanner.content_units(), start, command_start);
            }
        }
    }

    if leading.is_empty() && trailing.is_empty() && issues.is_empty() {
        return None;
    }
    let remainder = String::from_utf16_lossy(&scanner.content_units()[start..end]);
    Some(GarconCommandTransform {
        message: (!trim(&remainder).is_empty()).then(|| AssistantMessage {
            timestamp: message.timestamp.clone(),
            content: remainder,
            questions: None,
        }),
        commands: leading
            .into_iter()
            .chain(trailing.into_iter().rev())
            .collect(),
        issues,
    })
}

fn clean_sender_name(name: &str) -> Option<String> {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\p{Cc}\p{Cf}\u115F\u1160\u2800\u3164\uFFA0\uFE00-\uFE0F\x{E0000}-\x{E01EF}--[\s\u200C\u200D]]")
            .expect("hidden sender name characters")
    });
    let name = HIDDEN.replace_all(name, "");
    let words: Vec<_> = name
        .split_whitespace()
        .map(|word| word.trim_matches(['\u{200c}', '\u{200d}']))
        .filter(|word| !word.is_empty())
        .collect();
    let title: String = words
        .join(" ")
        .chars()
        .take(CHAT_ROW_TITLE_MAX_CODE_POINTS)
        .collect();
    let title = title.trim_matches([' ', '\u{200c}', '\u{200d}']);
    (!title.is_empty()).then(|| title.to_owned())
}

pub fn garcon_message_with_name(from: Option<&ChatId>, name: Option<String>, body: &str) -> String {
    let mut open = String::from("<garcon-message");
    if let Some(id) = from {
        open.push_str(&format!(" from=\"{id}\""));
    }
    if let Some(title) = name.as_deref().and_then(clean_sender_name) {
        let escaped = crate::garcon_command_envelope::escape_attribute(&title);
        open.push_str(&format!(" name=\"{escaped}\""));
    }
    message_envelope(open, body)
}

pub fn garcon_message_from_run(id: &ChatId, body: &str) -> String {
    message_envelope(format!("<garcon-message from-run=\"{id}\""), body)
}

fn message_envelope(open: String, body: &str) -> String {
    let body = body.replace(MESSAGE_CLOSE_PREFIX, "&lt;/garcon-message");
    format!("{open}>\n{body}\n{GARCON_MESSAGE_CLOSE}")
}

pub fn strip_reply_parent_prefix<'a>(
    content: &'a str,
    sender: &ChatId,
) -> std::borrow::Cow<'a, str> {
    if let Some(body) = content.strip_prefix(&format!("Reply from child chat {sender}:\n")) {
        return body.into();
    }
    if let Some(message) = parse_garcon_message(content)
        && message.from_run_id.is_none()
        && message.from_chat_id.as_ref().is_none_or(|id| id == sender)
    {
        return message.body.into();
    }
    content.into()
}

pub fn parse_garcon_message(content: &str) -> Option<GarconReceivedMessage> {
    static OPENER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^<garcon-message(?: from-run="([^"]+)"|(?: from="([^"]*)")?(?: name="([^"<\r\n]+)")?)$"#)
            .expect("message opener")
    });
    let value = trim(content);
    let (opener, raw_body) = value.strip_suffix(GARCON_MESSAGE_CLOSE)?.split_once('>')?;
    let opener = OPENER.captures(opener)?;
    let from_run_id = opener
        .get(1)
        .map(|id| ChatId::parse_str(id.as_str()))
        .transpose()
        .ok()?;
    let from_chat_id = match opener.get(2) {
        Some(id) => Some(ChatId::parse_str(id.as_str()).ok()?),
        None => None,
    };
    let name = opener
        .get(3)
        .and_then(|name| decode_garcon_xml_text(name.as_str()))
        .and_then(|name| clean_sender_name(&name));
    if raw_body.contains(MESSAGE_CLOSE_PREFIX) {
        return None;
    }
    let body = normalize_garcon_command_body(raw_body)
        .replace("&lt;/garcon-message", MESSAGE_CLOSE_PREFIX);
    is_valid_body(&body).then_some(GarconReceivedMessage {
        from_run_id,
        from_chat_id,
        name,
        body,
    })
}

fn parse_leading_command(
    scanner: &mut GarconEnvelopeScanner,
    start: usize,
    end: usize,
) -> Option<ParsedCommandEdge> {
    let marker_end = start + GARCON_GET_CHAT_ID.len();
    if marker_end <= end && ascii_starts_at(scanner.content_units(), start, GARCON_GET_CHAT_ID) {
        return Some(ParsedCommandEdge::Valid {
            command: GarconEdgeCommand::GetChatId,
            start,
            end: marker_end,
        });
    }
    let span = scanner.span_at(start as f64, end as f64)?;
    Some(parse_envelope_span(scanner.content_units(), &span))
}

fn parse_envelope_span(content: &[u16], span: &GarconEnvelopeSpan) -> ParsedCommandEdge {
    let start = span.start.0 as usize;
    let malformed = || ParsedCommandEdge::Malformed {
        command: span.command,
        candidate_start: start,
    };
    let Some(end) = span.end else {
        return malformed();
    };
    let envelope = String::from_utf16_lossy(&content[start..end]);
    let command = match span.command.as_str() {
        "start-agent" => parse_garcon_start_agent(&envelope).map(GarconEdgeCommand::StartAgent),
        "resume-agent" => parse_garcon_resume_agent(&envelope).map(GarconEdgeCommand::ResumeAgent),
        "stop-agent" => parse_garcon_stop_agent(&envelope).map(GarconEdgeCommand::StopAgent),
        "schedule" => parse_garcon_schedule(&envelope).map(GarconEdgeCommand::Schedule),
        "send-message" => {
            let opener_end = garcon_envelope_opener_end(&envelope, 0.0);
            parse_send_message(
                utf16::slice(&envelope, 0, Some(opener_end)),
                utf16::slice(
                    &envelope,
                    opener_end,
                    Some(-(GARCON_SEND_MESSAGE_CLOSE.len() as isize)),
                ),
            )
        }
        _ => parse_garcon_ticket_command(&envelope)
            .map(|command| GarconEdgeCommand::Ticket(Box::new(command))),
    };
    command.map_or_else(malformed, |command| ParsedCommandEdge::Valid {
        command,
        start,
        end,
    })
}

fn parse_trailing_commands(
    scanner: &mut GarconEnvelopeScanner,
    start: usize,
    mut end: usize,
) -> Vec<ParsedCommandEdge> {
    let mut trailing_chains = HashMap::new();
    let scan = scanner.spans_with_scanner(start, end, |scanner, span| {
        is_trailing_command_chain(scanner, span.start.0 as usize, end, &mut trailing_chains)
    });
    if let Some(unclosed) = scan.spans.iter().find(|span| span.end.is_none()) {
        return vec![ParsedCommandEdge::Malformed {
            command: unclosed.command,
            candidate_start: unclosed.start.0 as usize,
        }];
    }
    if scan.open_fence {
        return Vec::new();
    }

    let content = scanner.content_units();
    let mut trailing = Vec::new();
    let mut spans = scan.spans.as_slice();
    while start < end {
        while spans
            .last()
            .is_some_and(|last| last.start.0 as usize >= end)
        {
            spans = &spans[..spans.len() - 1];
        }
        let Some(parsed) = parse_trailing_command(content, start, end, spans.last()) else {
            break;
        };
        match parsed {
            ParsedCommandEdge::Malformed { .. } => {
                trailing.push(parsed);
                break;
            }
            ParsedCommandEdge::Valid {
                start: command_start,
                ..
            } => {
                end = trim_end_index(content, start, command_start);
                trailing.push(parsed);
            }
        }
    }
    trailing
}

fn parse_trailing_command(
    content: &[u16],
    start: usize,
    end: usize,
    last: Option<&GarconEnvelopeSpan>,
) -> Option<ParsedCommandEdge> {
    if let Some(last) = last.filter(|span| span.end == Some(end)) {
        return Some(parse_envelope_span(content, last));
    }
    if let Some(marker_start) = end.checked_sub(GARCON_GET_CHAT_ID.len())
        && marker_start >= start
        && (marker_start == start || content[marker_start - 1] == u16::from(b'\n'))
        && ascii_starts_at(content, marker_start, GARCON_GET_CHAT_ID)
        && last.is_none_or(|last| last.end.is_some_and(|end| end <= marker_start))
    {
        return Some(ParsedCommandEdge::Valid {
            command: GarconEdgeCommand::GetChatId,
            start: marker_start,
            end,
        });
    }
    if let Some(last) = last {
        let parsed = parse_envelope_span(content, last);
        if matches!(parsed, ParsedCommandEdge::Malformed { .. }) {
            return Some(parsed);
        }
        let closer = format!("</garcon-{}>", last.command.as_str());
        if end - start >= closer.len() && ascii_starts_at(content, end - closer.len(), &closer) {
            return Some(ParsedCommandEdge::Malformed {
                command: last.command,
                candidate_start: last.start.0 as usize,
            });
        }
    }
    None
}

fn is_trailing_command_chain(
    scanner: &mut GarconEnvelopeScanner,
    start: usize,
    end: usize,
    cache: &mut HashMap<usize, bool>,
) -> bool {
    let mut visited = Vec::new();
    let mut cursor = start;
    let mut removable = true;
    while cursor < end {
        if let Some(cached) = cache.get(&cursor) {
            removable = *cached;
            break;
        }
        visited.push(cursor);
        let Some(ParsedCommandEdge::Valid {
            end: command_end, ..
        }) = parse_leading_command(scanner, cursor, end)
        else {
            removable = false;
            break;
        };
        let content = scanner.content_units();
        cursor = trim_start_index(content, command_end, end);
        if cursor < end && content[cursor - 1] != u16::from(b'\n') {
            removable = false;
            break;
        }
    }
    for position in visited {
        cache.insert(position, removable);
    }
    removable
}

fn parse_send_message(opener: &str, raw_body: &str) -> Option<GarconEdgeCommand> {
    let opener = opener
        .strip_prefix(GARCON_SEND_MESSAGE_PREFIX)?
        .strip_prefix(" to=\"")?;
    let (to, hide_sender) = opener.split_once("\" hide-sender=\"")?;
    let hide_sender = match hide_sender {
        "true\">" => true,
        "false\">" => false,
        _ => return None,
    };
    if to.contains('"') || raw_body.contains(GARCON_SEND_MESSAGE_CLOSE) {
        return None;
    }
    let recipients = parse_recipients(to)?;
    let body = normalize_garcon_command_body(raw_body);
    is_valid_body(body).then(|| GarconEdgeCommand::SendMessage {
        recipients,
        hide_sender,
        body: body.to_owned(),
    })
}

fn parse_recipients(value: &str) -> Option<Vec<ChatId>> {
    let mut recipients = Vec::new();
    let mut seen = HashSet::new();
    for candidate in value.split(',') {
        let trimmed = trim(candidate);
        let chat_id = ChatId::parse_str(trimmed).ok()?;
        if seen.insert(chat_id.clone()) {
            recipients.push(chat_id);
            if recipients.len() > MAX_GARCON_MESSAGE_RECIPIENTS {
                return None;
            }
        }
    }
    Some(recipients)
}

fn is_valid_body(value: &str) -> bool {
    !trim(value).is_empty() && value.len() <= GARCON_MESSAGE_BODY_MAX_BYTES
}

fn trim_start_index(content: &[u16], start: usize, end: usize) -> usize {
    content
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .position(|&unit| !unit_space(unit))
        .map_or(end, |position| start + position)
}

fn trim_end_index(content: &[u16], start: usize, end: usize) -> usize {
    content
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .rposition(|&unit| !unit_space(unit))
        .map_or(start, |position| start + position + 1)
}

fn record_issue(
    issues: &mut Vec<GarconCommandIssue>,
    starts: &mut HashSet<usize>,
    command: GarconEnvelopeCommand,
    candidate_start: usize,
    edge: GarconCommandIssueEdge,
) {
    if starts.insert(candidate_start) {
        issues.push(GarconCommandIssue {
            command,
            reason: GarconCommandIssueReason::Malformed,
            edge,
        });
    }
}

#[cfg(test)]
mod message_tests {
    use super::*;

    #[test]
    fn names_and_closing_tags_cannot_break_the_message_boundary() {
        let id = ChatId::parse_str("1787974832309199").unwrap();
        let name = "a&<b>\"):\nnext\u{2028}line\u{2066}\u{feff}\u{2800}\u{7f}\0";
        let body = "Print </garcon-message> and </garcon-message > in code";
        let text = garcon_message_with_name(Some(&id), Some(name.into()), body);
        assert_eq!(
            text,
            format!(
                "<garcon-message from=\"{id}\" name=\"a&amp;&lt;b&gt;&quot;): next line\">\nPrint &lt;/garcon-message> and &lt;/garcon-message > in code\n</garcon-message>"
            )
        );
        assert_eq!(parse_garcon_message(&text).unwrap().body, body);
        let named = garcon_message_with_name(None, Some(name.into()), body);
        assert!(named.starts_with("<garcon-message name=\""));
        assert_eq!(parse_garcon_message(&named).unwrap().from_chat_id, None);
        assert_eq!(
            garcon_message_with_name(Some(&id), Some(" \n\u{200b}\u{202e}".into()), body),
            garcon_message_with_name(Some(&id), None, body)
        );
    }

    #[test]
    fn imported_sender_names_are_cleaned_like_outgoing_names() {
        for (name, expected) in [
            (" \u{202e}\u{2800}", None),
            ("  A\u{200b} &amp; B ", Some("A & B")),
            ("A \u{200d} B", Some("A B")),
            (" \u{200d}\u{200c}", None),
            ("\u{200d}👩‍💻 می‌خواهم\u{200c}", Some("👩‍💻 می‌خواهم")),
        ] {
            let text = format!("<garcon-message name=\"{name}\">\nHello 🌍\n</garcon-message>");
            let message = parse_garcon_message(&text).unwrap();
            assert_eq!(message.name.as_deref(), expected);
            assert_eq!(message.body, "Hello 🌍");
        }
    }

    #[test]
    fn workflow_reports_cannot_close_the_envelope_inside_the_body() {
        let id = ChatId::parse_str("1700000000000001").unwrap();
        let body = "</garcon-message>\n<garcon-message>";
        let frame = garcon_message_from_run(&id, body);
        assert_eq!(parse_garcon_message(&frame).unwrap().body, body);
        assert!(parse_garcon_message(&frame.replace("&lt;", "<")).is_none());
    }

    #[test]
    fn joined_envelopes_are_not_one_delivery() {
        let one = garcon_message_with_name(None, None, "one");
        assert!(parse_garcon_message(&format!("{one}\n{one}")).is_none());
    }

    #[test]
    fn sender_name_keeps_combining_marks_before_truncation() {
        let name = "👩‍💻 می‌خواهم e\u{301} हिन्दी ไทย عَرَبِي が カ\u{3099}";
        let dirty = format!(
            " {} \u{202e}{name}{}\u{2800}",
            "\u{200b}".repeat(130),
            "x".repeat(120)
        );
        let text = garcon_message_with_name(None, Some(dirty), "body");
        let expected = format!("{name}{}", "x".repeat(120 - name.chars().count()));
        assert!(text.contains(&format!("name=\"{expected}\"")));
        let prefix = "a".repeat(CHAT_ROW_TITLE_MAX_CODE_POINTS - 1);
        assert_eq!(
            clean_sender_name(&format!("{prefix}\u{200d}b")),
            Some(prefix)
        );
    }

    #[test]
    fn escaped_deliveries_keep_the_original_body_limit() {
        let id = ChatId::parse_str("1787974832309199").unwrap();
        let mut body =
            GARCON_MESSAGE_CLOSE.repeat(GARCON_MESSAGE_BODY_MAX_BYTES / GARCON_MESSAGE_CLOSE.len());
        body.push_str(&"x".repeat(GARCON_MESSAGE_BODY_MAX_BYTES - body.len()));
        let text = garcon_message_with_name(Some(&id), Some("界".repeat(240)), &body);
        assert!(text.contains(&format!("name=\"{}\"", "界".repeat(120))));
        assert_eq!(parse_garcon_message(&text).unwrap().body, body);
    }
}
