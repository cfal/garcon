//! Ports `server-agents/amp/src/agents/amp/amp-stream-input.ts` (TypeScript reference).

use garcon_agents_common::shared::attachments::parse_attachment_data_url;
use garcon_contract::agent_execution::AgentAttachment;
use garcon_js::json::stringify;
use serde_json::{Map, Value, json};

pub fn build_amp_user_input(
    text: &str,
    request_id: &str,
    attachments: &[AgentAttachment],
    steer: bool,
) -> String {
    let mut content = vec![json!({ "type": "text", "text": text })];
    for attachment in attachments {
        let Some(source) = parse_attachment_data_url(Some(&attachment.data)) else {
            continue;
        };
        let mut part = Map::from_iter([("type".to_owned(), json!("image"))]);
        if let Some(name) = attachment.name.as_deref().filter(|name| !name.is_empty()) {
            part.insert("source_path".to_owned(), json!(name));
        }
        part.insert(
            "source".to_owned(),
            json!({ "type": "base64", "media_type": source.mime_type, "data": source.base64 }),
        );
        content.push(Value::Object(part));
    }
    let mut frame = Map::from_iter([
        ("type".to_owned(), json!("user")),
        ("request_id".to_owned(), json!(request_id)),
    ]);
    if steer {
        frame.insert("steer".to_owned(), json!(true));
    }
    frame.insert(
        "message".to_owned(),
        json!({ "role": "user", "content": content }),
    );
    stringify(&Value::Object(frame)) + "\n"
}
