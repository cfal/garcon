use std::{borrow::Cow, fmt::Write};

use garcon_base::task_worker::TaskFailure;
use garcon_contract::{chat_types::ChatMessage, input_format::is_plain_text_input};
use garcon_js::json;
use garcon_ledger::export_fold::TranscriptExportEntry;
use serde_json::{Map, Value};

use super::redact_data_url;
use crate::diagnostics::task_failure;

const OMIT_IMAGE: &str = "[image body omitted from export]";

pub(super) struct Field {
    pub name: String,
    pub value: String,
    pub is_json: bool,
}

pub(super) struct Image {
    pub name: String,
    pub mime_type: Option<String>,
    pub encoded_bytes: usize,
}

pub(super) struct Preambles {
    pub applied: bool,
    pub items: Vec<(String, String)>,
}

impl Preambles {
    pub(crate) fn label(&self) -> &'static str {
        if self.applied {
            "Preambles applied"
        } else {
            "Preambles updated"
        }
    }
}

pub(super) struct Entry {
    pub ordinal: u64,
    pub kind: String,
    pub preambles: Option<Preambles>,
    pub text: Option<String>,
    pub literal: bool,
    pub tool_id: Option<String>,
    pub cli: Option<Cli>,
    pub fields: Vec<Field>,
    pub images: Vec<Image>,
}

pub(super) struct Cli {
    pub style: Option<String>,
    pub title: Option<String>,
}

impl Entry {
    pub(crate) fn new(
        entry: &TranscriptExportEntry,
        projected: Option<&ChatMessage>,
    ) -> Result<Self, TaskFailure> {
        let wire =
            |result: Result<Value, serde_json::Error>| result.map_err(|error| task_failure(&error));
        match entry {
            TranscriptExportEntry::Message {
                ordinal, message, ..
            } => Self::message(
                *ordinal,
                wire(garcon_js::json::to_value(projected.unwrap_or(message)))?,
            ),
            TranscriptExportEntry::RunEnded {
                ordinal,
                outcome,
                origin,
                error,
                ..
            } => {
                let data = wire(serde_json::to_value((outcome, origin, error)))?;
                Self::run_ended(*ordinal, &data[0], &data[1], &data[2])
            }
        }
    }

    fn run_ended(
        ordinal: u64,
        outcome: &Value,
        origin: &Value,
        error: &Value,
    ) -> Result<Self, TaskFailure> {
        let mut entry = Self::empty(ordinal, "run-ended".into());
        entry.fields = fields([("outcome", outcome), ("origin", origin), ("error", error)]);
        Ok(entry)
    }

    fn message(ordinal: u64, value: Value) -> Result<Self, TaskFailure> {
        let Value::Object(value) = value else {
            return Err(TaskFailure::new("Expected an export message"));
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| TaskFailure::new("Expected an export message type"))?;
        let mut entry = Self::empty(ordinal, kind.to_owned());
        entry.preambles = preambles(kind, value.get("detail"));
        entry.text = entry
            .preambles
            .as_ref()
            .map(|preambles| {
                let titles = if preambles.items.is_empty() {
                    "None applicable".into()
                } else {
                    preambles
                        .items
                        .iter()
                        .map(|(_, title)| title.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                text_safe(&format!("{}: {titles}", preambles.label())).into_owned()
            })
            .or_else(|| content_field(kind).and_then(|key| safe_string(value.get(key))));
        entry.literal = match kind {
            "user-message" => is_plain_text_input(value.get("metadata")),
            "command-output" => value.get("format").and_then(Value::as_str) == Some("plain"),
            "command-result" => true,
            _ => false,
        };
        entry.tool_id = safe_string(value.get("toolId"));
        entry.cli = cli(kind, &value);
        if kind == "user-message" {
            entry.images = value
                .get("images")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|image| Image {
                    name: safe_string(image.get("name")).unwrap_or_default(),
                    mime_type: image["mimeType"]
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .map(|text| text_safe(text).into_owned()),
                    encoded_bytes: image["data"].as_str().map_or(0, str::len),
                })
                .collect();
        }
        if entry.preambles.is_none() {
            entry.fields = fields(value.iter().filter_map(|(key, value)| {
                let key = key.as_str();
                (!matches!(key, "type" | "timestamp" | "images" | "toolId")
                    && Some(key) != content_field(kind)
                    && !(kind == "user-message" && matches!(key, "metadata" | "presentation"))
                    && !(kind == "cli-row"
                        && matches!(key, "presentation" | "title" | "disclosure")))
                .then_some((key, value))
            }));
        }
        if kind == "user-message"
            && let Some(inter_agent) = value
                .get("metadata")
                .and_then(|metadata| metadata.get("interAgentMessage"))
        {
            let from = inter_agent
                .get("fromRunId")
                .or_else(|| inter_agent.get("fromChatId"))
                .and_then(Value::as_str)
                .map_or_else(|| Cow::Borrowed("another chat"), text_safe);
            entry.fields.push(Field {
                name: "inter-agent-from".into(),
                value: from.into_owned(),
                is_json: false,
            });
        }
        json::drop_value(Value::Object(value));
        Ok(entry)
    }

    fn empty(ordinal: u64, kind: String) -> Self {
        Self {
            ordinal,
            kind,
            preambles: None,
            text: None,
            literal: false,
            tool_id: None,
            cli: None,
            fields: Vec::new(),
            images: Vec::new(),
        }
    }

    pub(crate) fn tag(&self) -> &str {
        match self.kind.as_str() {
            "user-message" => "user",
            "assistant-message" => "assistant",
            "thinking" => "reasoning",
            "transcript-notice" => "notice",
            "agent-switch" => "handoff",
            kind if kind.ends_with("-tool-use") => "tool-call",
            kind if kind.starts_with("permission-") => "permission",
            kind => kind,
        }
    }
}

fn safe_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(|text| text_safe(text).into_owned())
}

fn content_field(kind: &str) -> Option<&'static str> {
    match kind {
        "user-message" | "assistant-message" | "assistant-progress" | "command-output"
        | "command-result" | "thinking" | "error" | "transcript-notice" | "cli-row" => {
            Some("content")
        }
        "compaction" => Some("summary"),
        _ => None,
    }
}

fn cli(kind: &str, value: &Map<String, Value>) -> Option<Cli> {
    let p = value.get("presentation");
    let mut title = p.and_then(|p| p.get("title"));
    match kind {
        "user-message" if p.is_some_and(Value::is_object) => (),
        "cli-row" => title = value.get("title").or(title),
        _ => return None,
    }
    Some(Cli {
        style: p
            .and_then(|p| p["style"].as_str())
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        title: title
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
    })
}

fn preambles(kind: &str, detail: Option<&Value>) -> Option<Preambles> {
    if kind != "transcript-notice" {
        return None;
    }
    let detail = detail?;
    let applied = match detail["type"].as_str()? {
        "preamble-application" => true,
        "preamble-selection-changed" => false,
        _ => return None,
    };
    let items = detail["preambles"]
        .as_array()?
        .iter()
        .map(|p| {
            Some((
                p["id"].as_str()?.to_owned(),
                p["title"].as_str()?.to_owned(),
            ))
        })
        .collect::<Option<_>>()?;
    Some(Preambles { applied, items })
}

fn fields<'a>(values: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Vec<Field> {
    values
        .into_iter()
        .filter_map(|(name, value)| {
            let (value, is_json) = match value {
                Value::Null => return None,
                Value::String(text) => (text_safe(&redact_data_url(text)).into_owned(), false),
                Value::Number(_) | Value::Bool(_) => (json::stringify(value), false),
                value => {
                    let mut value = json::clone_value(value);
                    sanitize(&mut value);
                    let text = text_safe(&json::stringify(&value)).into_owned();
                    json::drop_value(value);
                    (text, true)
                }
            };
            Some(Field {
                name: name.to_owned(),
                value,
                is_json,
            })
        })
        .collect()
}

fn sanitize(value: &mut Value) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(text) => {
                if let Cow::Owned(redacted) = redact_data_url(text) {
                    *text = redacted;
                }
            }
            Value::Array(items) => pending.extend(items),
            Value::Object(record) => {
                match record.get("type").and_then(Value::as_str) {
                    Some("image") => {
                        if let Some(Value::String(data)) = record.get_mut("data") {
                            *data = OMIT_IMAGE.to_owned();
                        }
                        if let Some(source) =
                            record.get_mut("source").and_then(Value::as_object_mut)
                            && source.get("type").and_then(Value::as_str) == Some("base64")
                            && let Some(Value::String(data)) = source.get_mut("data")
                        {
                            *data = OMIT_IMAGE.to_owned();
                        }
                    }
                    Some("resource") => {
                        if let Some(resource) =
                            record.get_mut("resource").and_then(Value::as_object_mut)
                            && resource
                                .get("mimeType")
                                .and_then(Value::as_str)
                                .and_then(|text| text.as_bytes().get(..6))
                                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"image/"))
                            && let Some(Value::String(blob)) = resource.get_mut("blob")
                        {
                            *blob = OMIT_IMAGE.to_owned();
                        }
                    }
                    _ => (),
                }
                pending.extend(record.values_mut());
            }
            _ => (),
        }
    }
}

fn illegal(c: char) -> bool {
    matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

pub(crate) fn text_safe(text: &str) -> Cow<'_, str> {
    if !text.contains(illegal) {
        return Cow::Borrowed(text);
    }
    let mut output = String::with_capacity(text.len());
    for c in text.chars() {
        if illegal(c) {
            let _ = write!(output, "\\u{:04x}", u32::from(c));
        } else {
            output.push(c);
        }
    }
    Cow::Owned(output)
}

pub(crate) fn xml_text(text: &str) -> String {
    escape_xml(text, false)
}

pub(crate) fn xml_attribute(text: &str) -> String {
    escape_xml(text, true)
}

fn escape_xml(text: &str, attribute: bool) -> String {
    let mut output = String::with_capacity(text.len());
    for c in text_safe(text).chars() {
        match c {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '\r' => output.push_str("&#13;"),
            '\n' if attribute => output.push_str("&#10;"),
            '\t' if attribute => output.push_str("&#9;"),
            '"' if attribute => output.push_str("&quot;"),
            c => output.push(c),
        }
    }
    output
}
