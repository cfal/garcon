use crate::{chat_types::AssistantMessage, garcon_workflow_signal::CodeFence};

const OPEN: &str = "<garcon-script>";
const CLOSE: &str = "</garcon-script>";
pub const SCRIPT_SOURCE_MAX_BYTES: usize = 64 * 1024;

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
                "Place one complete script on its own line at the start or end of the message."
            }
            Self::Mixed => "Do not combine a script with other commands in one message.",
            Self::TooLarge => "Script source exceeds 64 KiB.",
        }
    }
}

#[derive(Debug)]
pub struct ScriptFrame<'a> {
    pub remainder: &'a str,
    pub source: Result<&'a str, ScriptFrameError>,
}

impl ScriptFrame<'_> {
    pub fn remaining_message(&self, original: &AssistantMessage) -> Option<AssistantMessage> {
        (!self.remainder.is_empty()).then(|| AssistantMessage {
            timestamp: original.timestamp.clone(),
            content: self.remainder.to_owned(),
            questions: None,
        })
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
        remainder: "",
        source: Err(reason),
    };
    let Some(body) = tail.strip_prefix(OPEN) else {
        return Some(reject(ScriptFrameError::Invalid));
    };
    let Some((raw, after)) = body.split_once(CLOSE) else {
        return Some(reject(ScriptFrameError::Invalid));
    };
    let before = text[..start].trim_end();
    let mut suffix_fence = CodeFence::default();
    if mixed
        || raw.contains(OPEN)
        || raw.lines().any(other_markup)
        || after
            .lines()
            .any(|line| !suffix_fence.accept(line) && (other_markup(line) || line.contains(CLOSE)))
    {
        return Some(reject(ScriptFrameError::Mixed));
    }
    let suffix = after.trim_start();
    if (!before.is_empty() && !suffix.is_empty())
        || !after
            .split('\n')
            .next()
            .unwrap_or_default()
            .trim()
            .is_empty()
    {
        return Some(reject(ScriptFrameError::Invalid));
    }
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
    } else {
        raw
    };
    let source = if source.len() > SCRIPT_SOURCE_MAX_BYTES {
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
        remainder: if before.is_empty() { suffix } else { before },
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
    fn keeps_raw_lua_and_line_numbers_at_either_edge() {
        let source = "if 2 < 3 then\r\n  return '&amp;'\r\nend";
        let script = format!("{OPEN}\r\n{source}\r\n{CLOSE}");
        for text in [format!("{script}\nReport."), format!("Report.\n{script}")] {
            let message = assistant(&text);
            let frame = extract_script(&message).unwrap();
            assert_eq!(frame.source, Ok(source));
            assert_eq!(frame.remainder, "Report.");
        }
        assert_eq!(
            extract_script(&assistant("<garcon-script>return nil</garcon-script>"))
                .unwrap()
                .source,
            Ok("return nil")
        );
    }

    #[test]
    fn quoted_code_and_replies_are_inert() {
        for text in [
            "> <garcon-script>return true</garcon-script>",
            "Example: <garcon-script>return true</garcon-script>",
            "    <garcon-script>return true</garcon-script>",
            "<garcon-script-result>OK</garcon-script-result>",
            "````\n```\n<garcon-script>return true</garcon-script>",
            "~~~lua\n<garcon-script>return true</garcon-script>\n~~~",
        ] {
            assert!(extract_script(&assistant(text)).is_none(), "{text}");
        }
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
            format!("{script} trailing"),
            format!("{OPEN}{}{CLOSE}", "x".repeat(SCRIPT_SOURCE_MAX_BYTES + 1)),
        ] {
            assert!(extract_script(&assistant(&text)).unwrap().source.is_err());
        }
    }
}
