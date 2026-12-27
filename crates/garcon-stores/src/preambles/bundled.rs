use garcon_contract::preambles::{
    Preamble, PreambleDefinition, PreambleScope, PreambleTagFilter, PreambleTagMatchMode, ScriptSource,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct BundledPreambleDefinition {
    pub id: String,
    #[serde(flatten)]
    pub definition: PreambleDefinition,
}

pub(super) fn definitions() -> Result<Vec<BundledPreambleDefinition>, serde_json::Error> {
    let mut definitions: Vec<BundledPreambleDefinition> =
        garcon_js::json::from_str(include_str!("bundled.json"))?;
    definitions.extend([
        python_definition(
            "cd0161e4-f5ab-4f2e-ab25-1db7347d742b",
            "Script: garcon-captain",
            include_str!("garcon-captain.py"),
        ),
        python_definition(
            "f12a27a5-3ae9-455e-acfe-058123a61a5c",
            "Script: garcon-agent",
            include_str!("garcon-agent.py"),
        ),
        python_definition(
            "e553cc77-d8e1-4694-be4a-79b9eacb688e",
            "Script: garcon-task",
            include_str!("garcon-task.py"),
        ),
        python_definition(
            "c1f63d3a-573c-4f1c-a0d8-1461eef8bd8e",
            "Script: garcon-message",
            include_str!("garcon-message.py"),
        ),
        python_definition(
            "0b1f11f5-07ed-4b7c-a4d8-d1f50e1a3a41",
            "Script: garcon-schedule",
            include_str!("garcon-schedule.py"),
        ),
        python_definition(
            "b8d27419-1996-4e4a-a339-598a0c5aae78",
            "Script: garcon-ticket",
            include_str!("garcon-ticket.py"),
        ),
    ]);
    definitions.push(script_definition());
    Ok(definitions)
}

fn python_definition(id: &str, title: &str, source: &str) -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: id.to_owned(),
        definition: PreambleDefinition {
            enabled: false,
            title: title.to_owned(),
            snippet_short_name: None,
            script: Some(ScriptSource::stored(source)),
            content: String::new(),
            scope: PreambleScope::Global,
            agent_ids: Vec::new(),
            tag_filter: PreambleTagFilter {
                mode: PreambleTagMatchMode::Any,
                tags: Vec::new(),
            },
        },
    }
}

pub(crate) const SCRIPT_PREAMBLE_ID: &str = "5bdf6aa6-6abe-4e97-8e40-be733a45c340";
const SCRIPT_PREAMBLE_MARKER: &str = "Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.";

pub(super) fn script_definition() -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: SCRIPT_PREAMBLE_ID.to_owned(),
        definition: PreambleDefinition {
            enabled: false,
            title: "Script: all calls".to_owned(),
            snippet_short_name: None,
            script: None,
            content: SCRIPT_PREAMBLE_MARKER.to_owned(),
            scope: PreambleScope::Global,
            agent_ids: Vec::new(),
            tag_filter: PreambleTagFilter {
                mode: PreambleTagMatchMode::Any,
                tags: Vec::new(),
            },
        },
    }
}

pub(super) fn is_script_marker(entry: &Preamble) -> bool {
    entry.id == SCRIPT_PREAMBLE_ID && entry.definition.content == SCRIPT_PREAMBLE_MARKER
}

#[cfg(test)]
mod tests;
