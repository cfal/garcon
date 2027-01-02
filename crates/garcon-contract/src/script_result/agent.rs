use super::*;
use crate::garcon_command_envelope::{escape_attribute, escape_garcon_xml_text};

const EMPTY: &str = r#"<garcon-script-result status="ok" />"#;

impl ScriptResultEnvelope {
    pub fn to_agent_input(&self) -> Option<String> {
        if !self.is_valid() {
            return None;
        }
        match (&self.value, &self.error) {
            (ScriptReturn::Silent, None) => None,
            (ScriptReturn::Empty, None) => Some(EMPTY.into()),
            (ScriptReturn::Null, None) => value_frame(&crate::script::ScriptValue::Null),
            (ScriptReturn::Value(value), None) => value_frame(value),
            (_, Some(error)) => {
                let mut head = format!(
                    r#"<garcon-script-result status={} code="{}""#,
                    serde_json::to_string(&self.status).ok()?,
                    escape_attribute(&error.code)
                );
                if let Some(line) = error.line {
                    head.push_str(&format!(" line=\"{line}\""));
                }
                if let Some(name) = &error.function {
                    head.push_str(&format!(" function=\"{}\"", escape_attribute(name)));
                }
                if let Some(index) = error.call_index {
                    head.push_str(&format!(" call-index=\"{index}\""));
                }
                head.push_str(&format!(
                    " phase={}",
                    serde_json::to_string(&error.phase).ok()?
                ));
                if !matches!(
                    self.chat_data_status,
                    ScriptChatDataStatus::Committed | ScriptChatDataStatus::Unchanged
                ) {
                    head.push_str(&format!(
                        " chat-data-status={}",
                        serde_json::to_string(&self.chat_data_status).ok()?
                    ));
                }
                let mut body = error
                    .message
                    .replace(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'], " ");
                if body.trim_start().starts_with("Already done:") {
                    body.insert_str(0, "Message: ");
                }
                append_effects(&mut body, &self.effects);
                Some(format!(
                    "{head}>\n{}\n{CLOSE}",
                    escape_garcon_xml_text(&body)
                ))
            }
        }
    }
}

fn value_frame(value: &crate::script::ScriptValue) -> Option<String> {
    let json = serde_json::to_string(value)
        .ok()?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    Some(format!(
        "<garcon-script-result status=\"ok\">\n{json}\n{CLOSE}"
    ))
}

pub fn parse_agent_result(text: &str) -> Option<ScriptResultStatus> {
    let (status, rest) = text
        .strip_prefix(r#"<garcon-script-result status=""#)?
        .split_once('"')?;
    let status = parse_status(&status.into())?;
    if rest == " />" {
        return Some(status);
    }
    let (_, body) = rest.strip_suffix(CLOSE)?.split_once(">\n")?;
    (!body.contains(['<', '>'])).then_some(status)
}

fn append_effects(text: &mut String, effects: &[ScriptEffect]) {
    let mut remaining = effects;
    while let Some((effect, rest)) = remaining.split_first() {
        remaining = rest;
        let status = match effect.status() {
            ScriptEffectStatus::Accepted | ScriptEffectStatus::Partial => "accepted",
            ScriptEffectStatus::Unknown => "unknown",
            ScriptEffectStatus::Rejected | ScriptEffectStatus::PreambleRejected => continue,
        };
        let name = effect.operation_name();
        text.push_str("\nAlready done: ");
        if effect.status() == ScriptEffectStatus::Accepted && effect.target().is_none() {
            let count = rest
                .iter()
                .take_while(|next| {
                    next.status() == ScriptEffectStatus::Accepted
                        && next.target().is_none()
                        && next.operation_name() == name
                })
                .count();
            if count >= 3 {
                text.push_str(&format!("{name} x {}: accepted", count + 1));
                remaining = &rest[count..];
                continue;
            }
        }
        text.push_str(&format!("{} {name}", effect.index()));
        if let ScriptEffect::SendMessage { recipients, .. } = effect {
            for recipient in recipients {
                let state = match recipient.status {
                    ScriptMessageEffectStatus::Unknown => "unknown",
                    ScriptMessageEffectStatus::Delivered | ScriptMessageEffectStatus::Queued => {
                        "accepted"
                    }
                    ScriptMessageEffectStatus::Rejected => continue,
                };
                text.push_str(&format!(" {}: {state}", recipient.chat_id));
            }
        } else {
            if let Some(id) = effect.target() {
                text.push(' ');
                text.push_str(
                    &id.replace('\u{2028}', "\\u2028")
                        .replace('\u{2029}', "\\u2029"),
                );
            }
            text.push_str(&format!(": {status}"));
        }
    }
}
