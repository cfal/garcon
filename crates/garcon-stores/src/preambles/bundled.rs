use garcon_contract::preambles::{
    Preamble, PreambleDefinition, PreambleScope, PreambleTagFilter, PreambleTagMatchMode,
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
const SCRIPT_PREAMBLE_TITLE: &str = "Garcon: Script";
const SCRIPT_PREAMBLE_MARKER: &str = "Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.";

pub(super) fn script_definition() -> BundledPreambleDefinition {
    BundledPreambleDefinition {
        id: SCRIPT_PREAMBLE_ID.to_owned(),
        definition: PreambleDefinition {
            enabled: false,
            title: SCRIPT_PREAMBLE_TITLE.to_owned(),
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

pub(super) fn retired_stock(entry: &Preamble) -> bool {
    let definition = &entry.definition;
    let digest = match (entry.id.as_str(), definition.title.as_str()) {
        ("36edcbed-0d64-4d8e-b3df-3f1b1f8602b9", "Garcon: Inter-chat messages") => {
            "89cc0a477c4fd02c863d19862d77ace82a46869190c072961d16d91de9a1f0bc"
        }
        ("3462ad70-c497-4009-b11a-79474dfb292a", "Garcon: Delegated agents") => {
            "7a421dd54ee25ef2ea7ebb83921067344a0c0cc9fd4071d181e268f11782b10d"
        }
        ("d5597052-6f66-4564-b9fa-bd8660725c47", "Garcon: Scheduled prompts") => {
            "4472c61209e62a15b4e0b90629b87969b61e7326758c596358e5f5e314056eb5"
        }
        ("9b0a6bc3-92fc-4472-9cb9-8481590111f3", "Garcon: Tickets") => {
            "399bf479e7714c2058054960f9e01e37c002b63bfa889e2193fd8627cfe6be33"
        }
        _ => return false,
    };
    !definition.enabled
        && definition.snippet_short_name.is_none()
        && definition.scope == PreambleScope::Global
        && definition.agent_ids.is_empty()
        && definition.tag_filter.mode == PreambleTagMatchMode::Any
        && definition.tag_filter.tags.is_empty()
        && content_digest(entry) == digest
}

fn content_digest(entry: &Preamble) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(entry.definition.content.as_bytes()))
}

pub(super) fn refresh_stock(
    entry: &Preamble,
    definitions: &[Preamble],
) -> Option<PreambleDefinition> {
    if is_script_marker(entry) && entry.definition.title == "Garcon: Script (overlap)" {
        return Some(PreambleDefinition {
            title: SCRIPT_PREAMBLE_TITLE.to_owned(),
            ..entry.definition.clone()
        });
    }
    if entry.id == "5eb1abe3-188b-407f-aa9d-4ca4ed065c66"
        && content_digest(entry)
            == "14ee37937040a713eeb8af2b89a90b8cbde9e6bbaabbe797d7039dd604aaec79"
    {
        let captain = definitions.iter().find(|current| current.id == entry.id)?;
        return Some(PreambleDefinition {
            content: captain.definition.content.clone(),
            ..entry.definition.clone()
        });
    }
    None
}

#[cfg(test)]
mod tests;
