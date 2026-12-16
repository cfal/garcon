use std::collections::HashSet;

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    garcon_commands::extract_garcon_commands,
    preambles::{normalize_preamble, normalize_preamble_definition_input, render_preamble_content},
    template_tokens::{RuntimeTemplateValues, TEMPLATE_VALIDATION_VALUES},
};
use serde_json::{Value, json};

use super::super::catalog_budget::composition_violation;
use super::*;

const AT: &str = "2026-09-15T00:00:00.000Z";
const CHAT: &str = "1000000000000001";
const VALUES: RuntimeTemplateValues<&str> = RuntimeTemplateValues {
    chat_id: CHAT,
    ..TEMPLATE_VALIDATION_VALUES
};

fn bundled(title: &str) -> PreambleDefinition {
    definitions()
        .unwrap()
        .into_iter()
        .find(|entry| entry.definition.title == title)
        .unwrap_or_else(|| panic!("missing bundled preamble: {title}"))
        .definition
}

fn example_commands(title: &str) -> Vec<Value> {
    let rendered = render_preamble_content(&bundled(title).content, &VALUES).unwrap();
    rendered
        .split("```text\n")
        .skip(1)
        .flat_map(|fence| {
            let (example, _) = fence.split_once("\n```").expect("closed example fence");
            let message = ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: example.into(),
                questions: None,
            });
            let result =
                extract_garcon_commands(&message).expect("example parsed as Garcon commands");
            assert!(result.message.is_none(), "{example}: {:?}", result.message);
            result
                .commands
                .into_iter()
                .map(|command| serde_json::to_value(command).unwrap())
        })
        .collect()
}

#[test]
fn defines_two_valid_unique_disabled_global_entries_within_the_shared_budget() {
    let entries = definitions().unwrap();
    assert!(
        entries
            .iter()
            .map(|entry| entry.definition.title.as_str())
            .eq(["Garcon: Chat identity", "Garcon: Captain",])
    );
    assert_eq!(
        entries
            .iter()
            .map(|entry| &entry.id)
            .collect::<HashSet<_>>()
            .len(),
        entries.len()
    );
    let enabled: Vec<_> = entries.into_iter().map(|entry| {
        let definition = serde_json::to_value(&entry.definition).unwrap();
        assert_eq!(definition, json!({
            "enabled":false, "title":entry.definition.title, "content":entry.definition.content,
            "scope":{"type":"global"}, "agentIds":[], "tagFilter":{"mode":"any","tags":[]},
        }));
        assert_eq!(normalize_preamble_definition_input(&definition), Some(entry.definition.clone()));
        let mut payload = definition;
        payload["id"] = json!(entry.id);
        payload["createdAt"] = json!(AT);
        payload["updatedAt"] = json!(AT);
        let mut parsed = normalize_preamble(&payload).unwrap();
        assert_eq!(parsed.definition, entry.definition);
        assert_eq!(parsed.id, entry.id);
        parsed.definition.enabled = true;
        parsed
    }).collect();
    assert!(composition_violation(&enabled).unwrap().is_none());
}

#[test]
fn teaches_only_identity_bootstrap_and_script_actions() {
    assert_eq!(
        example_commands("Garcon: Chat identity"),
        [json!({"type":"get-chat-id"})]
    );
    let captain = bundled("Garcon: Captain");
    assert!(captain.content.contains("<garcon-get-chat-id />"));
    assert!(captain.content.contains("<garcon-script>"));
}
