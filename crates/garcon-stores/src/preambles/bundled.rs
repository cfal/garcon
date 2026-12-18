use garcon_contract::preambles::{
    Preamble, PreambleDefinition, PreambleScope, PreambleTagFilter, PreambleTagMatchMode,
    ScriptSource,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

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
const RETIRED_CLI_CAPTAIN_ID: &str = "5eb1abe3-188b-407f-aa9d-4ca4ed065c66";
const RETIRED_CLI_CAPTAIN_SHA256S: &[&str] = &[
    "14ee37937040a713eeb8af2b89a90b8cbde9e6bbaabbe797d7039dd604aaec79",
    "edde5866ae36ffd45d490c84245914b64a378c49e2c025053e536d471056626c",
    "204c06131f97fd2ba41db0236fe311bf13c3c55c6e5b1b5aea8797f634d131e7",
    "77da67390d5afaa0a751e029645e5ed1711ff8a0bb50590732d13bf8175bd726",
    "ed08fd5348796499795efa9f2eaefd0bf99884e8d64e4655efc4c0be1ba2c61e",
];

pub(super) fn script_definitions() -> super::Result<[BundledPreambleDefinition; 4]> {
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
        library(
            "8d6b8e31-42c6-48e5-9f31-2f3e60b7a8c4",
            "Garcon: Captain",
            include_str!("bundled/garcon-captain.py"),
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

pub(super) fn retired_stock(entry: &Preamble) -> bool {
    let definition = &entry.definition;
    let digest = format!("{:x}", Sha256::digest(definition.content.as_bytes()));
    entry.id == RETIRED_CLI_CAPTAIN_ID
        && definition.title == "Garcon: Captain"
        && !definition.enabled
        && definition.snippet_short_name.is_none()
        && definition.script.is_none()
        && definition.scope == PreambleScope::Global
        && definition.agent_ids.is_empty()
        && definition.tag_filter.mode == PreambleTagMatchMode::Any
        && definition.tag_filter.tags.is_empty()
        && RETIRED_CLI_CAPTAIN_SHA256S.contains(&digest.as_str())
}

#[cfg(test)]
mod tests;
