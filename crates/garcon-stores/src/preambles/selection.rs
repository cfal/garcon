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
    script_library::{LibraryGroup, MAX_SELECTED_BYTES, ScriptLibrary},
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

pub(super) fn preamble_lookup<'a>(
    entries: &'a [Preamble],
    count: usize,
) -> impl Fn(&str) -> Option<&'a Preamble> {
    let index: Option<HashMap<_, _>> = (count > 1).then(|| {
        entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect()
    });
    move |id| match &index {
        Some(index) => index.get(id).copied(),
        None => entries.iter().rfind(|entry| entry.id == id),
    }
}

pub fn resolve_preamble_selection(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> ResolvedPreambleSelection {
    let (eligible, unavailable) = resolve_entries(
        selection,
        catalog,
        canonical_project_path,
        executor_id,
        |_, entry, role| {
            let mut selected = entry.clone();
            if let Some(role) = role {
                selected.definition.content = scripts::guidance(role);
            }
            selected
        },
    );
    ResolvedPreambleSelection {
        eligible,
        unavailable,
    }
}

fn resolve_entries<T>(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
    project: impl Fn(&str, &Preamble, Option<&LibraryGroup>) -> T,
) -> (Vec<T>, Vec<UnavailablePreambleSelectionReference>) {
    let by_id = preamble_lookup(&catalog.preambles, selection.ordered_preamble_ids.len());
    let mut eligible = Vec::new();
    let mut unavailable = Vec::new();
    let mut seen = HashSet::new();
    for id in &selection.ordered_preamble_ids {
        let selected = split_preamble_selection(id).and_then(|(base, group)| {
            seen.insert(base).then_some(())?;
            Some((by_id(base)?, group))
        });
        let reason = match selected {
            None => PreambleSelectionUnavailableReason::Missing,
            Some((preamble, _))
                if catalog.text_errors.contains_key(&preamble.id)
                    || preamble.definition.script_error().is_some() =>
            {
                PreambleSelectionUnavailableReason::Missing
            }
            Some((preamble, _))
                if !preamble_scope_matches(preamble, canonical_project_path, executor_id) =>
            {
                PreambleSelectionUnavailableReason::OutOfScope
            }
            Some((preamble, group)) => {
                let role = preamble
                    .definition
                    .script
                    .as_ref()
                    .and_then(|source| source.library().ok()?.groups.get(group));
                if role.is_some() || (preamble.definition.script.is_none() && group == "default") {
                    eligible.push(project(id, preamble, role));
                    continue;
                }
                PreambleSelectionUnavailableReason::Missing
            }
        };
        unavailable.push(UnavailablePreambleSelectionReference {
            id: id.clone(),
            reason,
        });
    }
    (eligible, unavailable)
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
    pub requires_chat_data: bool,
}

enum SelectionPurpose<'a> {
    StrictRequirements(&'a PreamblesSnapshot),
    Validate(&'a [PreambleId], &'a PreamblesSnapshot),
    Collect(&'a mut Vec<ScriptLibrary>),
}

pub fn script_requirements(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<Option<ScriptRequirements>> {
    select_scripts(
        selection,
        &catalog.preambles,
        canonical_project_path,
        executor_id,
        SelectionPurpose::StrictRequirements(catalog),
    )
}

pub fn validate_script_selection(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<()> {
    validate_selection_update(selection, &[], catalog, canonical_project_path, executor_id)
}

pub fn validate_selection_update(
    selection: &ChatPreambleSelection,
    retained: &[PreambleId],
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<()> {
    select_scripts(
        selection,
        &catalog.preambles,
        canonical_project_path,
        executor_id,
        SelectionPurpose::Validate(retained, catalog),
    )
    .map(drop)
}

pub(super) fn script_libraries_for_entries(
    selection: &ChatPreambleSelection,
    entries: &[Preamble],
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> Result<Vec<ScriptLibrary>> {
    let mut libraries = Vec::new();
    select_scripts(
        selection,
        entries,
        canonical_project_path,
        executor_id,
        SelectionPurpose::Collect(&mut libraries),
    )?;
    Ok(libraries)
}

fn select_scripts(
    selection: &ChatPreambleSelection,
    entries: &[Preamble],
    canonical_project_path: &str,
    executor_id: Option<&str>,
    mut purpose: SelectionPurpose<'_>,
) -> Result<Option<ScriptRequirements>> {
    if selection.ordered_preamble_ids.len() > PREAMBLE_MAX_COUNT {
        return Err(invalid_selection("Too many selected preambles").into());
    }
    let by_id = preamble_lookup(entries, selection.ordered_preamble_ids.len());
    let mut seen = HashSet::new();
    let mut names = HashSet::new();
    let mut result = None;
    let mut bytes = 0;
    for value in &selection.ordered_preamble_ids {
        let (id, group) = split_preamble_selection(value)
            .ok_or_else(|| invalid_selection("Invalid preamble selection"))?;
        if !seen.insert(id) {
            return Err(invalid_selection("Select only one group per preamble").into());
        }
        let entry = by_id(id);
        if let SelectionPurpose::Validate(retained, catalog) = purpose
            && let Some(entry) = entry
            && (catalog.text_errors.contains_key(id)
                || entry.definition.script_error().is_some()
                || entry.definition.content.is_empty() && entry.definition.script.is_none())
        {
            if retained.contains(value) {
                continue;
            }
            if entry.definition.script.is_none() {
                return Err(invalid_selection(format!(
                    "The text of preamble \"{}\" is unavailable",
                    entry.definition.title
                ))
                .into());
            }
        }
        let source = entry.and_then(|entry| entry.definition.script.as_ref());
        if (matches!(purpose, SelectionPurpose::StrictRequirements(_)) || source.is_some())
            && !entry.is_some_and(|entry| {
                !matches!(purpose, SelectionPurpose::StrictRequirements(catalog) if catalog.text_errors.contains_key(id)) && preamble_scope_matches(entry, canonical_project_path, executor_id)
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
        let library = source.library().map_err(|error| {
            let title = entry.map_or(id, |entry| entry.definition.title.as_str());
            invalid_selection(format!(
                "The script of preamble \"{title}\" is unavailable. {error}"
            ))
        })?;
        bytes += if let SelectionPurpose::Collect(libraries) = &mut purpose {
            let selected = library.select(id, group).map_err(invalid_selection)?;
            let size = selected.source.len();
            libraries.push(selected);
            size
        } else {
            library
                .selected_size(id, group)
                .map_err(invalid_selection)?
        };
        if bytes > MAX_SELECTED_BYTES {
            return Err(invalid_selection("Selected script preambles exceed 512 KiB").into());
        }
        let role = &library.groups[group];
        for name in &role.exports {
            if !names.insert(name) {
                return Err(
                    invalid_selection(format!("Duplicate script preamble export: {name}")).into(),
                );
            }
        }
        let requirements = result.get_or_insert(ScriptRequirements {
            requires_chat_data: false,
        });
        requirements.requires_chat_data |= role.requires_chat_data;
    }
    Ok(result)
}

pub fn project_preamble_selection(
    selection: &ChatPreambleSelection,
    catalog: &PreamblesSnapshot,
    canonical_project_path: &str,
    executor_id: Option<&str>,
) -> PreambleSelectionProjection {
    let (eligible_preambles, unavailable) = resolve_entries(
        selection,
        catalog,
        canonical_project_path,
        executor_id,
        |id, entry, _| PreambleSelectionReference {
            id: id.to_owned(),
            title: entry.definition.title.clone(),
        },
    );
    PreambleSelectionProjection {
        catalog_revision: catalog.revision,
        eligible_preambles,
        unavailable,
    }
}

pub fn default_ordered_preamble_ids(
    catalog: &PreamblesSnapshot,
    context: &NewChatPreambleContext<'_>,
) -> Vec<PreambleId> {
    catalog
        .preambles
        .iter()
        .filter(|entry| {
            entry.id != bundled::SCRIPT_PREAMBLE_ID && !catalog.text_errors.contains_key(&entry.id)
        })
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
    resolve_chat_preamble_selection(catalog, context, chat_id, ordered_preamble_ids, &[])
}

pub fn resolve_chat_preamble_selection(
    catalog: &PreamblesSnapshot,
    context: &NewChatPreambleContext<'_>,
    chat_id: &str,
    ordered_preamble_ids: Option<&[PreambleId]>,
    retained: &[PreambleId],
) -> Result<ChatPreambleSelection> {
    let selection = ChatPreambleSelection {
        revision: 0,
        ordered_preamble_ids: ordered_preamble_ids.map_or_else(
            || default_ordered_preamble_ids(catalog, context),
            <[PreambleId]>::to_vec,
        ),
    };
    validate_selection_update(
        &selection,
        retained,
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
