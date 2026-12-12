use std::collections::HashMap;

use garcon_base::domain_error::DomainError;
use garcon_contract::{
    error_codes::ErrorCode,
    preamble_prefix::render_preamble_prefix,
    preambles::{
        ChatPreambleSelection, PREAMBLE_COMBINED_MAX_LENGTH, PREAMBLE_FILE_CONTEXT_SEPARATOR,
        Preamble, PreambleId, PreambleSelectionProjection, PreambleSelectionReference,
        PreambleSelectionUnavailableReason, PreamblesSnapshot,
        UnavailablePreambleSelectionReference, render_preamble_content,
    },
    template_tokens::{RuntimeTemplateValues, TEMPLATE_VALIDATION_VALUES},
};
use garcon_js::utf16;
use serde::Serialize;

use super::{
    Result, bundled,
    matching::{
        NewChatPreambleContext, preamble_matches_new_chat_defaults, preamble_scope_matches,
    },
};

pub const PREAMBLE_SELECTION_COMPOSITION_INVALID_MESSAGE: &str = "Selected preambles can\u{2019}t be applied in this order. Reconfigure this chat\u{2019}s preambles and try again.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedPreambleSelection {
    pub eligible: Vec<Preamble>,
    pub unavailable: Vec<UnavailablePreambleSelectionReference>,
}

pub fn resolve_preamble_selection(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> ResolvedPreambleSelection {
    let by_id: HashMap<_, _> = catalog
        .preambles
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let mut result = ResolvedPreambleSelection {
        eligible: Vec::new(),
        unavailable: Vec::new(),
    };
    for id in &selection.ordered_preamble_ids {
        let reason = match by_id.get(id.as_str()) {
            None => PreambleSelectionUnavailableReason::Missing,
            Some(preamble)
                if !preamble_scope_matches(preamble, canonical_project_path, executor_id) =>
            {
                PreambleSelectionUnavailableReason::OutOfScope
            }
            Some(preamble) => {
                result.eligible.push((*preamble).clone());
                continue;
            }
        };
        result
            .unavailable
            .push(UnavailablePreambleSelectionReference {
                id: id.clone(),
                reason,
            });
    }
    result
}

pub fn project_preamble_selection(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> PreambleSelectionProjection {
    let resolved =
        resolve_preamble_selection(selection, catalog, canonical_project_path, executor_id);
    PreambleSelectionProjection {
        catalog_revision: catalog.revision,
        eligible_preambles: resolved
            .eligible
            .into_iter()
            .map(|entry| PreambleSelectionReference {
                id: entry.id,
                title: entry.definition.title,
            })
            .collect(),
        unavailable: resolved.unavailable,
    }
}

pub fn default_ordered_preamble_ids(
    catalog: &PreamblesSnapshot,
    context: &NewChatPreambleContext<'_>,
) -> Vec<PreambleId> {
    catalog
        .preambles
        .iter()
        .filter(|entry| entry.id != bundled::SCRIPT_PREAMBLE_ID)
        .filter(|entry| preamble_matches_new_chat_defaults(entry, context))
        .map(|entry| entry.id.clone())
        .collect()
}

pub fn render_selected_script_preamble(
    mut eligible: Vec<Preamble>,
    render: impl FnOnce() -> Option<String>,
) -> Vec<Preamble> {
    if let Some(index) = eligible.iter().position(bundled::is_script_marker) {
        match render() {
            Some(content) => eligible[index].definition.content = content,
            None => {
                eligible.remove(index);
            }
        }
    }
    eligible
}

pub fn assert_preamble_selection_composition(chat_id: &str, eligible: &[Preamble]) -> Result<()> {
    if eligible.is_empty() {
        return Ok(());
    }
    let values = RuntimeTemplateValues {
        chat_id,
        ..TEMPLATE_VALIDATION_VALUES
    };
    let rendered = eligible
        .iter()
        .map(|entry| render_preamble_content(&entry.definition.content, &values))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let prefix = render_preamble_prefix(&rendered.iter().map(String::as_str).collect::<Vec<_>>());
    if prefix.contains(PREAMBLE_FILE_CONTEXT_SEPARATOR)
        || utf16::len(&prefix) > PREAMBLE_COMBINED_MAX_LENGTH
    {
        return Err(DomainError::new(
            ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
            PREAMBLE_SELECTION_COMPOSITION_INVALID_MESSAGE,
            422,
            false,
        )
        .into());
    }
    Ok(())
}

pub fn resolve_new_chat_preamble_selection(
    catalog: &PreamblesSnapshot,
    context: &NewChatPreambleContext<'_>,
    chat_id: &str,
    ordered_preamble_ids: Option<&[PreambleId]>,
) -> Result<ChatPreambleSelection> {
    let Some(ids) = ordered_preamble_ids else {
        return Ok(ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: default_ordered_preamble_ids(catalog, context),
        });
    };
    let selection = ChatPreambleSelection {
        revision: 0,
        ordered_preamble_ids: ids.to_vec(),
    };
    let resolved = resolve_preamble_selection(
        &selection,
        catalog,
        context.canonical_project_path,
        context.executor_id,
    );
    assert_preamble_selection_composition(chat_id, &resolved.eligible)?;
    Ok(selection)
}

#[cfg(test)]
#[path = "selection_tests.rs"]
mod tests;
