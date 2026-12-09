//! The Garcon stop-agent command, shared with `contract/garcon-stop-agent.ts`.

use serde::Serialize;

use crate::chat_id::ChatId;
use crate::garcon_command_envelope::parse_garcon_command_envelope;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum StopAgentTag {
    StopAgent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GarconStopAgentCommand {
    #[serde(rename = "type")]
    kind: StopAgentTag,
    pub chat_id: ChatId,
    pub remove: bool,
}

pub fn parse_garcon_stop_agent(content: &str) -> Option<GarconStopAgentCommand> {
    let envelope =
        parse_garcon_command_envelope(content, "garcon-stop-agent", &["chat-id", "remove"])?;
    if !envelope.self_closing {
        return None;
    }
    let remove = match envelope.attributes.get("remove").map(String::as_str) {
        None | Some("false") => false,
        Some("true") => true,
        _ => return None,
    };
    let chat_id = ChatId::parse_str(envelope.attributes.get("chat-id")?).ok()?;
    Some(GarconStopAgentCommand {
        kind: StopAgentTag::StopAgent,
        chat_id,
        remove,
    })
}
#[cfg(test)]
mod tests {
    use crate::{
        chat_types::{AssistantMessage, ChatMessage},
        garcon_commands::{GarconCommandTransform, extract_garcon_commands},
    };
    use serde_json::json;

    const CHAT: &str = "2000000000000000";
    const STOP: &str = r#"<garcon-stop-agent chat-id="2000000000000000" />"#;

    fn transform(content: &str) -> Option<GarconCommandTransform> {
        extract_garcon_commands(&ChatMessage::Assistant(AssistantMessage {
            timestamp: String::new(),
            content: content.into(),
            questions: None,
        }))
    }

    #[test]
    fn rejects_malformed_stop() {
        let prefix = format!(r#"<garcon-stop-agent chat-id="{CHAT}""#);
        let mut malformed = vec![
            "<garcon-stop-agent />".into(),
            STOP.replace(CHAT, "invalid"),
            format!(r#"{prefix} chat-id="{CHAT}" />"#),
            format!("{prefix}></garcon-stop-agent>"),
            format!("{prefix}>body</garcon-stop-agent>"),
            prefix.clone(),
        ];
        malformed.extend(
            ["True", "FALSE", "1", "0", " false ", ""]
                .map(|value| format!(r#"{prefix} remove="{value}" />"#)),
        );
        malformed.extend(
            [r#"ref="stop""#, r#"async="true""#, r#"unknown="value""#]
                .map(|attribute| format!("{prefix} {attribute} />")),
        );
        for content in malformed {
            assert!(super::parse_garcon_stop_agent(&content).is_none());
            for (text, edge) in [
                (format!("Retained\n{content}"), "trailing"),
                (content, "leading"),
            ] {
                let result = transform(&text).unwrap();
                assert!(result.commands.is_empty(), "{text}");
                assert_eq!(
                    json!(result.issues),
                    json!([{"command": "stop-agent", "reason": "malformed", "edge": edge}]),
                    "{text}"
                );
                assert_eq!(result.message.unwrap().content, text);
            }
        }
    }

    #[test]
    fn extracts_mixed_edge_commands_in_source_order_and_preserves_retained_text() {
        let text = format!(
            "{STOP}\n<garcon-get-chat-id />\nRetained\n<garcon-stop-agent chat-id=\"{CHAT}\" remove=\"true\" />"
        );
        let result = transform(&text).unwrap();
        let commands = result
            .commands
            .iter()
            .map(|command| json!(command)["type"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            commands,
            ["stop-agent", "get-chat-id", "stop-agent"].map(|kind| json!(kind))
        );
        assert_eq!(result.message.unwrap().content, "Retained");

        let result = transform(&format!("{STOP}\n\n")).unwrap();
        assert!(result.message.is_none());
        assert_eq!(
            json!(result.commands),
            json!([{"type": "stop-agent", "chatId": CHAT, "remove": false}])
        );
    }

    #[test]
    fn does_not_execute_nested_or_non_edge_commands() {
        for input in [
            format!("Text\n{STOP}\nMore text"),
            format!("```xml\n{STOP}\n```"),
        ] {
            assert!(transform(&input).is_none_or(|result| result.commands.is_empty()));
        }
    }

    #[test]
    fn keeps_a_nested_stop_inside_the_literal_resume_prompt() {
        let input = format!(
            "<garcon-resume-agent ref=\"nested\" chat-id=\"{CHAT}\">\n{STOP}\n</garcon-resume-agent>"
        );
        let result = transform(&input).unwrap();
        assert_eq!(
            json!(result.commands),
            json!([{"type": "resume-agent", "ref": "nested", "chatId": CHAT, "async": false, "prompt": STOP}])
        );
    }
}
