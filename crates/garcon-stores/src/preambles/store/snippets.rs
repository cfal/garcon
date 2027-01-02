use super::*;
use crate::preambles::{bundled, scripts, service::PreambleService};
use garcon_contract::snippets::{SNIPPET_ARGUMENTS_MAX_LENGTH, valid_alias};
use garcon_contract::{
    preambles::{
        PREAMBLE_CONTENT_MAX_LENGTH, PreambleTagFilter, PreambleTagMatchMode,
        PreamblesInvalidationReason, ScriptSource, normalize_preamble_title,
    },
    script::{
        SCRIPT_MAX_VALUE_BYTES, ScriptCall, ScriptCallResult, ScriptOutcome, SnippetEntry,
        SnippetReceipt, script_fits_encoded,
    },
    script_permissions::SnippetKind,
};
use garcon_js::{trim, utf16};
use sha2::{Digest, Sha256};

const GENERATED: &str = "All calls is generated and cannot be copied or updated.";
const STALE: &str = "That snippet changed. Call get_snippet() for the current revision.";

fn invalid(message: &str) -> StoreError {
    PreambleDomainError::new(PreambleErrorCode::VALIDATION_FAILED, message, 400).into()
}

fn receipt(entry: &Preamble) -> Result<SnippetReceipt> {
    let d = &entry.definition;
    let bytes = serde_json::to_vec(&(entry, &d.text_error, d.script_error()))?;
    Ok(SnippetReceipt {
        id: entry.id.clone(),
        title: d.title.clone(),
        alias: d.snippet_short_name.clone(),
        revision: format!("{:x}", Sha256::digest(bytes)),
    })
}

impl PreambleStore {
    pub fn get_snippet(&self, reference: &str) -> Result<SnippetEntry> {
        let entry = self
            .entry(reference)
            .ok_or_else(|| PreambleDomainError::unknown_reference(reference))?;
        if bundled::is_script_marker(&entry) {
            return Err(invalid(GENERATED));
        }
        describe(&entry)
    }
}

pub fn describe(entry: &Preamble) -> Result<SnippetEntry> {
    let d = &entry.definition;
    Ok(SnippetEntry {
        receipt: receipt(entry)?,
        kind: if entry.is_script() {
            SnippetKind::Script
        } else {
            SnippetKind::Text
        },
        content: d.script.as_deref().unwrap_or(&d.content).to_owned(),
        groups: d
            .script
            .as_ref()
            .and_then(|s| s.library().ok())
            .into_iter()
            .flat_map(|l| &l.groups)
            .map(|(name, g)| (name.clone(), g.signatures.clone()))
            .collect(),
        default_arguments: d.default_arguments.clone(),
        automatic: d.enabled,
        built_in: entry.built_in,
        error: d
            .script_error()
            .or(d.text_error.as_deref())
            .map(str::to_owned),
    })
}

#[derive(Clone)]
pub struct SnippetChange {
    previous: Option<Preamble>,
    next: Preamble,
}

impl SnippetChange {
    pub fn previous(&self) -> Option<&Preamble> {
        self.previous.as_ref()
    }
    pub fn entry(&self) -> &Preamble {
        &self.next
    }

    fn apply(&self, file: &mut PreamblesFile) -> Result<()> {
        if let Some(before) = &self.previous {
            let slot = file
                .preambles
                .iter_mut()
                .find(|e| e.id == before.id)
                .ok_or_else(not_found)?;
            if slot != before {
                return Err(invalid(STALE));
            }
            if file.broken.contains_key(&before.id) {
                let reason = slot
                    .definition
                    .script_error()
                    .or(slot.definition.text_error.as_deref())
                    .unwrap_or("Source unavailable");
                return Err(invalid(&format!("Repair it in the editor: {reason}")));
            }
            *slot = self.next.clone();
        } else {
            file.assert_create_bounds()?;
            file.assert_available_id(&self.next.id)?;
            file.preambles.push(self.next.clone());
        }
        Ok(())
    }
}

fn text_content(text: &str) -> Result<String> {
    if trim(text).is_empty() {
        return Err(invalid("Snippet text cannot be empty."));
    }
    if utf16::len(text) > PREAMBLE_CONTENT_MAX_LENGTH {
        return Err(invalid(
            "Text snippets can contain up to 32,000 characters.",
        ));
    }
    Ok(text.to_owned())
}

fn script_source(source: &str) -> Result<ScriptSource> {
    source.parse().map_err(|message: String| invalid(&message))
}

impl PreambleService {
    fn new_snippet(&self, call: &ScriptCall) -> Result<SnippetChange> {
        let (title, alias, content, script, default_arguments) = match call {
            ScriptCall::CreateTextSnippet {
                title,
                text,
                alias,
                default_arguments,
            } => {
                if default_arguments
                    .as_ref()
                    .is_some_and(|args| utf16::len(args) > SNIPPET_ARGUMENTS_MAX_LENGTH)
                {
                    return Err(invalid(
                        "Default arguments can contain up to 32,000 characters.",
                    ));
                }
                (
                    title.clone(),
                    alias,
                    text_content(text)?,
                    None,
                    default_arguments.clone(),
                )
            }
            ScriptCall::CreateScriptSnippet {
                source,
                title,
                alias,
            } => {
                let script = script_source(source)?;
                let name = &script.library().map_err(invalid)?.name;
                (
                    title.as_ref().unwrap_or(name).clone(),
                    alias,
                    String::new(),
                    Some(script),
                    None,
                )
            }
            _ => return Err(invalid("Expected a snippet creation request.")),
        };
        if alias.as_deref().is_some_and(|name| !valid_alias(name)) {
            return Err(invalid(
                "Use 1–64 lowercase letters, digits, underscores or hyphens for the alias. Start with a letter or digit. UUIDs are reserved.",
            ));
        }
        let definition = PreambleDefinition {
            title: normalize_preamble_title(&Value::String(title))
                .ok_or_else(|| invalid("Invalid snippet title."))?,
            snippet_short_name: alias.clone(),
            content,
            script,
            default_arguments,
            text_error: None,
            enabled: false,
            scope: PreambleScope::Global,
            agent_ids: Vec::new(),
            tag_filter: PreambleTagFilter {
                mode: PreambleTagMatchMode::Any,
                tags: Vec::new(),
            },
        };
        let id = (self.new_id)();
        if !is_preamble_id(&Value::String(id.clone())) {
            return Err(invalid("Invalid generated snippet ID."));
        }
        Ok(SnippetChange {
            previous: None,
            next: Preamble {
                id,
                built_in: false,
                definition,
                created_at: String::new(),
                updated_at: String::new(),
            },
        })
    }

    fn edit_snippet(
        &self,
        draft: &PreamblesFile,
        reference: &str,
        content: &str,
        expected: &str,
    ) -> Result<SnippetChange> {
        let previous = find_reference(&draft.preambles, reference)
            .cloned()
            .ok_or_else(|| PreambleDomainError::unknown_reference(reference))?;
        if bundled::is_script_marker(&previous) {
            return Err(invalid(GENERATED));
        }
        if previous.built_in {
            return Err(invalid(
                "This snippet is built in. Make a copy to change it.",
            ));
        }
        if receipt(&previous)?.revision != expected {
            return Err(invalid(STALE));
        }
        let mut next = previous.clone();
        if previous.is_script() {
            next.definition.script = Some(script_source(content)?);
        } else {
            next.definition.content = text_content(content)?;
        }
        if bundled::is_script_marker(&next) {
            return Err(invalid(
                "A text snippet cannot become the generated All calls snippet.",
            ));
        }
        if next.definition == previous.definition {
            return Err(invalid("Nothing changed."));
        }
        next.built_in = bundled::matches_shipped_definition(&next.id, &next.definition);
        Ok(SnippetChange {
            previous: Some(previous),
            next,
        })
    }

    pub fn plan_snippet(&self, call: &ScriptCall) -> Result<SnippetChange> {
        let mut draft = self.store.catalog.draft()?;
        draft.check_writable()?;
        let change = match call {
            ScriptCall::UpdateSnippet {
                reference,
                content,
                expected_revision,
            } => self.edit_snippet(&draft, reference, content, expected_revision)?,
            _ => self.new_snippet(call)?,
        };
        scripts::validate_definition(&change.next.definition)?;
        change.apply(&mut draft)?;
        draft.validate_change()?;
        if draft.revision == crate::revisioned_catalog::MAX_REVISION {
            return Err(PreamblePolicy::revision_exhausted_error());
        }
        let answer = ScriptOutcome::Success(ScriptCallResult::GetSnippet {
            entry: Box::new(describe(&change.next)?),
        });
        if !script_fits_encoded(&answer, SCRIPT_MAX_VALUE_BYTES) {
            return Err(invalid(
                "This snippet would be too large to read from a script. Change it in the browser.",
            ));
        }
        Ok(change)
    }

    pub async fn save_snippet(
        self: &Rc<Self>,
        mut change: SnippetChange,
        current: impl FnOnce() -> bool + 'static,
    ) -> Result<SnippetReceipt> {
        let reason = if change.previous.is_some() {
            PreamblesInvalidationReason::Updated
        } else {
            PreamblesInvalidationReason::Created
        };
        let service = self.clone();
        self.store
            .writes
            .run(async move {
                let now = service.clock.now_ms();
                change.next.updated_at = if let Some(old) = &change.previous {
                    CatalogTimestamp::new(now)?.monotonic_iso_after(&old.updated_at)?
                } else {
                    change.next.created_at = to_iso_string(now)?;
                    change.next.created_at.clone()
                };
                let result = receipt(&change.next)?;
                let store = &service.store;
                service
                    .mutate(reason, async {
                        store
                            .mutate(
                                store.revision(),
                                Some(service.retain.clone()),
                                move |file| {
                                    if !current() {
                                        return Err(invalid(
                                            "The snippet approval is no longer current.",
                                        ));
                                    }
                                    change.apply(file)
                                },
                            )
                            .await
                            .map_err(|cause| match cause {
                                StoreError::Preamble(e) if e.code == PreambleErrorCode::CATALOG_SAVE_UNKNOWN => {
                                    invalid("Not saved. An earlier save is unconfirmed. Restart Garcon.")
                                }
                                other => other,
                            })
                    })
                    .await?;
                Ok(result)
            })
            .await
    }
}
