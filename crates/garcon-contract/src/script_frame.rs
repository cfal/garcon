use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::Value;

use crate::{
    chat_types::AssistantMessage, garcon_workflow_signal::CodeFence,
    script::SCRIPT_MAX_SOURCE_BYTES,
};

const OPEN: &str = "<garcon-script>";
const CLOSE: &str = "</garcon-script>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptSource {
    Code(String),
    Rejected(Option<ScriptFrameError>),
    Redacted,
    Unavailable,
}

impl ScriptSource {
    pub fn rejected(error: ScriptFrameError) -> Self {
        Self::Rejected(Some(error))
    }

    pub fn redacted(&self) -> Self {
        Self::Redacted
    }
}

impl Serialize for ScriptSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Code(code) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("code", code)?;
                map.end()
            }
            Self::Rejected(code) => {
                let mut map = serializer.serialize_map(Some(1 + usize::from(code.is_some())))?;
                map.serialize_entry("unavailable", "rejected")?;
                if let Some(code) = code {
                    map.serialize_entry("code", code.code())?;
                }
                map.end()
            }
            Self::Redacted => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("unavailable", "redacted")?;
                map.end()
            }
            Self::Unavailable => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("unavailable", "unavailable")?;
                map.end()
            }
        }
    }
}

pub fn parse_script_source(value: &Value) -> Option<ScriptSource> {
    let raw = value.as_object()?;
    if !raw.contains_key("unavailable") {
        let code = raw.get("code")?;
        return (raw.len() == 1
            && code
                .as_str()
                .is_some_and(|code| code.len() <= SCRIPT_MAX_SOURCE_BYTES))
        .then(|| ScriptSource::Code(code.as_str().unwrap_or_default().to_owned()));
    }
    let unavailable = raw.get("unavailable")?.as_str()?;
    match unavailable {
        "rejected" => {
            if raw
                .keys()
                .any(|key| !matches!(key.as_str(), "unavailable" | "code"))
            {
                return None;
            }
            let code = match raw.get("code") {
                None => None,
                Some(value) => Some(parse_frame_error_code(value.as_str()?)?),
            };
            Some(ScriptSource::Rejected(code))
        }
        "redacted" if raw.len() == 1 => Some(ScriptSource::Redacted),
        "unavailable" if raw.len() == 1 => Some(ScriptSource::Unavailable),
        _ => None,
    }
}

fn parse_frame_error_code(code: &str) -> Option<ScriptFrameError> {
    match code {
        "INVALID_SCRIPT_FRAME" => Some(ScriptFrameError::Invalid),
        "MIXED_SCRIPT_COMMANDS" => Some(ScriptFrameError::Mixed),
        "SCRIPT_TOO_LARGE" => Some(ScriptFrameError::TooLarge),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Ordinary,
    Signal,
}

impl ScriptKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ordinary => "ordinary",
            Self::Signal => "signal",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ordinary" => Some(Self::Ordinary),
            "signal" => Some(Self::Signal),
            _ => None,
        }
    }
}

impl Serialize for ScriptKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptFrameError {
    Invalid,
    Mixed,
    TooLarge,
}

impl ScriptFrameError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Invalid => "INVALID_SCRIPT_FRAME",
            Self::Mixed => "MIXED_SCRIPT_COMMANDS",
            Self::TooLarge => "SCRIPT_TOO_LARGE",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Invalid => {
                "Place one complete <garcon-script> block at the end of the response, tags on their own lines, outside Markdown fences, no tool call after it."
            }
            Self::Mixed => "Do not combine a script with other commands in one message.",
            Self::TooLarge => "Script source exceeds 64 KiB.",
        }
    }
}

#[derive(Debug)]
pub struct ScriptFrame<'a> {
    pub before: &'a str,
    pub after: &'a str,
    pub source: Result<&'a str, ScriptFrameError>,
}

impl ScriptFrame<'_> {
    pub fn final_text(&self) -> String {
        match (self.before.is_empty(), self.after.is_empty()) {
            (true, true) => String::new(),
            (false, true) => self.before.to_owned(),
            (true, false) => self.after.to_owned(),
            (false, false) => format!("{}\n\n{}", self.before, self.after),
        }
    }
}

fn candidate(line: &str) -> bool {
    line.strip_prefix("<garcon-script")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['>', '/', ' ', '\t']))
}

fn other_markup(line: &str) -> bool {
    line.trim_start().starts_with("<garcon-")
}

pub fn extract_script(message: &AssistantMessage) -> Option<ScriptFrame<'_>> {
    let text = message.content.as_str();
    if message.questions.is_some() || !text.contains("<garcon-script") {
        return None;
    }
    let mut fence = CodeFence::default();
    let mut start = 0;
    let mut mixed = false;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        if !fence.accept(line) {
            if candidate(line) {
                break;
            }
            mixed |= other_markup(line);
        }
        start += raw.len();
    }
    let tail = &text[start..];
    if tail.is_empty() {
        return None;
    }
    let reject = |reason| ScriptFrame {
        before: "",
        after: "",
        source: Err(reason),
    };
    let Some(body) = tail.strip_prefix(OPEN) else {
        return Some(reject(ScriptFrameError::Invalid));
    };
    let multiline = body.starts_with(['\r', '\n']);
    let close = if multiline {
        body.find("\n</garcon-script>").map(|end| end + 1)
    } else {
        body.find(CLOSE)
    };
    let Some(close) = close else {
        return Some(reject(ScriptFrameError::Invalid));
    };
    let (raw, after) = (&body[..close], &body[close + CLOSE.len()..]);
    let before = text[..start].trim_end();
    let mut trailing = after.lines();
    let closing_line = trailing.next().unwrap_or_default();
    let mut suffix_fence = CodeFence::default();
    if mixed
        || !multiline && raw.contains(OPEN)
        || raw.lines().any(|line| candidate(line.trim_start()))
        || closing_line.contains("<garcon-")
        || closing_line.contains(CLOSE)
        || trailing
            .any(|line| !suffix_fence.accept(line) && (other_markup(line) || line.contains(CLOSE)))
    {
        return Some(reject(ScriptFrameError::Mixed));
    }
    let text_after = after.trim_start();
    let blank = &after[..after.len() - text_after.len()];
    let after = match blank.rfind('\n') {
        Some(end) if !text_after.is_empty() => &after[end + 1..],
        None if !text_after.is_empty() => after.trim_start_matches([' ', '\t', '\r']),
        _ => "",
    };
    let source = if raw.contains('\n') {
        let Some(lines) = raw.strip_prefix("\r\n").or_else(|| raw.strip_prefix('\n')) else {
            return Some(reject(ScriptFrameError::Invalid));
        };
        if !raw.ends_with('\n') {
            return Some(reject(ScriptFrameError::Invalid));
        }
        lines
            .strip_suffix("\r\n")
            .or_else(|| lines.strip_suffix('\n'))
            .unwrap_or(lines)
    } else if closing_line.trim().is_empty() {
        raw
    } else {
        return Some(reject(ScriptFrameError::Invalid));
    };
    let source = if source.len() > SCRIPT_MAX_SOURCE_BYTES {
        Err(ScriptFrameError::TooLarge)
    } else if source.trim().is_empty()
        || source.contains('\0')
        || source.lines().any(|line| line.contains('\r'))
    {
        Err(ScriptFrameError::Invalid)
    } else {
        Ok(source)
    };
    Some(ScriptFrame {
        before,
        after,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assistant(content: &str) -> AssistantMessage {
        AssistantMessage {
            timestamp: String::new(),
            content: content.into(),
            questions: None,
        }
    }

    #[test]
    fn keeps_raw_python_and_line_numbers_at_either_edge() {
        let source = "if 2 < 3:\r\n  return '&amp;'";
        let script = format!("{OPEN}\r\n{source}\r\n{CLOSE}");
        for (text, before, after) in [
            (format!("{script}\nReport."), "", "Report."),
            (format!("{script} \u{a0}Report."), "", "\u{a0}Report."),
            (format!("Report.\n{script}"), "Report.", ""),
        ] {
            let message = assistant(&text);
            let frame = extract_script(&message).unwrap();
            assert_eq!(frame.source, Ok(source));
            assert_eq!(frame.before, before);
            assert_eq!(frame.after, after);
        }
        assert_eq!(
            extract_script(&assistant("<garcon-script>return None</garcon-script>"))
                .unwrap()
                .source,
            Ok("return None")
        );
    }

    #[test]
    fn text_before_and_after_a_complete_block_is_preserved() {
        for separator in ["", "\n"] {
            let message = assistant(&format!(
                "Intro\n<garcon-script>\nreturn 1\n</garcon-script>{separator}Report."
            ));
            let frame = extract_script(&message).unwrap();
            assert_eq!(frame.source, Ok("return 1"));
            assert_eq!(frame.before, "Intro");
            assert_eq!(frame.after, "Report.");
            assert_eq!(frame.final_text(), "Intro\n\nReport.");
        }
    }

    #[test]
    fn preserves_the_first_content_lines_indentation_after_the_block() {
        let message = assistant("<garcon-script>\nreturn 1\n</garcon-script> \t\n \n    # example");
        let frame = extract_script(&message).unwrap();
        assert_eq!(frame.source, Ok("return 1"));
        assert_eq!(frame.after, "    # example");
    }

    #[test]
    fn closing_line_cannot_hide_commands_or_turn_a_sentence_into_a_script() {
        let sentence = assistant("<garcon-script>f()</garcon-script> does X.");
        assert_eq!(
            extract_script(&sentence).unwrap().source,
            Err(ScriptFrameError::Invalid)
        );
        let block = "<garcon-script>\nreturn 1\n</garcon-script>";
        for tail in [
            " text <garcon-get-chat-id />",
            "```\n<garcon-script>return 2</garcon-script>",
            " text </garcon-script>",
        ] {
            let message = assistant(&format!("{block}{tail}"));
            assert_eq!(
                extract_script(&message).unwrap().source,
                Err(ScriptFrameError::Mixed)
            );
        }
        let fenced = assistant(&format!(
            "{block}\n```\n<garcon-script>return 2</garcon-script>\n```"
        ));
        assert_eq!(extract_script(&fenced).unwrap().source, Ok("return 1"));
    }

    #[test]
    fn quoted_code_and_replies_are_inert() {
        for text in [
            "> <garcon-script>return True</garcon-script>",
            "Example: <garcon-script>return True</garcon-script>",
            "    <garcon-script>return True</garcon-script>",
            "<garcon-script-result>OK</garcon-script-result>",
            "````\n```\n<garcon-script>return True</garcon-script>",
            "~~~python\n<garcon-script>return True</garcon-script>\n~~~",
        ] {
            assert!(extract_script(&assistant(text)).is_none(), "{text}");
        }
    }

    #[test]
    fn a_block_quoted_inside_a_line_is_script_text() {
        let source =
            r#"return start_child_chat("End with\n<garcon-script>\nreturn\n</garcon-script>")"#;
        let message = assistant(&format!("{OPEN}\n{source}\n{CLOSE}"));
        assert_eq!(extract_script(&message).unwrap().source, Ok(source));
    }

    #[test]
    fn a_quoted_message_is_script_text() {
        let envelope = "<garcon-message from=\"1787974832309199\">\nReview\n</garcon-message>";
        let source = format!("return reply_parent('''Forwarded:\n{envelope}\n''')");
        let block = format!("{OPEN}\n{source}\n{CLOSE}");
        let message = assistant(&block);
        assert_eq!(
            extract_script(&message).unwrap().source,
            Ok(source.as_str())
        );
        let mixed = assistant(&format!("{block}\n<garcon-get-chat-id />"));
        assert_eq!(
            extract_script(&mixed).unwrap().source,
            Err(ScriptFrameError::Mixed)
        );
    }

    #[test]
    fn a_bad_edge_cannot_promote_an_inner_or_adjacent_command() {
        let script = format!("{OPEN}return 1{CLOSE}");
        for text in [
            format!("{OPEN}\n<garcon-get-chat-id />"),
            format!("<garcon-get-chat-id />\n{script}"),
            format!("{script}\n<garcon-workflow-signal signal=\"a\"></garcon-workflow-signal>"),
            format!("{script}\n{script}"),
            format!("{OPEN}\n{script}\n{CLOSE}"),
            format!("{OPEN}return 1\n{CLOSE}"),
            format!("{OPEN}{}{CLOSE}", "x".repeat(SCRIPT_MAX_SOURCE_BYTES + 1)),
        ] {
            assert!(extract_script(&assistant(&text)).unwrap().source.is_err());
        }
    }
}
