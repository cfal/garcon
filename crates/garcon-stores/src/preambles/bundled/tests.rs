use std::collections::HashSet;

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    garcon_commands::extract_garcon_commands,
    preambles::{
        PREAMBLE_COMBINED_MAX_LENGTH, PREAMBLE_CONTENT_MAX_LENGTH, normalize_preamble,
        normalize_preamble_definition_input, render_preamble_content,
    },
    template_tokens::{RuntimeTemplateValues, TEMPLATE_VALIDATION_VALUES},
    ticket_commands::TICKET_ACTIONS,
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
            assert!(result.issues.is_empty(), "{example}: {:?}", result.issues);
            assert!(result.message.is_none(), "{example}: {:?}", result.message);
            result
                .commands
                .into_iter()
                .map(|command| serde_json::to_value(command).unwrap())
        })
        .collect()
}

#[test]
fn bundled_entries_are_unique_disabled_global_and_within_the_shared_budget() {
    let mut entries = definitions().unwrap();
    entries.extend(script_definitions().unwrap());
    assert!(
        entries
            .iter()
            .map(|entry| entry.definition.title.as_str())
            .eq([
                "Garcon: Chat identity",
                "Garcon: Inter-chat messages",
                "Garcon: Delegated agents",
                "Garcon: Scheduled prompts",
                "Garcon: Tickets",
                "Garcon: Script (overlap)",
                "Garcon: Manager",
                "Garcon: Amp",
                "Garcon: Captain",
            ])
    );
    assert_eq!(
        entries
            .iter()
            .map(|entry| &entry.id)
            .collect::<HashSet<_>>()
            .len(),
        entries.len()
    );
    let enabled: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            let definition = serde_json::to_value(&entry.definition).unwrap();
            let mut expected = json!({
                "enabled":false, "title":entry.definition.title, "content":entry.definition.content,
                "scope":{"type":"global"}, "agentIds":[], "tagFilter":{"mode":"any","tags":[]},
            });
            if let Some(script) = &entry.definition.script {
                expected["script"] = json!(script);
            }
            assert_eq!(definition, expected);
            assert_eq!(
                normalize_preamble_definition_input(&definition),
                Some(entry.definition.clone())
            );
            let mut payload = definition;
            payload["id"] = json!(entry.id);
            payload["createdAt"] = json!(AT);
            payload["updatedAt"] = json!(AT);
            let mut parsed = normalize_preamble(&payload).unwrap();
            assert_eq!(parsed.definition, entry.definition);
            assert_eq!(parsed.id, entry.id);
            parsed.definition.enabled = true;
            parsed
        })
        .collect();
    assert!(composition_violation(&enabled).unwrap().is_none());
}

#[test]
fn bundled_amp_guidance_ends_the_turn_for_the_ordered_aggregate_callback() {
    let entries = script_definitions().unwrap();
    let amp = entries
        .iter()
        .find(|entry| entry.definition.title == "Garcon: Amp")
        .unwrap();
    let library = amp.definition.script.as_ref().unwrap().library();
    let guidance = super::super::scripts::guidance(&library.groups["default"]);
    let guidance = guidance.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(guidance.contains("The receipt only confirms launch"));
    assert!(guidance.contains("Continue only independent work on stable targets"));
    assert!(guidance.contains("End the current turn once independent work runs out"));
    assert!(guidance.contains("The callback can arrive during work or start a new turn"));
    assert!(guidance.contains("Never sleep or poll to keep the turn open"));
    assert!(guidance.contains("Match the one ordered aggregate by watch_id"));
}

#[test]
fn bundled_script_guidance_fits_individual_and_combined_utf16_limits() {
    let entries = script_definitions().unwrap();
    let scripts: Vec<_> = entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.definition.title.as_str(),
                "Garcon: Manager" | "Garcon: Amp" | "Garcon: Captain"
            )
        })
        .collect();
    assert_eq!(scripts.len(), 3);
    let mut combined = 0;
    for entry in scripts {
        let library = entry.definition.script.as_ref().unwrap().library();
        for (id, group) in &library.groups {
            let content = super::super::scripts::guidance(group);
            assert!(garcon_js::utf16::len(&content) <= PREAMBLE_CONTENT_MAX_LENGTH);
            if id == "default" {
                combined += garcon_js::utf16::len(&content);
            }
        }
    }
    assert!(combined <= PREAMBLE_COMBINED_MAX_LENGTH);
}

#[test]
fn bundled_script_selected_code_fits_the_combined_selected_limit() {
    use garcon_contract::script_library::{MAX_LIBRARY_BYTES, MAX_SELECTED_BYTES};
    let entries = script_definitions().unwrap();
    let scripts: Vec<_> = entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.definition.title.as_str(),
                "Garcon: Manager" | "Garcon: Amp" | "Garcon: Captain"
            )
        })
        .collect();
    assert_eq!(scripts.len(), 3);
    let mut combined = 0;
    for entry in scripts {
        let selected = entry
            .definition
            .script
            .as_ref()
            .unwrap()
            .library()
            .select(&entry.id, "default")
            .unwrap();
        assert!(selected.source.len() <= MAX_LIBRARY_BYTES);
        combined += selected.source.len();
    }
    assert!(combined <= MAX_SELECTED_BYTES);
}

#[test]
fn teaches_chat_identity_and_message_commands_accepted_by_the_current_grammar() {
    assert_eq!(
        example_commands("Garcon: Chat identity"),
        [json!({"type":"get-chat-id"})]
    );
    assert_eq!(
        example_commands("Garcon: Inter-chat messages"),
        [json!({
            "type":"send-message","recipients":[CHAT,"1000000000000002"],
            "hideSender":false,"body":"Build status requested.",
        })]
    );
}

#[test]
fn teaches_inherited_delegation_resume_stop_and_removal_commands() {
    let commands = example_commands("Garcon: Delegated agents");
    assert!(
        commands
            .iter()
            .map(|command| command["type"].as_str().unwrap())
            .eq(["start-agent", "resume-agent", "stop-agent", "stop-agent"])
    );
    for field in ["agentId", "providerId", "model", "reasoningEffort"] {
        assert_eq!(commands[0].get(field), Some(&Value::Null), "{field}");
    }
    assert_eq!(
        commands[0]["prompt"],
        "Inspect the requested code, including List<String> and checks && build, and report findings."
    );
    assert_eq!(commands[3]["remove"], true);
}

#[test]
fn preserves_the_literal_chat_id_token_while_teaching_valid_schedules() {
    let definition = bundled("Garcon: Scheduled prompts");
    assert_eq!(definition.content.matches(r"\{{chat_id}}").count(), 2);
    let rendered = render_preamble_content(&definition.content, &VALUES).unwrap();
    assert!(!rendered.contains(&format!("for {CHAT}")));
    assert_eq!(rendered.matches("{{chat_id}}").count(), 2);
    let commands = example_commands("Garcon: Scheduled prompts");
    assert!(
        commands
            .iter()
            .map(|command| command["type"].as_str().unwrap())
            .eq(["schedule"; 3])
    );
    assert_eq!(commands[2]["intervalMinutes"], 1_440);
    assert_eq!(
        commands[2]["body"],
        "Send the daily status for {{chat_id}}."
    );
}

#[test]
fn teaches_every_ticket_command_accepted_by_the_current_grammar() {
    let commands = example_commands("Garcon: Tickets");
    let mut actions: Vec<_> = commands
        .iter()
        .filter_map(|command| command["payload"]["action"].as_str())
        .collect();
    actions.sort_unstable();
    let mut expected = TICKET_ACTIONS.to_vec();
    expected.sort_unstable();
    assert_eq!(actions, expected);
}
