use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped, text};
use garcon_chats::registry_entry_codec::normalize_chat_registry_entry;
use garcon_contract::garcon_start_agent::parse_garcon_start_agent;
use garcon_execution::agent_start_selection_service::resolve_agent_start_selection;
use serde_json::{Value, json};

#[test]
fn replays_delegated_start_selection_on_the_captured_executor() {
    let fixture: Value =
        garcon_js::json::from_str(include_str!("fixtures/agent-start-selection.json")).unwrap();
    let defaults = serde_json::from_value(fixture["defaults"].clone()).unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/agent-start-selection");
    replay(dir, |name, args| {
        if name != "delegatedStartSelectionTrace" {
            return Err(CaseError::unhandled(name));
        }
        let attributes = text(name, args.first())?
            .ok_or_else(|| CaseError::undeliverable("missing command attributes"))?;
        let overrides = round_tripped(name, args.get(1))?
            .ok_or_else(|| CaseError::undeliverable("missing parent overrides"))?;
        let mut parent = fixture["parent"].as_object().unwrap().clone();
        parent.extend(
            overrides
                .as_object()
                .expect("parent override fixture")
                .clone(),
        );
        let parent = normalize_chat_registry_entry(&parent, "1783725900000000")
            .expect("valid parent fixture");
        let command = parse_garcon_start_agent(&format!(
            "<garcon-start-agent ref=\"task\" {attributes}>Synthetic.</garcon-start-agent>"
        ))
        .expect("valid delegated start fixture");
        Ok(
            match resolve_agent_start_selection(&fixture["catalog"], &command, &defaults, &parent) {
                Ok(result) => {
                    json!({"result":result, "wire":serde_json::to_string(&result).unwrap()})
                }
                Err(error) => json!({"error":{"code":error.code, "message":error.message}}),
            },
        )
    });
}
