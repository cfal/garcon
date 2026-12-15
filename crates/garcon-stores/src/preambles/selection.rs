use std::collections::{HashMap, HashSet};

use garcon_contract::{
    error_codes::ErrorCode,
    preamble_prefix::render_preamble_prefix,
    preambles::{
        ChatPreambleSelection, PREAMBLE_COMBINED_MAX_LENGTH, PREAMBLE_FILE_CONTEXT_SEPARATOR,
        PREAMBLE_MAX_COUNT, Preamble, PreambleId, PreambleSelectionProjection,
        PreambleSelectionReference, PreambleSelectionUnavailableReason, PreamblesSnapshot,
        UnavailablePreambleSelectionReference, render_preamble_content, split_preamble_selection,
    },
    script_library::{MAX_SELECTED_BYTES, ScriptLibrary},
    template_tokens::{RuntimeTemplateValues, TEMPLATE_VALIDATION_VALUES},
};
use garcon_interface::domain_error::DomainError;
use garcon_js::utf16;
use serde::Serialize;

use super::{
    Result, bundled,
    matching::{
        NewChatPreambleContext, preamble_matches_new_chat_defaults, preamble_scope_matches,
    },
    scripts,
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
    let mut seen = HashSet::new();
    for id in &selection.ordered_preamble_ids {
        let selected = split_preamble_selection(id).and_then(|(base, group)| {
            seen.insert(base).then_some(())?;
            Some((*by_id.get(base)?, group))
        });
        let reason = match selected {
            None => PreambleSelectionUnavailableReason::Missing,
            Some((preamble, _))
                if !preamble_scope_matches(preamble, canonical_project_path, executor_id) =>
            {
                PreambleSelectionUnavailableReason::OutOfScope
            }
            Some((preamble, group)) => {
                if let Some(entry) = with_guidance(preamble, group) {
                    result.eligible.push(entry);
                    continue;
                }
                PreambleSelectionUnavailableReason::Missing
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

fn with_guidance(entry: &Preamble, group: &str) -> Option<Preamble> {
    let mut selected = entry.clone();
    if let Some(source) = &entry.definition.script {
        let parsed = source.library();
        selected.definition.content = scripts::guidance(parsed.groups.get(group)?);
    } else if group != "default" {
        return None;
    }
    Some(selected)
}

fn invalid_selection(message: impl Into<String>) -> DomainError {
    DomainError::new(
        ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
        message,
        422,
        false,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptRequirements {
    pub requires_persist: bool,
}

#[derive(Default)]
struct SelectedScripts {
    libraries: Vec<ScriptLibrary>,
    requirements: Option<ScriptRequirements>,
}

enum SelectionPolicy {
    Strict,
    AllowUnavailableText,
}

pub fn script_requirements(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<Option<ScriptRequirements>> {
    Ok(select_scripts(
        selection,
        &catalog.preambles,
        canonical_project_path,
        executor_id,
        SelectionPolicy::Strict,
    )?
    .requirements)
}

pub fn selected_script_libraries(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<Vec<ScriptLibrary>> {
    Ok(select_scripts(
        selection,
        &catalog.preambles,
        canonical_project_path,
        executor_id,
        SelectionPolicy::Strict,
    )?
    .libraries)
}

pub fn validate_script_selection(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<()> {
    existing_script_libraries(selection, catalog, canonical_project_path, executor_id).map(drop)
}

pub fn existing_script_libraries(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<Vec<ScriptLibrary>> {
    script_libraries_for_entries(
        selection,
        &catalog.preambles,
        canonical_project_path,
        executor_id,
    )
}

pub(super) fn script_libraries_for_entries(
    selection: &ChatPreambleSelection,
    entries: &[Preamble],
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<Vec<ScriptLibrary>> {
    Ok(select_scripts(
        selection,
        entries,
        canonical_project_path,
        executor_id,
        SelectionPolicy::AllowUnavailableText,
    )?
    .libraries)
}

fn select_scripts(
    selection: &ChatPreambleSelection,
    entries: &[Preamble],
    canonical_project_path: &str,
    executor_id: Option<&str>,
    policy: SelectionPolicy,
) -> Result<SelectedScripts> {
    if selection.ordered_preamble_ids.len() > PREAMBLE_MAX_COUNT {
        return Err(invalid_selection("Too many selected preambles").into());
    }
    if selection.ordered_preamble_ids.is_empty() {
        return Ok(SelectedScripts::default());
    }
    let by_id: HashMap<_, _> = entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    let mut result = SelectedScripts::default();
    let mut bytes = 0;
    for value in &selection.ordered_preamble_ids {
        let (id, group) = split_preamble_selection(value)
            .ok_or_else(|| invalid_selection("Invalid preamble selection"))?;
        if !seen.insert(id) {
            return Err(invalid_selection("Select only one group per preamble").into());
        }
        let entry = by_id.get(id).copied();
        let source = entry.and_then(|entry| entry.definition.script.as_ref());
        if (matches!(policy, SelectionPolicy::Strict) || source.is_some())
            && !entry.is_some_and(|entry| {
                preamble_scope_matches(entry, canonical_project_path, executor_id)
            })
        {
            return Err(invalid_selection("Requested preamble is missing or out of scope").into());
        }
        let Some(source) = source else {
            if group != "default" {
                return Err(invalid_selection("Named group requires a script preamble").into());
            }
            continue;
        };
        let selected = source
            .library()
            .select(id, group)
            .map_err(invalid_selection)?;
        bytes += selected.source.len();
        if bytes > MAX_SELECTED_BYTES {
            return Err(invalid_selection("Selected script preambles exceed 128 KiB").into());
        }
        for name in &selected.exports {
            if !names.insert(name.clone()) {
                return Err(
                    invalid_selection(format!("Duplicate script preamble export: {name}")).into(),
                );
            }
        }
        let requirements = result.requirements.get_or_insert(ScriptRequirements {
            requires_persist: false,
        });
        requirements.requires_persist |= source.library().groups[group].requires_persist;
        result.libraries.push(selected);
    }
    Ok(result)
}

pub fn project_preamble_selection(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> PreambleSelectionProjection {
    let resolved =
        resolve_preamble_selection(selection, catalog, canonical_project_path, executor_id);
    let ids: HashMap<_, _> = selection
        .ordered_preamble_ids
        .iter()
        .filter_map(|value| split_preamble_selection(value).map(|(base, _)| (base, value)))
        .collect();
    PreambleSelectionProjection {
        catalog_revision: catalog.revision,
        eligible_preambles: resolved
            .eligible
            .into_iter()
            .map(|entry| PreambleSelectionReference {
                id: ids[entry.id.as_str()].clone(),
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
    if eligible
        .iter()
        .any(|entry| bundled::is_script_marker(entry) || entry.definition.script.is_some())
    {
        match render() {
            Some(content) if content.is_empty() => {
                eligible.retain(|entry| !bundled::is_script_marker(entry));
            }
            Some(content) => {
                if let Some(marker) = eligible
                    .iter_mut()
                    .find(|entry| bundled::is_script_marker(entry))
                {
                    marker.definition.content = content;
                }
            }
            None => eligible.retain(|entry| {
                !bundled::is_script_marker(entry) && entry.definition.script.is_none()
            }),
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
    let selection = ChatPreambleSelection {
        revision: 0,
        ordered_preamble_ids: ordered_preamble_ids.map_or_else(
            || default_ordered_preamble_ids(catalog, context),
            <[PreambleId]>::to_vec,
        ),
    };
    validate_script_selection(
        &selection,
        catalog,
        context.canonical_project_path,
        context.executor_id,
    )?;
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
mod tests;
