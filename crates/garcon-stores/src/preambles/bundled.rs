use std::sync::LazyLock;

use garcon_contract::preambles::{
    Preamble, PreambleDefinition, PreambleScope, PreambleTagFilter, PreambleTagMatchMode,
    RestorablePreamble, ScriptSource,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct BundledPreambleDefinition {
    pub id: String,
    #[serde(flatten)]
    pub definition: PreambleDefinition,
}

const PYTHON: [(&str, &str, &str); 9] = [
    (
        "cd0161e4-f5ab-4f2e-ab25-1db7347d742b",
        "garcon-captain",
        include_str!("garcon-captain.py"),
    ),
    (
        "f12a27a5-3ae9-455e-acfe-058123a61a5c",
        "garcon-agent",
        include_str!("garcon-agent.py"),
    ),
    (
        "e553cc77-d8e1-4694-be4a-79b9eacb688e",
        "garcon-task",
        include_str!("garcon-task.py"),
    ),
    (
        "c1f63d3a-573c-4f1c-a0d8-1461eef8bd8e",
        "garcon-message",
        include_str!("garcon-message.py"),
    ),
    (
        "0b1f11f5-07ed-4b7c-a4d8-d1f50e1a3a41",
        "garcon-schedule",
        include_str!("garcon-schedule.py"),
    ),
    (
        "b8d27419-1996-4e4a-a339-598a0c5aae78",
        "garcon-ticket",
        include_str!("garcon-ticket.py"),
    ),
    (
        "93741e2a-fc84-47c3-a3d6-7cb9851919ad",
        "garcon-amp",
        include_str!("garcon-amp.py"),
    ),
    (
        "02c4ff52-571d-437e-b0ce-9785b0f5918d",
        "garcon-manager",
        include_str!("garcon-manager.py"),
    ),
    (
        "a42f7939-4761-4aa5-8f5f-6d7ad9a28d41",
        "garcon-workflow",
        include_str!("garcon-workflow.py"),
    ),
];

static BUNDLED: LazyLock<Result<Vec<BundledPreambleDefinition>, String>> =
    LazyLock::new(|| {
        let mut definitions: Vec<BundledPreambleDefinition> =
            garcon_js::json::from_str(include_str!("bundled.json"))
                .map_err(|error| error.to_string())?;
        definitions.extend(PYTHON.map(|(id, title, source)| {
            definition(id, &format!("Script: {title}"), "", Some(source))
        }));
        definitions.push(script_definition());
        Ok(definitions)
    });

pub(super) fn definitions() -> Result<Vec<BundledPreambleDefinition>, String> {
    BUNDLED.clone()
}

fn definition(
    id: &str,
    title: &str,
    content: &str,
    source: Option<&str>,
) -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: id.to_owned(),
        definition: PreambleDefinition {
            text_error: None,
            enabled: false,
            title: title.to_owned(),
            snippet_short_name: None,
            script: source.map(ScriptSource::stored),
            content: content.to_owned(),
            scope: PreambleScope::Global,
            agent_ids: Vec::new(),
            tag_filter: PreambleTagFilter {
                mode: PreambleTagMatchMode::Any,
                tags: Vec::new(),
            },
        },
    }
}

pub(super) fn restorable(entries: &[Preamble], retired: &[String]) -> Vec<RestorablePreamble> {
    BUNDLED
        .as_ref()
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|bundle| {
            let deleted = retired.contains(&bundle.id);
            let edited = entries
                .iter()
                .any(|entry| entry.id == bundle.id && !entry.built_in);
            (deleted || edited).then_some(RestorablePreamble {
                id: bundle.id.clone(),
                title: bundle.definition.title.clone(),
                deleted,
            })
        })
        .collect()
}

pub(super) fn shipped_definition(id: &str) -> Option<&'static BundledPreambleDefinition> {
    BUNDLED.as_ref().ok()?.iter().find(|entry| entry.id == id)
}

pub(super) fn needs_builtin_upgrade(entry: &Preamble) -> bool {
    !entry.built_in
        && !entry.definition.unavailable()
        && (is_legacy_script_marker(entry)
            || matches_shipped_definition(&entry.id, &entry.definition))
}

pub(super) fn matches_shipped_definition(id: &str, definition: &PreambleDefinition) -> bool {
    shipped_definition(id).is_some_and(|bundle| {
        bundle.definition.title == definition.title
            && bundle.definition.snippet_short_name == definition.snippet_short_name
            && bundle.definition.content == definition.content
            && bundle.definition.script == definition.script
    })
}

pub(super) fn mark_built_in(entry: &mut Preamble) -> bool {
    let Some(bundle) = shipped_definition(&entry.id) else {
        return false;
    };
    entry.built_in = true;
    entry.definition.text_error = None;
    entry.definition.title.clone_from(&bundle.definition.title);
    entry
        .definition
        .snippet_short_name
        .clone_from(&bundle.definition.snippet_short_name);
    entry
        .definition
        .content
        .clone_from(&bundle.definition.content);
    entry
        .definition
        .script
        .clone_from(&bundle.definition.script);
    true
}

pub(crate) const SCRIPT_PREAMBLE_ID: &str = "5bdf6aa6-6abe-4e97-8e40-be733a45c340";
const SCRIPT_PREAMBLE_MARKER: &str = "Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.";

pub(super) fn script_definition() -> BundledPreambleDefinition {
    definition(
        SCRIPT_PREAMBLE_ID,
        "Script: all calls",
        SCRIPT_PREAMBLE_MARKER,
        None,
    )
}

fn is_legacy_script_marker(entry: &Preamble) -> bool {
    is_script_marker(entry)
        && entry.definition.title == "Garcon: Script (overlap)"
        && entry.definition.snippet_short_name.is_none()
}

pub(super) fn is_script_marker(entry: &Preamble) -> bool {
    entry.id == SCRIPT_PREAMBLE_ID && entry.definition.content == SCRIPT_PREAMBLE_MARKER
}

#[cfg(test)]
mod tests;
