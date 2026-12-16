use garcon_contract::preambles::{
    Preamble, PreambleDefinition, PreambleScope, PreambleTagFilter, PreambleTagMatchMode,
    ScriptSource,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct BundledPreambleDefinition {
    pub id: String,
    #[serde(flatten)]
    pub definition: PreambleDefinition,
}

pub(super) fn definitions() -> Result<Vec<BundledPreambleDefinition>, serde_json::Error> {
    garcon_js::json::from_str(include_str!("bundled.json"))
}

pub(crate) const SCRIPT_PREAMBLE_ID: &str = "5bdf6aa6-6abe-4e97-8e40-be733a45c340";
const SCRIPT_PREAMBLE_MARKER: &str = "Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.";

pub(super) fn script_definitions() -> super::Result<[BundledPreambleDefinition; 3]> {
    Ok([
        manual(
            SCRIPT_PREAMBLE_ID,
            "Garcon: Script (overlap)",
            SCRIPT_PREAMBLE_MARKER,
            None,
        ),
        library(
            "5f6b206e-8990-47ec-92c9-e9c4ce186d16",
            "Garcon: Manager",
            include_str!("bundled/garcon-manager.py"),
        )?,
        library(
            "9eb1d084-c008-40e4-8d09-e7ffb8edaa99",
            "Garcon: Amp",
            include_str!("bundled/garcon-amp.py"),
        )?,
    ])
}

fn library(id: &str, title: &str, source: &str) -> super::Result<BundledPreambleDefinition> {
    Ok(manual(id, title, "", Some(source.parse()?)))
}

fn manual(
    id: &str,
    title: &str,
    content: &str,
    script: Option<ScriptSource>,
) -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: id.to_owned(),
        definition: PreambleDefinition {
            enabled: false,
            title: title.to_owned(),
            snippet_short_name: None,
            script,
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

pub(super) fn is_script_marker(entry: &Preamble) -> bool {
    entry.id == SCRIPT_PREAMBLE_ID && entry.definition.content == SCRIPT_PREAMBLE_MARKER
}

#[cfg(test)]
mod tests;
