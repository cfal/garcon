use garcon_js::json::parse_well_formed;
use serde::Serialize;

use crate::{
    chat_types::AssistantMessage,
    garcon_command_envelope::{invalid_text_controls, parse_garcon_xml_envelope},
};

const GARCON_WORKFLOW_SIGNAL_NAME: &str = "garcon-workflow-signal";
const GARCON_WORKFLOW_SIGNAL_OPEN: &str = "<garcon-workflow-signal";
const GARCON_WORKFLOW_SIGNAL_CLOSE: &str = "</garcon-workflow-signal>";
pub const WORKFLOW_SIGNAL_NAME_MAX_BYTES: usize = 64;
pub const WORKFLOW_SIGNAL_KEY_MAX_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GarconWorkflowSignal {
    pub signal: String,
    pub key: String,
    pub payload_json: String,
}

pub fn parse_garcon_workflow_signal(content: &str) -> Option<GarconWorkflowSignal> {
    let envelope =
        parse_garcon_xml_envelope(content, GARCON_WORKFLOW_SIGNAL_NAME, &["signal", "key"])?;
    if envelope.self_closing {
        return None;
    }
    let signal = envelope.attributes.get("signal")?;
    let key = envelope.attributes.get("key")?;
    if !is_signal_name(signal) || !is_item_key(key) {
        return None;
    }
    let payload_json = envelope
        .body
        .trim_matches(|unit| matches!(unit, ' ' | '\t' | '\r' | '\n'));
    parse_well_formed(payload_json).ok()?;
    Some(GarconWorkflowSignal {
        signal: signal.clone(),
        key: key.clone(),
        payload_json: payload_json.to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum WorkflowSignalExtraction {
    Signals {
        message: Option<AssistantMessage>,
        signals: Vec<GarconWorkflowSignal>,
    },
    Malformed,
}

pub fn extract_trailing_workflow_signals(
    message: &AssistantMessage,
) -> Option<WorkflowSignalExtraction> {
    if message.questions.is_some() {
        return None;
    }
    let content = message.content.as_str();
    let mut end = content.trim_end().len();
    let mut signals = Vec::new();
    while content[..end].ends_with(GARCON_WORKFLOW_SIGNAL_CLOSE) {
        let head = &content[..end];
        let Some(start) = head
            .rfind(GARCON_WORKFLOW_SIGNAL_OPEN)
            .filter(|&start| start == 0 || head.as_bytes()[start - 1] == b'\n')
        else {
            return Some(WorkflowSignalExtraction::Malformed);
        };
        let Some(signal) = parse_garcon_workflow_signal(&head[start..]) else {
            return Some(WorkflowSignalExtraction::Malformed);
        };
        signals.push(signal);
        end = content[..start].trim_end().len();
    }
    if signals.is_empty() || has_open_fence(&content[..end]) {
        return None;
    }
    signals.reverse();
    let remainder = &content[..end];
    Some(WorkflowSignalExtraction::Signals {
        message: (!remainder.trim().is_empty()).then(|| AssistantMessage {
            timestamp: message.timestamp.clone(),
            content: remainder.to_owned(),
            questions: None,
        }),
        signals,
    })
}

fn has_open_fence(content: &str) -> bool {
    content
        .lines()
        .filter(|line| {
            let indent = line.len() - line.trim_start_matches(' ').len();
            let line = line.trim_start_matches(' ');
            indent <= 3 && (line.starts_with("```") || line.starts_with("~~~"))
        })
        .count()
        % 2
        == 1
}

pub fn is_signal_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= WORKFLOW_SIGNAL_NAME_MAX_BYTES
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

pub fn is_item_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= WORKFLOW_SIGNAL_KEY_MAX_BYTES
        && value.trim() == value
        && !invalid_text_controls(value)
        && !value.contains(['\t', '\r', '\n'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chat_types::ChatMessage, garcon_commands::extract_garcon_commands};

    const SIGNAL: &str =
        r#"<garcon-workflow-signal signal="finding" key="F-9">{"n":1}</garcon-workflow-signal>"#;

    fn assistant(content: &str) -> AssistantMessage {
        AssistantMessage {
            timestamp: String::new(),
            content: content.into(),
            questions: None,
        }
    }

    fn finding(key: &str, payload_json: &str) -> GarconWorkflowSignal {
        GarconWorkflowSignal {
            signal: "finding".into(),
            key: key.into(),
            payload_json: payload_json.into(),
        }
    }

    #[test]
    fn parses_a_keyed_signal_and_keeps_the_payload_text_exactly() {
        let payload =
            r#"{"claim":"Synthetic finding","weight":12345678901234567890,"tags":["a&b"]}"#;
        let envelope = format!(
            r#"<garcon-workflow-signal signal="finding" key="F-7">{}</garcon-workflow-signal>"#,
            payload.replace('&', "&amp;")
        );
        assert_eq!(
            parse_garcon_workflow_signal(&envelope),
            Some(finding("F-7", payload))
        );
    }

    #[test]
    fn rejects_malformed_signals() {
        for content in [
            r#"<garcon-workflow-signal signal="finding" key="F-7" />"#,
            r#"<garcon-workflow-signal key="F-7">{}</garcon-workflow-signal>"#,
            r#"<garcon-workflow-signal signal="finding">{}</garcon-workflow-signal>"#,
            r#"<garcon-workflow-signal signal="Finding" key="F-7">{}</garcon-workflow-signal>"#,
            r#"<garcon-workflow-signal signal="finding" key="">{}</garcon-workflow-signal>"#,
            r#"<garcon-workflow-signal signal="finding" key=" F-7">{}</garcon-workflow-signal>"#,
            r#"<garcon-workflow-signal signal="finding" key="F-7">not json</garcon-workflow-signal>"#,
            r#"<garcon-workflow-signal signal="finding" key="F-7"></garcon-workflow-signal>"#,
            r#"<garcon-workflow-signal signal="finding" key="F-7" extra="x">{}</garcon-workflow-signal>"#,
        ] {
            assert!(parse_garcon_workflow_signal(content).is_none(), "{content}");
        }
    }

    #[test]
    fn extracts_trailing_signals_in_emission_order() {
        let second = r#"<garcon-workflow-signal signal="finding" key="F-10">{"n":2}</garcon-workflow-signal>"#;
        let extraction = extract_trailing_workflow_signals(&assistant(&format!(
            "Reported.\n{SIGNAL}\n{second}\n"
        )));
        assert_eq!(
            extraction,
            Some(WorkflowSignalExtraction::Signals {
                message: Some(assistant("Reported.")),
                signals: vec![finding("F-9", r#"{"n":1}"#), finding("F-10", r#"{"n":2}"#)],
            })
        );
        assert_eq!(
            extract_trailing_workflow_signals(&assistant(SIGNAL)),
            Some(WorkflowSignalExtraction::Signals {
                message: None,
                signals: vec![finding("F-9", r#"{"n":1}"#)],
            })
        );
    }

    #[test]
    fn leaves_quoted_inline_and_leading_signal_text_alone() {
        for content in [
            format!("```\n{SIGNAL}"),
            format!("Example:\n```\n{SIGNAL}\n```\nEnd of example."),
            format!("Inline {SIGNAL} text"),
            format!("{SIGNAL}\nTrailing prose."),
            "No signal here.".to_owned(),
        ] {
            assert_eq!(
                extract_trailing_workflow_signals(&assistant(&content)),
                None,
                "{content}"
            );
        }
    }

    #[test]
    fn a_malformed_trailing_signal_is_reported_without_partial_extraction() {
        let malformed =
            r#"<garcon-workflow-signal signal="finding" key="F-8">oops</garcon-workflow-signal>"#;
        for content in [
            format!("Text\n{malformed}"),
            format!("Text\n{malformed}\n{SIGNAL}"),
            format!("Text {SIGNAL}"),
        ] {
            assert_eq!(
                extract_trailing_workflow_signals(&assistant(&content)),
                Some(WorkflowSignalExtraction::Malformed),
                "{content}"
            );
        }
    }

    #[test]
    fn ordinary_command_extraction_never_consumes_signal_text() {
        let content = format!("Reported.\n{SIGNAL}");
        assert!(extract_garcon_commands(&ChatMessage::Assistant(assistant(&content))).is_none());
    }
}
