//! Ports `server-agents/factory/src/agents/factory/factory-text.ts` (TypeScript reference).

use garcon_contract::chat_types::{AssistantMessage, ChatMessage};
use garcon_js::trim;

pub fn is_factory_system_reminder_text(text: &str) -> bool {
    let text = trim(text);
    text.starts_with("<system-reminder") && text.ends_with("</system-reminder>")
}

pub fn visible_factory_assistant_text(text: &str) -> &str {
    trim(
        text.split_once("</think>")
            .map_or(text, |(_, visible)| visible),
    )
}

pub fn convert_factory_assistant_text(timestamp: &str, text: &str) -> Vec<ChatMessage> {
    let visible = visible_factory_assistant_text(text);
    if visible.is_empty() {
        return Vec::new();
    }
    vec![ChatMessage::Assistant(AssistantMessage {
        timestamp: timestamp.to_owned(),
        content: visible.to_owned(),
        questions: None,
    })]
}
