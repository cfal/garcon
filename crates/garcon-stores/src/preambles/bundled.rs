use garcon_contract::preambles::{
    Preamble, PreambleDefinition, PreambleKind, PreambleScope, PreambleTagFilter,
    PreambleTagMatchMode, RestorablePreamble, ScriptSource,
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
        python_definition(
            "02c4ff52-571d-437e-b0ce-9785b0f5918d",
            "Script: garcon-manager",
            include_str!("garcon-manager.py"),
        ),
    ]);
    definitions.push(script_definition());
    Ok(definitions)
}

fn python_definition(id: &str, title: &str, source: &str) -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: id.to_owned(),
        definition: PreambleDefinition {
            text_error: None,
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

pub(super) fn restorable(
    entries: &[Preamble],
    retired: &[String],
) -> Vec<RestorablePreamble> {
    if !retired.iter().any(|id| is_shipped_id(id))
        && !entries
            .iter()
            .any(|entry| is_shipped_id(&entry.id) && entry.kind != PreambleKind::BuiltIn)
    {
        return Vec::new();
    }
    definitions().map_or_else(|_| Vec::new(), |definitions| {
        definitions
            .into_iter()
            .filter_map(|bundle| {
                let deleted = retired.contains(&bundle.id);
                let edited = entries
                    .iter()
                    .any(|entry| entry.id == bundle.id && entry.kind != PreambleKind::BuiltIn);
                (deleted || edited).then_some(RestorablePreamble {
                    id: bundle.id,
                    title: bundle.definition.title,
                    deleted,
                })
            })
            .collect()
    })
}

pub(super) fn is_shipped_id(id: &str) -> bool {
    matches!(
        id,
        SCRIPT_PREAMBLE_ID
            | "5c3a9b1c-f675-4bca-9a8f-239cd4c38b87"
            | "36edcbed-0d64-4d8e-b3df-3f1b1f8602b9"
            | "3462ad70-c497-4009-b11a-79474dfb292a"
            | "d5597052-6f66-4564-b9fa-bd8660725c47"
            | "9b0a6bc3-92fc-4472-9cb9-8481590111f3"
            | "5eb1abe3-188b-407f-aa9d-4ca4ed065c66"
            | "cd0161e4-f5ab-4f2e-ab25-1db7347d742b"
            | "f12a27a5-3ae9-455e-acfe-058123a61a5c"
            | "e553cc77-d8e1-4694-be4a-79b9eacb688e"
            | "c1f63d3a-573c-4f1c-a0d8-1461eef8bd8e"
            | "0b1f11f5-07ed-4b7c-a4d8-d1f50e1a3a41"
            | "b8d27419-1996-4e4a-a339-598a0c5aae78"
            | "02c4ff52-571d-437e-b0ce-9785b0f5918d"
    )
}

pub(super) fn shipped_definition(id: &str) -> Option<BundledPreambleDefinition> {
    let scripted = match id {
        SCRIPT_PREAMBLE_ID => return Some(script_definition()),
        "cd0161e4-f5ab-4f2e-ab25-1db7347d742b" => (
            "Script: garcon-captain",
            include_str!("garcon-captain.py"),
        ),
        "f12a27a5-3ae9-455e-acfe-058123a61a5c" => {
            ("Script: garcon-agent", include_str!("garcon-agent.py"))
        }
        "e553cc77-d8e1-4694-be4a-79b9eacb688e" => {
            ("Script: garcon-task", include_str!("garcon-task.py"))
        }
        "c1f63d3a-573c-4f1c-a0d8-1461eef8bd8e" => (
            "Script: garcon-message",
            include_str!("garcon-message.py"),
        ),
        "0b1f11f5-07ed-4b7c-a4d8-d1f50e1a3a41" => (
            "Script: garcon-schedule",
            include_str!("garcon-schedule.py"),
        ),
        "b8d27419-1996-4e4a-a339-598a0c5aae78" => {
            ("Script: garcon-ticket", include_str!("garcon-ticket.py"))
        }
        "02c4ff52-571d-437e-b0ce-9785b0f5918d" => {
            ("Script: garcon-manager", include_str!("garcon-manager.py"))
        }
        _ if is_shipped_id(id) => {
            let definitions: Vec<BundledPreambleDefinition> =
                garcon_js::json::from_str(include_str!("bundled.json")).ok()?;
            return definitions.into_iter().find(|entry| entry.id == id);
        }
        _ => return None,
    };
    Some(python_definition(id, scripted.0, scripted.1))
}

pub(super) fn matches_shipped_definition(id: &str, definition: &PreambleDefinition) -> bool {
    shipped_definition(id).is_some_and(|bundle| {
        bundle.definition.title == definition.title
            && bundle.definition.snippet_short_name == definition.snippet_short_name
            && bundle.definition.content == definition.content
            && bundle.definition.script == definition.script
    })
}

pub(super) fn mark_built_in(entry: &mut Preamble) {
    let Some(bundle) = shipped_definition(&entry.id) else {
        return;
    };
    entry.kind = PreambleKind::BuiltIn;
    entry.definition.text_error = None;
    entry.definition.title = bundle.definition.title;
    entry.definition.snippet_short_name = bundle.definition.snippet_short_name;
    entry.definition.content.clear();
    entry.definition.script = None;
}

pub(super) fn resolve(entry: &Preamble) -> Preamble {
    if entry.kind != PreambleKind::BuiltIn {
        return entry.clone();
    }
    let mut resolved = entry.clone();
    if let Some(bundle) = shipped_definition(&entry.id) {
        resolved.definition.title = bundle.definition.title;
        resolved.definition.snippet_short_name = bundle.definition.snippet_short_name;
        resolved.definition.content = bundle.definition.content;
        resolved.definition.script = bundle.definition.script;
    }
    resolved
}

pub(super) fn resolve_entries(entries: &[Preamble]) -> Vec<Preamble> {
    entries.iter().map(resolve).collect()
}

pub(crate) const SCRIPT_PREAMBLE_ID: &str = "5bdf6aa6-6abe-4e97-8e40-be733a45c340";
const SCRIPT_PREAMBLE_MARKER: &str = "Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.";

pub(super) fn script_definition() -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: SCRIPT_PREAMBLE_ID.to_owned(),
        definition: PreambleDefinition {
            text_error: None,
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
