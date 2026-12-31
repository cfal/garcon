pub mod data;
use crate::persistence::{DetachedWrites, Persistence};
use garcon_base::reference_retention::RetainReferences;
use std::path::Path;
use std::{collections::HashSet, error::Error, rc::Rc};

use garcon_base::{
    errors::{DiagnosticError, ErrorInput, ErrorMetadata, js_string},
    json_file_store::{AtomicBytesWriter, JsonFileStore},
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    stored_json::parse_stored_json,
    subscription::Subscription,
};
use garcon_contract::executor_path::is_canonical_executor_path;
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_contract::preambles::{
    ChatPreambleSelection, PREAMBLE_ID_LIFETIME_MAX_COUNT, PREAMBLE_MAX_COUNT,
    PREAMBLES_FILE_MAX_BYTES, Preamble, PreambleDefinition, PreambleErrorCode, PreambleScope,
    PreamblesSnapshot, is_preamble_id, normalize_preamble, normalize_stored_preamble,
};
use garcon_contract::script_library::ScriptLibrary;
use garcon_js::{clock::to_iso_string, json};
use serde::Serialize;
use serde_json::Value;
use tokio::fs;

use crate::{
    catalog_timestamp::CatalogTimestamp,
    revisioned_catalog::{
        CatalogPolicy, RevisionedCatalog, map_catalog_write_error, reordered_by_id,
        serialize_pretty_json_bytes,
    },
};

use super::{
    Result,
    bundled::BundledPreambleDefinition,
    catalog_budget::composition_violation,
    errors::{PreambleDomainError, assert_catalog_composition},
};
use crate::error::StoreError;

mod files;
const FILE_VERSION: u8 = 4;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PreamblesFile {
    #[serde(skip)]
    broken: std::collections::HashMap<String, String>,
    version: u8,
    revision: u64,
    preambles: Vec<Preamble>,
    retired_preamble_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    legacy_retired_count: Option<usize>,
    #[serde(skip)]
    read_only: Option<String>,
}

impl Default for PreamblesFile {
    fn default() -> Self {
        Self {
            broken: Default::default(),
            version: FILE_VERSION,
            revision: 0,
            preambles: Vec::new(),
            retired_preamble_ids: Vec::new(),
            legacy_retired_count: None,
            read_only: None,
        }
    }
}

impl PreamblesFile {
    fn assign_names(&mut self, start: usize, mut taken: HashSet<String>) {
        let (existing, added) = self.preambles.split_at_mut(start);
        taken.extend(
            existing
                .iter()
                .filter_map(|entry| entry.definition.snippet_short_name.clone()),
        );
        if self.version < FILE_VERSION {
            for entry in existing {
                let name = &mut entry.definition.snippet_short_name;
                if entry.built_in
                    && name.is_none()
                    && let Some(bundle) = super::bundled::shipped_definition(&entry.id)
                {
                    *name = bundle
                        .definition
                        .snippet_short_name
                        .clone()
                        .filter(|n| taken.insert(n.clone()));
                }
            }
            self.version = FILE_VERSION;
        }
        for entry in added {
            let name = &mut entry.definition.snippet_short_name;
            if name.as_ref().is_some_and(|n| !taken.insert(n.clone())) {
                *name = None;
            }
        }
    }

    fn retired_ids(&self) -> (&[String], &[String]) {
        self.retired_preamble_ids
            .split_at(self.legacy_retired_count.unwrap_or_default())
    }

    fn restore_id(&mut self, id: &str) {
        if let Some(index) = self.retired_preamble_ids.iter().position(|item| item == id) {
            self.retired_preamble_ids.remove(index);
            if let Some(count) = self.legacy_retired_count
                && index < count
            {
                self.legacy_retired_count = (count > 1).then_some(count - 1);
            }
        }
    }

    fn check_writable(&self) -> Result<()> {
        if let Some(reason) = &self.read_only {
            return Err(PreambleDomainError::new(
                PreambleErrorCode::CATALOG_SAVE_UNKNOWN,
                reason.clone(),
                503,
            )
            .into());
        }
        Ok(())
    }

    fn freeze(&mut self, reason: String) {
        use garcon_base::log::{Logger, create_logger};
        create_logger("preambles").warn(&reason);
        self.read_only = Some(reason);
    }

    fn lifetime_id_count(&self) -> usize {
        self.preambles.len() + self.retired_preamble_ids.len()
    }

    fn executor_ids(&self) -> Vec<String> {
        self.preambles
            .iter()
            .flat_map(|preamble| match &preamble.definition.scope {
                PreambleScope::Global => [].as_slice(),
                PreambleScope::ProjectPaths { rules } => rules.as_slice(),
            })
            .map(|rule| {
                garcon_contract::executors::effective_executor_id(rule.executor_id.as_deref())
            })
            .collect()
    }

    fn assert_create_bounds(&self) -> Result<()> {
        if self.preambles.len() >= PREAMBLE_MAX_COUNT {
            return Err(PreambleDomainError::new(
                PreambleErrorCode::LIMIT_REACHED,
                format!("A maximum of {PREAMBLE_MAX_COUNT} preambles is allowed"),
                409,
            )
            .into());
        }
        if self.lifetime_id_count() >= PREAMBLE_ID_LIFETIME_MAX_COUNT {
            return Err(lifetime_limit().into());
        }
        Ok(())
    }

    fn assert_available_id(&self, id: &str) -> Result<()> {
        if self.preambles.iter().any(|preamble| preamble.id == id)
            || self
                .retired_preamble_ids
                .iter()
                .any(|retired| retired == id)
        {
            return Err(PreambleDomainError::new(
                PreambleErrorCode::ID_COLLISION,
                "Generated preamble ID collides with an active or retired ID",
                409,
            )
            .into());
        }
        Ok(())
    }
}

fn file_version(value: &Value) -> Result<u8> {
    let raw = value
        .as_object()
        .ok_or("preambles.json must contain an object")?;
    let version = raw.get("version");
    match version.and_then(json::as_number) {
        Some(number @ (1.0 | 2.0 | 3.0 | 4.0)) => Ok(number as u8),
        _ => {
            let version = js_string(version.map_or(ErrorInput::Undefined, ErrorInput::Json));
            Err(format!("Unsupported preambles.json version: {version}").into())
        }
    }
}

fn parse_file(value: &Value, version: u8) -> Result<PreamblesFile> {
    let raw = value
        .as_object()
        .ok_or("preambles.json must contain an object")?;
    let migrated = version == 1;
    let metadata = version >= 3;
    if raw.keys().any(|key| match key.as_str() {
        "version" | "revision" | "preambles" => false,
        "retiredPreambleIds" => migrated,
        "legacyRetiredCount" => !metadata,
        _ => true,
    }) {
        return Err("preambles.json is invalid".into());
    }
    let revision = raw
        .get("revision")
        .and_then(json::as_number)
        .and_then(JsSafeU64::from_f64)
        .ok_or("preambles.json is invalid")?
        .get();
    let preambles = parse_active(&value["preambles"], metadata)?;
    let retired_preamble_ids = if migrated {
        Vec::new()
    } else {
        parse_retired(&value["retiredPreambleIds"], &preambles)?
    };
    let legacy_retired_count = if version == 2 {
        (!retired_preamble_ids.is_empty()).then_some(retired_preamble_ids.len())
    } else {
        raw.get("legacyRetiredCount")
            .map(|v| {
                json::as_number(v)
                    .and_then(JsSafeU64::from_f64)
                    .and_then(|n| usize::try_from(n.get()).ok())
                    .filter(|&n| n <= retired_preamble_ids.len())
                    .ok_or("Invalid legacy retired count")
            })
            .transpose()?
    };
    let file = PreamblesFile {
        legacy_retired_count,
        read_only: None,
        broken: Default::default(),
        version: if metadata { version } else { FILE_VERSION },
        revision,
        preambles,
        retired_preamble_ids,
    };
    if file.lifetime_id_count() > PREAMBLE_ID_LIFETIME_MAX_COUNT {
        return Err("preambles.json exceeds the preamble ID lifetime limit".into());
    }
    Ok(file)
}

fn parse_active(raw: &Value, metadata: bool) -> Result<Vec<Preamble>> {
    const INVALID_PATH: &str = "preambles.json contains a non-canonical project path";
    let items = raw
        .as_array()
        .filter(|items| items.len() <= PREAMBLE_MAX_COUNT)
        .ok_or("preambles.json is invalid")?;
    let mut ids = HashSet::new();
    let mut preambles = Vec::with_capacity(items.len());
    for item in items {
        let preamble = if metadata {
            garcon_contract::preambles::normalize_preamble_metadata(item)
        } else {
            normalize_stored_preamble(item)
        }
        .filter(|preamble| !ids.contains(&preamble.id))
        .ok_or("preambles.json contains an invalid preamble")?;
        super::scripts::validate_definition(&preamble.definition)?;
        if let PreambleScope::ProjectPaths { rules } = &preamble.definition.scope {
            for (index, rule) in rules.iter().enumerate() {
                if item["scope"]["rules"][index]["projectPath"].as_str()
                    != Some(rule.project_path.as_str())
                    || !is_canonical_executor_path(&rule.project_path)
                {
                    return Err(INVALID_PATH.into());
                }
            }
        }
        ids.insert(preamble.id.clone());
        preambles.push(preamble);
    }
    if duplicate_short_name(&preambles).is_some() {
        return Err("preambles.json contains duplicate snippet aliases".into());
    }
    Ok(preambles)
}

fn duplicate_short_name(preambles: &[Preamble]) -> Option<&str> {
    let mut names = HashSet::new();
    preambles
        .iter()
        .filter_map(|preamble| preamble.definition.snippet_short_name.as_deref())
        .find(|name| !names.insert(*name))
}

fn parse_retired(raw: &Value, preambles: &[Preamble]) -> Result<Vec<String>> {
    let items = raw.as_array().ok_or("preambles.json is invalid")?;
    let mut retired = HashSet::new();
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .as_str()
            .filter(|id| is_preamble_id(item) && retired.insert(*id))
            .ok_or("preambles.json contains an invalid retired preamble ID")?;
        ids.push(id.to_owned());
    }
    if preambles
        .iter()
        .any(|preamble| retired.contains(preamble.id.as_str()))
    {
        return Err("preambles.json contains an ID that is both active and retired".into());
    }
    Ok(ids)
}

#[derive(Debug, thiserror::Error)]
#[error("The preambles catalog was committed, but its durability could not be confirmed.")]
pub struct PreambleCatalogCommittedUnknownError(#[source] pub(crate) Box<dyn Error>);

impl DiagnosticError for PreambleCatalogCommittedUnknownError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "PreambleCatalogCommittedUnknownError",
            code: None,
        }
    }
}

struct PreamblePolicy;

impl CatalogPolicy for PreamblePolicy {
    type State = PreamblesFile;

    fn revision(state: &Self::State) -> u64 {
        state.revision
    }

    fn set_revision(state: &mut Self::State, revision: u64) {
        state.revision = revision;
    }

    fn serialize(state: &Self::State) -> Result<Vec<u8>> {
        files::encode(state, state.revision)
    }

    async fn write(
        writer: &dyn AtomicBytesWriter,
        path: &Path,
        payload: &[u8],
        before: &PreamblesFile,
        after: &PreamblesFile,
    ) -> std::result::Result<(), garcon_base::json_file_store::AtomicWriteFailure> {
        files::commit(writer, path, payload, before, after).await
    }

    fn byte_limit() -> Option<(usize, fn() -> StoreError)> {
        Some((PREAMBLES_FILE_MAX_BYTES, || {
            PreambleDomainError::new(
                PreambleErrorCode::VALIDATION_FAILED,
                "The preambles catalog would exceed the maximum file size",
                400,
            )
            .into()
        }))
    }

    fn unknown_durability_error() -> StoreError {
        PreambleDomainError::new(
            PreambleErrorCode::CATALOG_SAVE_UNKNOWN,
            "The preambles catalog has an unconfirmed save; restart the server before further catalog changes.",
            503,
        )
        .into()
    }

    fn revision_conflict_error(_current: &Self::State) -> StoreError {
        let mut error = PreambleDomainError::new(
            PreambleErrorCode::REVISION_CONFLICT,
            "Preambles changed in another client; refresh and try again",
            409,
        );
        error.retryable = true;
        error.into()
    }

    fn revision_exhausted_error() -> StoreError {
        PreambleDomainError::new(
            PreambleErrorCode::REVISION_EXHAUSTED,
            "Preamble revision limit reached",
            409,
        )
        .into()
    }

    fn committed_unknown_error(cause: Box<dyn Error>) -> StoreError {
        PreambleCatalogCommittedUnknownError(cause).into()
    }
}

pub struct PreambleStore {
    data_locks: KeyedLock,
    data_writes: DetachedWrites,
    occupied_folders: HashSet<String>,
    catalog: RevisionedCatalog<PreamblePolicy>,
    listeners: ListenerSet<dyn Fn(u64)>,
}

impl PreambleStore {
    pub fn persistence(&self) -> Persistence {
        self.catalog.persistence()
    }

    pub async fn open(workspace_dir: impl AsRef<Path>) -> Result<Rc<Self>> {
        Self::open_with_writer(workspace_dir, Rc::new(JsonFileStore::default())).await
    }

    pub(super) async fn open_with_writer(
        workspace_dir: impl AsRef<Path>,
        writer: Rc<dyn AtomicBytesWriter>,
    ) -> Result<Rc<Self>> {
        let path = workspace_dir.as_ref().join("preambles.json");
        let file = match fs::read(&path).await {
            Ok(raw) => {
                let raw = std::str::from_utf8(&raw).map_err(|_| "preambles.json is not UTF-8")?;
                if raw.len() > PREAMBLES_FILE_MAX_BYTES {
                    return Err("preambles.json exceeds the maximum file size".into());
                }
                let mut value = parse_stored_json(raw, "preambles.json")?.into_value();
                let version = file_version(&value)?;
                if version >= 3 {
                    files::restore(&path, &mut value, version, writer.as_ref()).await?
                } else {
                    let mut file = parse_file(&value, version)?;
                    if composition_violation(&file.preambles)?.is_some() {
                        return Err(
                            "preambles.json contains an invalid combined preamble composition"
                                .into(),
                        );
                    }
                    if let Err(error) =
                        files::convert(writer.as_ref(), &path, version, raw.as_bytes(), &file).await
                    {
                        file.freeze(format!("Cannot convert {}. {error}", path.display()));
                    }
                    file
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => PreamblesFile::default(),
            Err(error) => return Err(error.into()),
        };
        let occupied_folders = files::inspect(&path, &file).await;
        Ok(Rc::new(Self {
            data_locks: KeyedLock::new(),
            data_writes: DetachedWrites::new(),
            occupied_folders,
            catalog: RevisionedCatalog::new(path, file, writer),
            listeners: ListenerSet::default(),
        }))
    }

    pub async fn drain(&self) {
        self.data_writes.drain().await;
        self.catalog.drain().await;
    }

    pub fn on_changed(&self, listener: Rc<dyn Fn(u64)>) -> Subscription {
        self.listeners.subscribe(listener)
    }

    pub fn revision(&self) -> u64 {
        self.catalog.with_state(|file| file.revision)
    }

    pub fn script_libraries(
        &self,
        selection: &ChatPreambleSelection,
        path: &str,
        executor: Option<&str>,
    ) -> Result<Vec<ScriptLibrary>> {
        self.catalog.with_state(|file| {
            super::selection::script_libraries_for_entries(
                selection,
                &file.preambles,
                path,
                executor,
            )
        })
    }

    pub fn scripts_still_selected(
        &self,
        libraries: &[ScriptLibrary],
        path: &str,
        executor: Option<&str>,
    ) -> bool {
        if libraries.is_empty() {
            return true;
        }
        self.catalog.with_state(|file| {
            let by_id = super::selection::preamble_lookup(&file.preambles, libraries.len());
            libraries.iter().all(|library| {
                by_id(&library.id).is_some_and(|entry| {
                    super::matching::preamble_scope_matches(entry, path, executor)
                        && entry.definition.script.as_ref().is_some_and(|source| {
                            source
                                .library()
                                .is_ok_and(|current| current.groups.contains_key(&library.group))
                        })
                })
            })
        })
    }

    pub(super) fn read_only_reason(&self) -> Option<String> {
        self.catalog.with_state(|file| file.read_only.clone())
    }

    pub fn snapshot(&self) -> PreamblesSnapshot {
        self.catalog.with_state(|file| PreamblesSnapshot {
            restorable_preambles: super::bundled::restorable(
                &file.preambles,
                &file.retired_preamble_ids,
            ),
            revision: file.revision,
            preambles: file.preambles.clone(),
        })
    }

    pub fn get_by_snippet_short_name(&self, name: &str) -> Option<Preamble> {
        self.catalog.with_state(|file| {
            file.preambles
                .iter()
                .find(|preamble| preamble.definition.snippet_short_name.as_deref() == Some(name))
                .cloned()
        })
    }

    pub(crate) fn expandable_snippet(&self, name: &str) -> Option<Preamble> {
        self.get_by_snippet_short_name(name).filter(|entry| {
            !entry.definition.unavailable()
                && !entry.definition.content.is_empty()
                && !super::bundled::is_script_marker(entry)
        })
    }

    pub fn lifetime_id_count(&self) -> usize {
        self.catalog.with_state(PreamblesFile::lifetime_id_count)
    }

    pub(super) async fn install_bundled(
        self: &Rc<Self>,
        definitions: &[BundledPreambleDefinition],
        installed_at_ms: i64,
        retain: Option<RetainReferences>,
        snippet_names: HashSet<String>,
    ) -> Result<usize> {
        let timestamp = to_iso_string(installed_at_ms)?;
        let mut normalized = Vec::new();
        for definition in definitions {
            normalized.push(Preamble {
                id: definition.id.clone(),
                built_in: true,
                definition: definition.definition.clone(),
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            });
        }

        let (revision, missing, install, upgrades) = self.catalog.with_state(|file| {
            let known: HashSet<_> = file
                .preambles
                .iter()
                .map(|preamble| preamble.id.as_str())
                .chain(file.retired_preamble_ids.iter().map(String::as_str))
                .collect();
            normalized.retain(|preamble| {
                !known.contains(preamble.id.as_str())
                    && !self.occupied_folders.contains(&preamble.id)
            });
            let slots = (PREAMBLE_MAX_COUNT - file.preambles.len())
                .min(PREAMBLE_ID_LIFETIME_MAX_COUNT - file.lifetime_id_count());
            let install = normalized.len().min(slots);
            let upgrades = file.version < FILE_VERSION
                || file
                    .preambles
                    .iter()
                    .any(super::bundled::needs_builtin_upgrade);
            (file.revision, normalized.len(), install, upgrades)
        });
        normalized.truncate(install);
        if install > 0 || upgrades {
            self.mutate(revision, retain, move |file| {
                for entry in &mut file.preambles {
                    if super::bundled::needs_builtin_upgrade(entry) {
                        super::bundled::mark_built_in(entry);
                    }
                }
                let start = file.preambles.len();
                file.preambles.extend(normalized);
                file.assign_names(start, snippet_names);
                Ok(())
            })
            .await?;
        }
        Ok(missing - install)
    }

    pub async fn create_with_generated_id(
        self: &Rc<Self>,
        expected_revision: u64,
        generate: impl FnOnce() -> String + 'static,
        build: impl FnOnce(&str) -> Preamble + 'static,
        validate_short_name: impl FnOnce() -> Result<()> + 'static,
        retain: RetainReferences,
    ) -> Result<()> {
        self.mutate(expected_revision, Some(retain), move |file| {
            file.assert_create_bounds()?;
            let id = generate();
            if !is_preamble_id(&Value::String(id.clone())) {
                return Err(PreambleDomainError::new(
                    PreambleErrorCode::VALIDATION_FAILED,
                    "Generated preamble ID is not a canonical UUID v4",
                    500,
                )
                .into());
            }
            file.assert_available_id(&id)?;
            let preamble = normalize_created(build(&id))?;
            if preamble.id != id {
                return Err(PreambleDomainError::new(
                    PreambleErrorCode::VALIDATION_FAILED,
                    "Generated preamble does not use its assigned ID",
                    500,
                )
                .into());
            }
            validate_short_name()?;
            file.preambles.push(preamble);
            Ok(())
        })
        .await
    }

    pub async fn create(
        self: &Rc<Self>,
        preamble: Preamble,
        expected_revision: u64,
        retain: RetainReferences,
    ) -> Result<()> {
        self.mutate(expected_revision, Some(retain), move |file| {
            file.assert_create_bounds()?;
            let preamble = normalize_created(preamble)?;
            file.assert_available_id(&preamble.id)?;
            file.preambles.push(preamble);
            Ok(())
        })
        .await
    }

    pub(super) async fn update(
        self: &Rc<Self>,
        id: String,
        definition: PreambleDefinition,
        updated_at: CatalogTimestamp,
        expected_revision: u64,
        validate_short_name: impl FnOnce() -> Result<()> + 'static,
        retain: RetainReferences,
    ) -> Result<()> {
        self.mutate(expected_revision, Some(retain), move |file| {
            let current = file
                .preambles
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(not_found)?;
            validate_short_name()?;
            current.updated_at = updated_at.monotonic_iso_after(&current.updated_at)?;
            current.built_in = super::bundled::matches_shipped_definition(&id, &definition);
            current.definition = definition;
            if super::bundled::is_script_marker(current) {
                current.definition.snippet_short_name = None;
            }
            file.broken.remove(&id);
            Ok(())
        })
        .await
    }

    pub(super) async fn restore_bundled(
        self: &Rc<Self>,
        ids: Vec<String>,
        now_ms: i64,
        expected_revision: u64,
        retain: RetainReferences,
        snippet_names: HashSet<String>,
    ) -> Result<()> {
        let created_at = to_iso_string(now_ms)?;
        let updated_at = CatalogTimestamp::new(now_ms)?;
        let store = self.clone();
        self.data_writes
            .run(async move {
                let keys = ids.iter().map(String::as_str).collect::<Vec<_>>();
                store
                    .data_locks
                    .run_exclusive_many(&keys, || async {
                        store.catalog.with_state(PreamblesFile::check_writable)?;
                        let (catalog_guard, file) =
                            store.catalog.acquire_revision(expected_revision).await?;
                        let candidates: Vec<_> =
                            super::bundled::restorable(&file.preambles, &file.retired_preamble_ids)
                                .into_iter()
                                .filter(|entry| ids.contains(&entry.id))
                                .collect();
                        if ids.is_empty() || candidates.len() != ids.len() {
                            return Err(PreambleDomainError::new(
                                PreambleErrorCode::VALIDATION_FAILED,
                                "Select one or more deleted or edited built-in preambles",
                                400,
                            )
                            .into());
                        }
                        let (legacy, _) = file.retired_ids();
                        drop(catalog_guard);
                        for candidate in candidates.iter().filter(|entry| entry.deleted) {
                            let id = &candidate.id;
                            prepare_restore(store.catalog.path(), id, legacy.contains(id)).await?;
                        }
                        files::sync_root(store.catalog.path()).await?;
                        store
                            .mutate(expected_revision, Some(retain), move |file| {
                                let start = file.preambles.len();
                                for candidate in candidates {
                                    if candidate.deleted {
                                        let bundle =
                                            super::bundled::shipped_definition(&candidate.id)
                                                .ok_or("Missing shipped preamble definition")?;
                                        file.restore_id(&candidate.id);
                                        file.assert_create_bounds()?;
                                        file.preambles.push(Preamble {
                                            id: candidate.id,
                                            built_in: true,
                                            definition: bundle.definition.clone(),
                                            created_at: created_at.clone(),
                                            updated_at: created_at.clone(),
                                        });
                                    } else {
                                        let current = file
                                            .preambles
                                            .iter_mut()
                                            .find(|entry| entry.id == candidate.id)
                                            .ok_or_else(not_found)?;
                                        current.updated_at =
                                            updated_at.monotonic_iso_after(&current.updated_at)?;
                                        super::bundled::mark_built_in(current);
                                        file.broken.remove(&candidate.id);
                                    }
                                }
                                file.assign_names(start, snippet_names);
                                Ok(())
                            })
                            .await
                    })
                    .await
            })
            .await
    }

    pub async fn remove(
        self: &Rc<Self>,
        id: String,
        expected_revision: u64,
        retain: RetainReferences,
    ) -> Result<()> {
        let store = self.clone();
        self.data_writes
            .run(async move {
                store
                    .data_locks
                    .run_exclusive_many(&[&id], || async {
                        let target = id.clone();
                        store
                            .mutate(expected_revision, Some(retain), move |file| {
                                let index = file
                                    .preambles
                                    .iter()
                                    .position(|entry| entry.id == target)
                                    .ok_or_else(not_found)?;
                                file.broken.remove(&target);
                                file.retired_preamble_ids
                                    .push(file.preambles.remove(index).id);
                                Ok(())
                            })
                            .await
                    })
                    .await
            })
            .await
    }

    pub async fn reorder(
        self: &Rc<Self>,
        ids: Vec<String>,
        expected_revision: u64,
        retain: RetainReferences,
    ) -> Result<()> {
        self.mutate(expected_revision, Some(retain), move |file| {
            file.preambles = reordered_by_id(&file.preambles, &ids, |preamble| &preamble.id)
                .ok_or_else(|| {
                    PreambleDomainError::new(
                        PreambleErrorCode::VALIDATION_FAILED,
                        "Preamble order is invalid",
                        400,
                    )
                })?;
            Ok(())
        })
        .await
    }

    async fn mutate(
        self: &Rc<Self>,
        expected_revision: u64,
        retain: Option<RetainReferences>,
        change: impl FnOnce(&mut PreamblesFile) -> Result<()> + 'static,
    ) -> Result<()> {
        self.catalog.with_state(PreamblesFile::check_writable)?;
        let store = Rc::clone(self);
        self.catalog
            .mutate_with_retention(
                expected_revision,
                move |draft| {
                    change(draft)?;
                    if let Some(name) = duplicate_short_name(&draft.preambles) {
                        return Err(PreambleDomainError::new(
                            PreambleErrorCode::SNIPPET_NAME_CONFLICT,
                            format!("A snippet named {name} already exists"),
                            409,
                        )
                        .into());
                    }
                    if draft.lifetime_id_count() > PREAMBLE_ID_LIFETIME_MAX_COUNT {
                        return Err(lifetime_limit().into());
                    }
                    assert_catalog_composition(&draft.preambles)?;
                    Ok(())
                },
                move |draft, before| {
                    retain
                        .map(|retain| retain(&draft.executor_ids(), &before.executor_ids()))
                        .transpose()
                        .map_err(StoreError::from)
                },
                move |revision| {
                    for listener in store.listeners.snapshot() {
                        listener(revision);
                    }
                },
            )
            .await?;
        Ok(())
    }
}

async fn prepare_restore(path: &Path, id: &str, legacy: bool) -> Result<()> {
    let failure = |detail: String| {
        PreambleDomainError::new(
            PreambleErrorCode::VALIDATION_FAILED,
            format!(
                "Preamble folder could not be removed: {}{detail}",
                files::folder_path(path, id).display()
            ),
            409,
        )
    };
    if !legacy {
        files::retire(path, id)
            .await
            .map_err(|error| failure(format!(" ({error})")))?;
    }
    if files::folder(path, id, false).await?.is_some() {
        return Err(failure(String::new()).into());
    }
    Ok(())
}

fn normalize_created(value: Preamble) -> Result<Preamble> {
    super::scripts::validate_definition(&value.definition)?;
    normalize_preamble(&serde_json::to_value(value)?).ok_or_else(|| {
        PreambleDomainError::new(
            PreambleErrorCode::VALIDATION_FAILED,
            "Preamble is invalid",
            500,
        )
        .into()
    })
}

fn not_found() -> PreambleDomainError {
    PreambleDomainError::new(PreambleErrorCode::NOT_FOUND, "Preamble not found", 404)
}

fn lifetime_limit() -> PreambleDomainError {
    PreambleDomainError::new(
        PreambleErrorCode::ID_LIFETIME_LIMIT_REACHED,
        format!(
            "The workspace preamble ID lifetime limit of {PREAMBLE_ID_LIFETIME_MAX_COUNT} is reached"
        ),
        409,
    )
}

#[cfg(test)]
mod tests;
