use std::collections::{HashMap, HashSet};

use garcon_contract::{
    executor_path::parent_executor_path,
    executors::effective_executor_id,
    preamble_prefix::render_preamble_prefix,
    preambles::{
        PREAMBLE_COMBINED_MAX_LENGTH, PREAMBLE_FILE_CONTEXT_SEPARATOR, PREAMBLE_MAX_COUNT,
        Preamble, PreambleScope, render_preamble_content,
    },
    snippets::snippet_template_uses_project_path,
    template_tokens::{TEMPLATE_VALIDATION_VALUES, TemplateExpansionError},
};
use garcon_js::utf16;
use indexmap::IndexMap;

type Mask = u128;
const _: () = assert!(PREAMBLE_MAX_COUNT <= Mask::BITS as usize);

#[derive(Default)]
struct Candidate {
    exact: Mask,
    nested: Mask,
}

type Candidates = IndexMap<(String, String), Candidate>;

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub(super) enum Violation {
    CombinedLimit {
        project_path: Option<String>,
        code_unit_length: usize,
    },
    InvalidExpansion,
    FileContextSeparator {
        project_path: Option<String>,
    },
}

pub(super) fn composition_violation(
    preambles: &[Preamble],
) -> Result<Option<Violation>, TemplateExpansionError> {
    let mut rendered = Vec::new();
    let mut paths = 0;
    let mut candidates = Candidates::new();
    let mut global = 0;
    for preamble in preambles {
        let definition = &preamble.definition;
        if !definition.enabled
            || definition.unavailable()
            || (definition.content.is_empty() && definition.script.is_none())
        {
            continue;
        }
        let bit: Mask = 1 << rendered.len();
        let content = match &definition.script {
            Some(source) => match source.library() {
                Ok(library) => super::scripts::guidance(&library.groups["default"]),
                Err(_) => continue,
            },
            None if super::bundled::is_script_marker(preamble) => definition.content.clone(),
            None if snippet_template_uses_project_path(&definition.content) => {
                paths |= bit;
                String::new()
            }
            None => {
                let Ok(text) = super::selection::fill_prompt(definition, "") else {
                    return Ok(Some(Violation::InvalidExpansion));
                };
                text
            }
        };
        rendered.push((
            bit,
            definition,
            render_preamble_content(&content, &TEMPLATE_VALIDATION_VALUES)?,
        ));
        match &definition.scope {
            PreambleScope::Global => global |= bit,
            PreambleScope::ProjectPaths { rules } => {
                for rule in rules {
                    let candidate = candidates
                        .entry((
                            effective_executor_id(rule.executor_id.as_deref()),
                            rule.project_path.clone(),
                        ))
                        .or_default();
                    candidate.exact |= bit;
                    if rule.include_nested {
                        candidate.nested |= bit;
                    }
                }
            }
        }
    }

    let mut inherited = HashMap::new();
    let mut checked = HashSet::new();
    let scopes =
        std::iter::once((None, global)).chain(candidates.iter().map(|(key, candidate)| {
            (
                Some(key.1.as_str()),
                global
                    | candidate.exact
                    | inherited_nested(key, candidate, &candidates, &mut inherited),
            )
        }));
    for (path, mask) in scopes {
        let project = if mask & paths == 0 { None } else { path };
        if mask == 0 || !checked.insert((mask, project)) {
            continue;
        }
        let mut contents = Vec::new();
        for (bit, definition, content) in &mut rendered {
            if mask & *bit == 0 {
                continue;
            }
            if paths & *bit != 0 {
                let Ok(text) =
                    super::selection::fill_prompt(definition, project.unwrap_or_default())
                else {
                    return Ok(Some(Violation::InvalidExpansion));
                };
                *content = render_preamble_content(&text, &TEMPLATE_VALIDATION_VALUES)?;
            }
            contents.push(content.as_str());
        }
        let prefix = render_preamble_prefix(&contents);
        let code_unit_length = utf16::len(&prefix);
        if prefix.contains(PREAMBLE_FILE_CONTEXT_SEPARATOR) {
            return Ok(Some(Violation::FileContextSeparator {
                project_path: path.map(str::to_owned),
            }));
        }
        if code_unit_length > PREAMBLE_COMBINED_MAX_LENGTH {
            return Ok(Some(Violation::CombinedLimit {
                project_path: path.map(str::to_owned),
                code_unit_length,
            }));
        }
    }
    Ok(None)
}

fn inherited_nested<'a>(
    key: &'a (String, String),
    candidate: &Candidate,
    candidates: &'a Candidates,
    cache: &mut HashMap<&'a (String, String), Mask>,
) -> Mask {
    if let Some(mask) = cache.get(key) {
        return *mask;
    }
    let mut cursor = key.clone();
    let parent = loop {
        let parent = parent_executor_path(&cursor.1);
        if parent == cursor.1 {
            break 0;
        }
        cursor.1 = parent;
        if let Some((parent_key, parent)) = candidates.get_key_value(&cursor) {
            break inherited_nested(parent_key, parent, candidates, cache);
        }
    };
    let mask = candidate.nested | parent;
    cache.insert(key, mask);
    mask
}

#[cfg(test)]
mod tests;
