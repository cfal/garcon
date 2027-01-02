use std::sync::LazyLock;

use garcon_contract::preambles::{
    Preamble, PreambleDefinition, PreambleScope, PreambleTagFilter, PreambleTagMatchMode,
    RestorablePreamble, ScriptSource,
};

#[derive(Debug, Clone)]
pub(super) struct BundledPreambleDefinition {
    pub id: String,
    pub definition: PreambleDefinition,
}

const PYTHON: [(&str, &str, &str, &str); 10] = [
    (
        "cd0161e4-f5ab-4f2e-ab25-1db7347d742b",
        "garcon-captain",
        "captain",
        include_str!("garcon-captain.py"),
    ),
    (
        "f12a27a5-3ae9-455e-acfe-058123a61a5c",
        "garcon-agent",
        "agent",
        include_str!("garcon-agent.py"),
    ),
    (
        "e553cc77-d8e1-4694-be4a-79b9eacb688e",
        "garcon-task",
        "task",
        include_str!("garcon-task.py"),
    ),
    (
        "c1f63d3a-573c-4f1c-a0d8-1461eef8bd8e",
        "garcon-message",
        "message",
        include_str!("garcon-message.py"),
    ),
    (
        "0b1f11f5-07ed-4b7c-a4d8-d1f50e1a3a41",
        "garcon-schedule",
        "schedule",
        include_str!("garcon-schedule.py"),
    ),
    (
        "b8d27419-1996-4e4a-a339-598a0c5aae78",
        "garcon-ticket",
        "ticket",
        include_str!("garcon-ticket.py"),
    ),
    (
        "93741e2a-fc84-47c3-a3d6-7cb9851919ad",
        "garcon-amp",
        "amp",
        include_str!("garcon-amp.py"),
    ),
    (
        "02c4ff52-571d-437e-b0ce-9785b0f5918d",
        "garcon-manager",
        "manager",
        include_str!("garcon-manager.py"),
    ),
    (
        "a42f7939-4761-4aa5-8f5f-6d7ad9a28d41",
        "garcon-workflow",
        "workflow",
        include_str!("garcon-workflow.py"),
    ),
    (
        "6ec43c6b-1826-4e4a-b45a-37222f1806cd",
        "garcon-snippets",
        "snippets",
        include_str!("garcon-snippets.py"),
    ),
];

static BUNDLED: LazyLock<Vec<BundledPreambleDefinition>> = LazyLock::new(|| {
    let mut definitions = Vec::from(
        PYTHON.map(|(id, title, name, source)| definition(id, title, Some(name), "", Some(source))),
    );
    definitions.push(script_definition());
    definitions
});

pub(super) fn definitions() -> &'static [BundledPreambleDefinition] {
    &BUNDLED
}

fn definition(
    id: &str,
    title: &str,
    short_name: Option<&str>,
    content: &str,
    source: Option<&str>,
) -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: id.to_owned(),
        definition: PreambleDefinition {
            text_error: None,
            enabled: false,
            title: title.to_owned(),
            snippet_short_name: short_name.map(Into::into),
            default_arguments: None,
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
        .iter()
        .filter_map(|bundle| {
            let deleted = retired.contains(&bundle.id);
            let edited = || {
                entries
                    .iter()
                    .any(|entry| entry.id == bundle.id && !entry.built_in)
            };
            (deleted || edited()).then(|| RestorablePreamble {
                id: bundle.id.clone(),
                title: bundle.definition.title.clone(),
                deleted,
            })
        })
        .collect()
}

pub(super) fn shipped_definition(id: &str) -> Option<&'static BundledPreambleDefinition> {
    BUNDLED.iter().find(|entry| entry.id == id)
}

pub(super) fn needs_builtin_upgrade(entry: &Preamble) -> bool {
    !entry.built_in && !entry.definition.unavailable() && is_legacy_script_marker(entry)
}

pub(super) fn matches_shipped_definition(id: &str, definition: &PreambleDefinition) -> bool {
    shipped_definition(id).is_some_and(|bundle| {
        bundle.definition.title == definition.title
            && bundle.definition.content == definition.content
            && bundle.definition.script == definition.script
    })
}

pub(super) fn mark_built_in(entry: &mut Preamble) -> bool {
    let Some(bundle) = shipped_definition(&entry.id) else {
        return false;
    };
    entry.built_in = true;
    if entry.id == SCRIPT_PREAMBLE_ID {
        entry.definition.snippet_short_name = None;
    }
    entry.definition.text_error = None;
    entry.definition.default_arguments = None;
    entry.definition.title.clone_from(&bundle.definition.title);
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

pub(crate) use garcon_contract::preambles::{SCRIPT_PREAMBLE_ID, SCRIPT_PREAMBLE_MARKER};
pub(super) fn script_definition() -> BundledPreambleDefinition {
    definition(
        SCRIPT_PREAMBLE_ID,
        "All calls",
        None,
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
