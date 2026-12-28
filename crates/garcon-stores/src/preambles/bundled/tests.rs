use std::collections::HashSet;

use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    garcon_commands::extract_garcon_commands,
    preambles::{normalize_preamble, normalize_preamble_definition_input, render_preamble_content},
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
fn defines_fifteen_valid_unique_disabled_global_entries_and_script_or_garcon_ones_fit_together() {
    let entries = definitions().unwrap();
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
                "Garcon: Captain",
                "Script: garcon-captain",
                "Script: garcon-agent",
                "Script: garcon-task",
                "Script: garcon-message",
                "Script: garcon-schedule",
                "Script: garcon-ticket",
                "Script: garcon-amp",
                "Script: garcon-manager",
                "Script: all calls",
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
            if let Some(source) = &entry.definition.script {
                expected["content"] = json!("");
                expected["script"] = json!(source);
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
    let (script, garcon): (Vec<_>, Vec<_>) = enabled
        .into_iter()
        .partition(|entry| entry.definition.title.starts_with("Script:"));
    assert_eq!((script.len(), garcon.len()), (9, 6));
    for entries in [script, garcon] {
        assert!(composition_violation(&entries).unwrap().is_none());
    }
}

#[test]
fn unavailable_shipped_entries_are_not_upgraded() {
    let bundle = definitions().unwrap().remove(0);
    let mut entry = Preamble {
        id: bundle.id,
        definition: bundle.definition,
        built_in: false,
        created_at: AT.into(),
        updated_at: AT.into(),
    };
    entry.definition.text_error = Some("Combined limit exceeded".into());
    assert!(!needs_builtin_upgrade(&entry));
}

#[test]
fn generated_marker_recognition_allows_display_setting_edits() {
    let bundle = script_definition();
    let mut entry = Preamble {
        id: bundle.id,
        definition: bundle.definition,
        built_in: false,
        created_at: AT.into(),
        updated_at: AT.into(),
    };
    entry.definition.snippet_short_name = Some("scripts".into());
    assert!(is_script_marker(&entry));
    assert!(!needs_builtin_upgrade(&entry));

    entry.definition.snippet_short_name = None;
    entry.definition.title = "Custom script title".into();
    assert!(!needs_builtin_upgrade(&entry));
    assert!(is_script_marker(&entry));
}

#[test]
fn command_preambles_place_blocks_last_without_stale_edge_advice() {
    let command_entries: Vec<_> = definitions()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.id != SCRIPT_PREAMBLE_ID && entry.definition.script.is_none())
        .collect();
    assert_eq!(command_entries.len(), 6);
    for entry in command_entries {
        let content = &entry.definition.content;
        assert!(
            content.contains(
                "Make the block the last thing in your response and do not call a tool after it in the same response. Some providers condense text written before a tool call, and a block inside that text never reaches Garcon."
            ),
            "{}",
            entry.definition.title
        );
        for stale in [
            "beginning or end",
            "trailing edge",
            "chosen edge",
            "opposite side",
        ] {
            assert!(
                !content.contains(stale),
                "{}: {stale}",
                entry.definition.title
            );
        }
    }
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
