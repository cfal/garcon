use std::path::Path;
use std::{collections::HashSet, error::Error, rc::Rc};

use crate::persistence::Persistence;
use garcon_base::{
    errors::{DiagnosticError, ErrorInput, ErrorMetadata, js_string},
    json_file_store::{AtomicBytesWriter, JsonFileStore, WriteFileError},
    stored_json::parse_stored_json,
};
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_contract::snippets::{
    SNIPPET_MAX_COUNT, Snippet, SnippetDefinitionInput, SnippetErrorCode, SnippetsSnapshot,
    normalize_snippet, sort_snippets_by_short_name,
};
use garcon_js::json;
use serde::Serialize;
use serde_json::Value;
use tokio::fs;

use crate::{
    catalog_timestamp::CatalogTimestamp,
    revisioned_catalog::{
        CatalogPolicy, RevisionedCatalog, map_catalog_write_error, serialize_pretty_json_bytes,
    },
};

use super::{Result, errors::SnippetDomainError};
use crate::error::StoreError;

const FILE_VERSION: u8 = 2;

#[derive(Debug, Clone, Serialize)]
struct SnippetsFile {
    version: u8,
    revision: u64,
    snippets: Vec<Snippet>,
}

impl Default for SnippetsFile {
    fn default() -> Self {
        Self {
            version: FILE_VERSION,
            revision: 0,
            snippets: Vec::new(),
        }
    }
}

fn normalize_file(value: &Value) -> Result<(SnippetsFile, bool)> {
    let Some(raw) = value.as_object() else {
        return Ok((SnippetsFile::default(), false));
    };
    let version = raw.get("version");
    let migrated = version.and_then(json::as_number) == Some(1.0);
    if !migrated && version.and_then(json::as_number) != Some(f64::from(FILE_VERSION)) {
        let version = js_string(version.map_or(ErrorInput::Undefined, ErrorInput::Json));
        return Err(format!("Unsupported snippets.json version: {version}").into());
    }
    let revision = raw
        .get("revision")
        .and_then(json::as_number)
        .and_then(JsSafeU64::from_f64)
        .map_or(0, JsSafeU64::get);
    let mut snippets = Vec::new();
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    if let Some(entries) = raw.get("snippets").and_then(Value::as_array) {
        for entry in entries {
            let parsed = if migrated {
                entry.as_object().and_then(|entry| {
                    let mut entry = entry.clone();
                    entry.insert("defaultArguments".into(), Value::String(String::new()));
                    normalize_snippet(&Value::Object(entry))
                })
            } else {
                normalize_snippet(entry)
            };
            let Some(snippet) = parsed else { continue };
            if ids.contains(&snippet.id) || names.contains(&snippet.definition.short_name) {
                continue;
            }
            if snippets.len() == SNIPPET_MAX_COUNT {
                return Err(format!(
                    "snippets.json exceeds the maximum of {SNIPPET_MAX_COUNT} snippets"
                )
                .into());
            }
            ids.insert(snippet.id.clone());
            names.insert(snippet.definition.short_name.clone());
            snippets.push(snippet);
        }
    }
    Ok((
        SnippetsFile {
            version: FILE_VERSION,
            revision,
            snippets: sort_snippets_by_short_name(&snippets),
        },
        migrated,
    ))
}

#[derive(Debug, thiserror::Error)]
#[error("The snippets catalog was committed, but its durability could not be confirmed.")]
pub struct SnippetCatalogCommittedUnknownError(#[source] pub(crate) Box<dyn Error>);

impl DiagnosticError for SnippetCatalogCommittedUnknownError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "SnippetCatalogCommittedUnknownError",
            code: None,
        }
    }
}

struct SnippetPolicy;

impl CatalogPolicy for SnippetPolicy {
    type State = SnippetsFile;

    fn revision(state: &Self::State) -> u64 {
        state.revision
    }

    fn set_revision(state: &mut Self::State, revision: u64) {
        state.revision = revision;
    }

    fn serialize(state: &Self::State) -> Result<Vec<u8>> {
        Ok(serialize_pretty_json_bytes(state).map_err(WriteFileError::from)?)
    }

    fn unknown_durability_error() -> StoreError {
        SnippetDomainError::new(
            SnippetErrorCode::CATALOG_SAVE_UNKNOWN,
            "The snippets catalog has an unconfirmed save; restart the server before further catalog changes.",
            503,
        )
        .into()
    }

    fn revision_conflict_error(_current: &Self::State) -> StoreError {
        let mut error = SnippetDomainError::new(
            SnippetErrorCode::REVISION_CONFLICT,
            "Snippets changed in another client; refresh and try again",
            409,
        );
        error.retryable = true;
        error.into()
    }

    fn revision_exhausted_error() -> StoreError {
        SnippetDomainError::new(
            SnippetErrorCode::REVISION_EXHAUSTED,
            "Snippet revision limit reached",
            409,
        )
        .into()
    }

    fn committed_unknown_error(cause: Box<dyn Error>) -> StoreError {
        SnippetCatalogCommittedUnknownError(cause).into()
    }
}

pub struct SnippetStore {
    catalog: RevisionedCatalog<SnippetPolicy>,
}

impl SnippetStore {
    pub fn persistence(&self) -> Persistence {
        self.catalog.persistence()
    }

    pub async fn open(workspace_dir: impl AsRef<Path>) -> Result<Rc<Self>> {
        Self::open_with_writer(workspace_dir, Rc::new(JsonFileStore::default())).await
    }

    async fn open_with_writer(
        workspace_dir: impl AsRef<Path>,
        writer: Rc<dyn AtomicBytesWriter>,
    ) -> Result<Rc<Self>> {
        let path = workspace_dir.as_ref().join("snippets.json");
        let file = match fs::read(&path).await {
            Ok(raw) => {
                let value = parse_stored_json(&String::from_utf8_lossy(&raw), "snippets.json")?;
                let (file, migrated) = normalize_file(&value)?;
                if migrated {
                    let payload =
                        serialize_pretty_json_bytes(&file).map_err(WriteFileError::from)?;
                    writer
                        .write_bytes(&path, &payload)
                        .await
                        .map_err(map_catalog_write_error::<SnippetPolicy>)?;
                }
                file
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => SnippetsFile::default(),
            Err(error) => return Err(error.into()),
        };
        Ok(Rc::new(Self {
            catalog: RevisionedCatalog::new(path, file, writer),
        }))
    }

    pub async fn drain(&self) {
        self.catalog.drain().await;
    }

    pub(crate) fn short_names(&self) -> HashSet<String> {
        self.catalog.with_state(|file| {
            file.snippets
                .iter()
                .map(|entry| entry.definition.short_name.clone())
                .collect()
        })
    }

    pub fn snapshot(&self) -> SnippetsSnapshot {
        self.catalog.with_state(|file| SnippetsSnapshot {
            revision: file.revision,
            snippets: file.snippets.clone(),
        })
    }

    pub fn get_by_short_name(&self, short_name: &str) -> Option<Snippet> {
        self.catalog.with_state(|file| {
            file.snippets
                .iter()
                .find(|entry| entry.definition.short_name == short_name)
                .cloned()
        })
    }

    pub async fn create(
        self: &Rc<Self>,
        snippet: Snippet,
        expected_revision: u64,
        validate_short_name: impl FnOnce() -> Result<()> + 'static,
    ) -> Result<()> {
        self.mutate(expected_revision, move |snippets| {
            if snippets.len() == SNIPPET_MAX_COUNT {
                return Err(SnippetDomainError::new(
                    SnippetErrorCode::LIMIT_REACHED,
                    format!("A maximum of {SNIPPET_MAX_COUNT} snippets is allowed"),
                    409,
                )
                .into());
            }
            if snippets
                .iter()
                .any(|entry| entry.definition.short_name == snippet.definition.short_name)
            {
                return Err(name_conflict(&snippet.definition.short_name).into());
            }
            if snippets.iter().any(|entry| entry.id == snippet.id) {
                return Err(SnippetDomainError::new(
                    SnippetErrorCode::VALIDATION_FAILED,
                    "Snippet ID already exists",
                    409,
                )
                .into());
            }
            validate_short_name()?;
            snippets.push(snippet);
            Ok(())
        })
        .await
    }

    pub(super) async fn update(
        self: &Rc<Self>,
        id: String,
        definition: SnippetDefinitionInput,
        updated_at: CatalogTimestamp,
        expected_revision: u64,
        validate_short_name: impl FnOnce() -> Result<()> + 'static,
    ) -> Result<()> {
        self.mutate(expected_revision, move |snippets| {
            let index = snippets
                .iter()
                .position(|entry| entry.id == id)
                .ok_or_else(not_found)?;
            if snippets
                .iter()
                .any(|entry| entry.id != id && entry.definition.short_name == definition.short_name)
            {
                return Err(name_conflict(&definition.short_name).into());
            }
            validate_short_name()?;
            let current = &mut snippets[index];
            current.updated_at = updated_at.monotonic_iso_after(&current.updated_at)?;
            current.definition = definition;
            Ok(())
        })
        .await
    }

    pub async fn remove(self: &Rc<Self>, id: String, expected_revision: u64) -> Result<()> {
        self.mutate(expected_revision, move |snippets| {
            let index = snippets
                .iter()
                .position(|entry| entry.id == id)
                .ok_or_else(not_found)?;
            snippets.remove(index);
            Ok(())
        })
        .await
    }

    async fn mutate(
        self: &Rc<Self>,
        expected_revision: u64,
        change: impl FnOnce(&mut Vec<Snippet>) -> Result<()> + 'static,
    ) -> Result<()> {
        self.catalog
            .mutate(expected_revision, move |draft| {
                change(&mut draft.snippets)?;
                draft.snippets = sort_snippets_by_short_name(&draft.snippets);
                Ok(())
            })
            .await?;
        Ok(())
    }
}

fn not_found() -> SnippetDomainError {
    SnippetDomainError::new(SnippetErrorCode::NOT_FOUND, "Snippet not found", 404)
}

fn name_conflict(short_name: &str) -> SnippetDomainError {
    SnippetDomainError::new(
        SnippetErrorCode::NAME_CONFLICT,
        format!("A snippet named {short_name} already exists"),
        409,
    )
}

#[cfg(test)]
mod tests;
