//! Owns the cache and write lock for `project-settings.json`.

use std::collections::HashSet;
use std::error::Error;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use garcon_base::persistence::Persistence;
use garcon_base::{
    errors::NamedError,
    event_loop::{microtask_hop, spawn_started},
    json_file_store::{JsonFileStore, JsonWriteOptions, WriteFileError},
    keyed_lock::KeyedLock,
    listener_set::{ListenerSet, SendListenerSet},
    reference_retention::{RetainReferences, SendRetainReferences},
    subscription::{SendSubscription, Subscription},
};
use garcon_contract::settings::{
    AGENT_COMMAND_SETTING_KEYS, DEFAULT_REMOTE_FEATURE_SETTINGS, GENERATION_UI_SETTING_KEYS,
    default_execution_defaults, normalize_remote_feature_settings,
};
use garcon_js::json::Opaque;
use garcon_js::{json, path::native};
use serde_json::{Map, Value};
use tokio_util::task::TaskTracker;

use super::settings_shared::{
    normalize_remote_settings_version, normalize_ui_settings, optional_string,
    sanitize_folder_filter, sanitize_string_array,
};
use super::startup_recents::{
    dedupe_recent_agent_settings, full_execution_defaults_patch, legacy_execution_defaults,
    legacy_recent_agent_setting, order_execution_defaults_keys,
    sanitize_execution_defaults_settings, sanitize_path_settings, sanitize_recent_agent_settings,
};
use super::types::{ChatFolder, ProjectSettings, SavedChatSearch};

type BoxError = Box<dyn Error>;
type ChangeListener = dyn Fn(&SettingsChange) -> Result<(), BoxError>;
type SendChangeListener = dyn Fn(&SettingsChange) -> Result<(), BoxError> + Send + Sync;

const WRITE_LOCK: &str = "project-settings";
const LEGACY_KEYS: [&str; 8] = [
    "lastAgentId",
    "lastProjectPath",
    "lastModel",
    "lastApiProviderId",
    "lastModelEndpointId",
    "lastModelProtocol",
    "lastPermissionMode",
    "lastThinkingMode",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsChange {
    RemoteSettings,
    SessionName { chat_id: String, title: String },
    List { reason: String, chat_id: String },
}

pub(super) enum Mutation<T> {
    Unchanged(T),
    Save(T, Vec<SettingsChange>),
}

#[derive(Default)]
pub struct SettingsStoreOptions {
    pub retain_executor_references: Option<SendRetainReferences>,
    pub retain_provider_references: Option<SendRetainReferences>,
}

#[derive(Default)]
pub struct LocalSettingsStoreOptions {
    pub retain_executor_references: Option<RetainReferences>,
    pub retain_provider_references: Option<RetainReferences>,
    pub shared: SettingsStoreOptions,
}

struct WriteFailure {
    renamed: bool,
    source: BoxError,
}

#[async_trait::async_trait(?Send)]
trait SettingsWriter: Send + Sync {
    async fn write(&self, file_path: &str, settings: &ProjectSettings) -> Result<(), WriteFailure>;
}

#[async_trait::async_trait(?Send)]
impl SettingsWriter for JsonFileStore {
    async fn write(&self, file_path: &str, settings: &ProjectSettings) -> Result<(), WriteFailure> {
        self.write_json_file_atomic(
            file_path,
            settings,
            JsonWriteOptions {
                mode: Some(0o600),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| WriteFailure {
            renamed: matches!(&error, WriteFileError::Atomic(error) if error.renamed),
            source: error.into(),
        })?;
        Ok(())
    }
}

pub struct SettingsStore {
    file_path: String,
    state: Mutex<SettingsState>,
    write_lock: KeyedLock,
    persistence: Persistence,
    catalog_mutations: TaskTracker,
    writer: Arc<dyn SettingsWriter>,
    options: SettingsStoreOptions,
    requires_local_effects: bool,
    listeners: SendListenerSet<SendChangeListener>,
}

struct SettingsState {
    current: Arc<ProjectSettings>,
    pending: Option<PendingDurability>,
}

struct PendingDurability {
    notifications: Vec<SettingsChange>,
    providers: HashSet<String>,
}

pub struct LocalSettingsStore {
    store: Arc<SettingsStore>,
    effects: LocalSettingsEffects,
}

struct LocalSettingsEffects {
    retain_executor_references: Option<RetainReferences>,
    retain_provider_references: Option<RetainReferences>,
    listeners: ListenerSet<ChangeListener>,
}

impl LocalSettingsStore {
    pub async fn open(
        workspace_dir: &str,
        options: LocalSettingsStoreOptions,
    ) -> Result<Rc<Self>, BoxError> {
        Self::open_with_writer(workspace_dir, options, Arc::new(JsonFileStore::default())).await
    }

    async fn open_with_writer(
        workspace_dir: &str,
        options: LocalSettingsStoreOptions,
        writer: Arc<dyn SettingsWriter>,
    ) -> Result<Rc<Self>, BoxError> {
        let effects = LocalSettingsEffects {
            retain_executor_references: options.retain_executor_references,
            retain_provider_references: options.retain_provider_references,
            listeners: ListenerSet::default(),
        };
        let store =
            SettingsStore::open_with_writer(workspace_dir, options.shared, writer, Some(&effects))
                .await?;
        Ok(Rc::new(Self { store, effects }))
    }

    pub fn shared(&self) -> Arc<SettingsStore> {
        self.store.clone()
    }

    pub fn snapshot(&self) -> Arc<ProjectSettings> {
        self.store.snapshot()
    }

    pub fn on_change(&self, listener: Rc<ChangeListener>) -> Subscription {
        self.effects.listeners.subscribe(listener)
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        self.store.references_api_provider(id)
    }

    fn core(&self) -> &SettingsStore {
        &self.store
    }

    fn local_effects(&self) -> Option<&LocalSettingsEffects> {
        Some(&self.effects)
    }
}

impl SettingsStore {
    pub async fn open(
        workspace_dir: &str,
        options: SettingsStoreOptions,
    ) -> Result<Arc<Self>, BoxError> {
        Self::open_with_writer(
            workspace_dir,
            options,
            Arc::new(JsonFileStore::default()),
            None,
        )
        .await
    }

    async fn open_with_writer(
        workspace_dir: &str,
        options: SettingsStoreOptions,
        writer: Arc<dyn SettingsWriter>,
        local: Option<&LocalSettingsEffects>,
    ) -> Result<Arc<Self>, BoxError> {
        tokio::fs::create_dir_all(workspace_dir).await?;
        let file_path = native::join(&[workspace_dir, "project-settings.json"]);
        let (settings, migrated) = read(&file_path).await?;
        let store = Arc::new(Self {
            file_path,
            state: Mutex::new(SettingsState {
                current: Arc::new(settings),
                pending: None,
            }),
            write_lock: KeyedLock::new(),
            persistence: Persistence::default(),
            catalog_mutations: TaskTracker::new(),
            writer,
            options,
            requires_local_effects: local.is_some(),
            listeners: SendListenerSet::default(),
        });
        if migrated {
            store
                .mutate_with_local_hooks(local, async |write| {
                    write.write_candidate(store.snapshot(), Vec::new()).await
                })
                .await?;
        }
        Ok(store)
    }

    pub fn snapshot(&self) -> Arc<ProjectSettings> {
        self.state().current.clone()
    }

    pub fn on_change(&self, listener: Arc<SendChangeListener>) -> SendSubscription {
        self.listeners.subscribe(listener)
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        let current = {
            let state = self.state();
            if state
                .pending
                .as_ref()
                .is_some_and(|pending| pending.providers.contains(id))
            {
                return true;
            }
            state.current.clone()
        };
        generation_references(&current, "apiProviderId")
            .iter()
            .any(|provider| provider == id)
    }

    fn state(&self) -> MutexGuard<'_, SettingsState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn core(&self) -> &Self {
        self
    }

    fn local_effects(&self) -> Option<&LocalSettingsEffects> {
        None
    }

    async fn mutate_with_local_hooks<T>(
        &self,
        local: Option<&LocalSettingsEffects>,
        work: impl AsyncFnOnce(SettingsWrite<'_>) -> Result<T, BoxError>,
    ) -> Result<T, BoxError> {
        if self.requires_local_effects && local.is_none() {
            return Err(
                "Controller-bound settings must be written through the local binding".into(),
            );
        }
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || {
                work(SettingsWrite { store: self, local })
            })
            .await?
    }
}

impl_settings! { [Owner]
    pub fn persistence(&self) -> Persistence {
        self.core().persistence.clone()
    }

    pub async fn reload(&self) -> Result<Arc<ProjectSettings>, BoxError> {
        self.core().mutate_with_local_hooks(self.local_effects(), async |write| {
            let (settings, migrated) = read(&write.store.file_path).await?;
            let settings = Arc::new(settings);
            {
                let mut state = write.store.state();
                state.current = settings.clone();
                state.pending = None;
            }
            if migrated {
                write.write_candidate(settings.clone(), Vec::new()).await?;
            }
            Ok(settings)
        }).await
    }

    pub async fn confirm_durability(&self) -> Result<(), BoxError> {
        self.core().mutate_with_local_hooks(self.local_effects(), async |write| {
            write.confirm_pending().await
        }).await
    }

    pub async fn confirm_archive_state(&self, chat_id: &str) -> Result<bool, BoxError> {
        self.core().mutate_with_local_hooks(self.local_effects(), async |write| {
            write.confirm_pending().await?;
            Ok(write.store.snapshot().archived_chat_ids.iter().any(|id| id == chat_id))
        }).await
    }

    pub async fn save_settings(&self, raw: &Value) -> Result<(), BoxError> {
        self.core().mutate_with_local_hooks(self.local_effects(), async |write| {
            write.confirm_pending().await?;
            write.write_candidate(Arc::new(sanitize_project_settings(raw).0), Vec::new()).await
        }).await
    }

    pub async fn drain_catalog_mutations(&self) {
        self.core().catalog_mutations.close();
        self.core().catalog_mutations.wait().await;
    }

    pub(super) async fn mutate_detached<T: 'static>(
        self: &Owner<Self>,
        change: impl FnOnce(&mut ProjectSettings) -> Result<Mutation<T>, BoxError> + 'static,
    ) -> Result<T, BoxError> {
        let store = self.clone();
        spawn_started(
            self.core().catalog_mutations.track_future(async move { store.mutate(change).await }),
        ).await?
    }

    pub(super) async fn mutate<T>(
        &self,
        change: impl FnOnce(&mut ProjectSettings) -> Result<Mutation<T>, BoxError>,
    ) -> Result<T, BoxError> {
        self.core().mutate_with_local_hooks(self.local_effects(), async move |write| {
            let confirmed = write.confirm_pending().await;
            // A clean confirmation is ready in Rust, but Bun awaits it under this lock.
            microtask_hop().await;
            confirmed?;
            let mut next = (*write.store.snapshot()).clone();
            let (result, notifications) = match change(&mut next)? {
                Mutation::Unchanged(result) => return Ok(result),
                Mutation::Save(result, notifications) => (result, notifications),
            };
            let raw = json::from_slice(&serde_json::to_vec(&next)?)?;
            write.write_candidate(Arc::new(sanitize_project_settings(&raw).0), notifications).await?;
            Ok(result)
        }).await
    }
}

struct SettingsWrite<'a> {
    store: &'a SettingsStore,
    local: Option<&'a LocalSettingsEffects>,
}

impl SettingsWrite<'_> {
    async fn confirm_pending(&self) -> Result<(), BoxError> {
        if self.store.state().pending.is_none() {
            return Ok(());
        }
        let current = self.store.snapshot();
        let providers = self.retain_providers(&current, &current)?;
        self.store
            .writer
            .write(&self.store.file_path, &current)
            .await
            .map_err(|error| error.source)?;
        drop(providers);
        self.publish(Vec::new())
    }

    async fn write_candidate(
        &self,
        candidate: Arc<ProjectSettings>,
        notifications: Vec<SettingsChange>,
    ) -> Result<(), BoxError> {
        let previous = self.store.snapshot();
        let executors = self.retain(
            &self.store.options.retain_executor_references,
            |options| options.retain_executor_references.as_ref(),
            &generation_references(&candidate, "executorId"),
            &generation_references(&previous, "executorId"),
        )?;
        let providers = self.retain_providers(&candidate, &previous)?;
        if let Err(error) = self
            .store
            .writer
            .write(&self.store.file_path, &candidate)
            .await
        {
            if error.renamed {
                let old = generation_references(&previous, "apiProviderId");
                let new = generation_references(&candidate, "apiProviderId");
                let mut state = self.store.state();
                let pending = state.pending.get_or_insert_with(|| PendingDurability {
                    notifications: Vec::new(),
                    providers: old.into_iter().collect(),
                });
                pending.providers.extend(new);
                pending.notifications.extend(notifications);
                state.current = candidate;
            }
            return Err(error.source);
        }
        self.store.state().current = candidate;
        drop(providers);
        let result = self.publish(notifications);
        drop(executors);
        result
    }

    fn retain_providers(
        &self,
        candidate: &ProjectSettings,
        previous: &ProjectSettings,
    ) -> Result<RetainedReferences, BoxError> {
        let mut existing = generation_references(previous, "apiProviderId");
        if let Some(pending) = self.store.state().pending.as_ref() {
            existing.extend(pending.providers.iter().cloned());
        }
        self.retain(
            &self.store.options.retain_provider_references,
            |options| options.retain_provider_references.as_ref(),
            &generation_references(candidate, "apiProviderId"),
            &existing,
        )
    }

    fn retain(
        &self,
        shared: &Option<SendRetainReferences>,
        local: impl FnOnce(&LocalSettingsEffects) -> Option<&RetainReferences>,
        next: &[String],
        previous: &[String],
    ) -> Result<RetainedReferences, BoxError> {
        let shared = shared
            .as_ref()
            .map(|callback| callback(next, previous))
            .transpose()?;
        let local = self
            .local
            .and_then(local)
            .map(|callback| callback(next, previous))
            .transpose()?;
        Ok(RetainedReferences {
            _shared: shared,
            _local: local,
        })
    }

    fn publish(&self, notifications: Vec<SettingsChange>) -> Result<(), BoxError> {
        let pending = self.store.state().pending.take();
        let mut confirmed = pending.map_or_else(Vec::new, |pending| pending.notifications);
        confirmed.extend(notifications);
        for notification in &confirmed {
            for listener in self.store.listeners.snapshot() {
                listener(notification)?;
            }
            if let Some(local) = self.local {
                for listener in local.listeners.snapshot() {
                    listener(notification)?;
                }
            }
        }
        Ok(())
    }
}

struct RetainedReferences {
    _shared: Option<garcon_base::reference_retention::SendReferenceLease>,
    _local: Option<garcon_base::reference_retention::ReferenceLease>,
}

fn generation_references(settings: &ProjectSettings, field: &str) -> Vec<String> {
    GENERATION_UI_SETTING_KEYS
        .iter()
        .filter_map(|key| settings.ui[*key][field].as_str().map(str::to_owned))
        .collect()
}

async fn read(file_path: &str) -> Result<(ProjectSettings, bool), BoxError> {
    Ok(JsonFileStore::default()
        .read_json_state_file(
            file_path,
            || (empty_settings(), false),
            |value| {
                if !value.is_object() {
                    return Err(Box::new(NamedError {
                        name: "TypeError".into(),
                        message: "Project settings state must be a JSON object".into(),
                        code: None,
                    }));
                }
                Ok(sanitize_project_settings(&value))
            },
        )
        .await?)
}

fn empty_settings() -> ProjectSettings {
    let empty_object = || Opaque::from(Value::Object(Map::new()));
    ProjectSettings {
        features: DEFAULT_REMOTE_FEATURE_SETTINGS,
        ui: empty_object(),
        paths: empty_object(),
        chat_names: empty_object(),
        remote_settings_version: 0,
        pinned_chat_ids: Vec::new(),
        normal_chat_ids: Vec::new(),
        archived_chat_ids: Vec::new(),
        recent_agent_settings: Vec::new(),
        execution_defaults: garcon_contract::settings::RemoteExecutionDefaults {
            global: default_execution_defaults(),
            by_agent: Default::default(),
        },
        chat_folders: Vec::new(),
        saved_chat_searches: Vec::new(),
    }
}

fn sanitize_folder(raw: &Value) -> Option<ChatFolder> {
    Some(ChatFolder {
        id: optional_string(&raw["id"])?.into(),
        name: optional_string(&raw["name"])?.into(),
        filter: sanitize_folder_filter(&raw["filter"]),
        created_at: optional_string(&raw["createdAt"])?.into(),
    })
}

fn sanitize_saved_search(raw: &Value) -> Option<SavedChatSearch> {
    let flag = |name| raw[name].as_bool().unwrap_or_default();
    let show_as_sidebar_pill = flag("showAsSidebarPill");
    let show_in_sidebar_menu = flag("showInSidebarMenu");
    let show_in_search_dialog = flag("showInSearchDialog");
    if !(show_as_sidebar_pill || show_in_sidebar_menu || show_in_search_dialog) {
        return None;
    }
    Some(SavedChatSearch {
        id: optional_string(&raw["id"])?.into(),
        title: optional_string(&raw["title"]).map(str::to_owned),
        query: optional_string(&raw["query"])?.into(),
        show_as_sidebar_pill,
        show_in_sidebar_menu,
        show_in_search_dialog,
        created_at: optional_string(&raw["createdAt"])?.into(),
        updated_at: optional_string(&raw["updatedAt"])?.into(),
    })
}

fn sanitize_project_settings(raw: &Value) -> (ProjectSettings, bool) {
    let features = &raw["features"];
    let commands = &features["agentCommands"];
    let mut migrated = !raw.is_object()
        || !features["transcriptSearch"]["enabled"].is_boolean()
        || AGENT_COMMAND_SETTING_KEYS
            .iter()
            .any(|key| !commands[*key].is_boolean())
        || commands.as_object().is_some_and(|map| {
            map.keys()
                .any(|key| !AGENT_COMMAND_SETTING_KEYS.contains(&key.as_str()))
        })
        || features.get("chatIdDiscovery").is_some();

    let chat_folders: Vec<_> = raw["chatFolders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(sanitize_folder)
        .collect();
    let saved_chat_searches: Vec<_> = raw["savedChatSearches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(sanitize_saved_search)
        .collect();
    migrated |= raw["chatFolders"]
        .as_array()
        .is_some_and(|rows| rows.len() != chat_folders.len());
    migrated |= raw["savedChatSearches"]
        .as_array()
        .is_some_and(|rows| rows.len() != saved_chat_searches.len());
    migrated |= LEGACY_KEYS.iter().any(|field| raw.get(*field).is_some());

    let (paths, paths_migrated) = sanitize_path_settings(raw);
    let (mut recent, recent_migrated) = sanitize_recent_agent_settings(&raw["recentAgentSettings"]);
    recent.extend(legacy_recent_agent_setting(raw));
    let (mut execution_defaults, execution_migrated) =
        sanitize_execution_defaults_settings(&raw["executionDefaults"]);
    migrated |= paths_migrated || recent_migrated || execution_migrated;
    if raw.get("lastPermissionMode").is_some() || raw.get("lastThinkingMode").is_some() {
        let legacy = legacy_execution_defaults(raw);
        if let Some(agent_id) = optional_string(&raw["lastAgentId"]) {
            execution_defaults
                .by_agent
                .insert(agent_id.into(), full_execution_defaults_patch(&legacy));
            order_execution_defaults_keys(&mut execution_defaults);
        }
        execution_defaults.global = legacy;
    }
    let chat_names = Value::Object(
        raw["chatNames"]
            .as_object()
            .into_iter()
            .flat_map(|map| map.iter())
            .filter(|(key, name)| key.as_str() != "__proto__" && name.is_string())
            .map(|(key, name)| (key.clone(), name.clone()))
            .collect(),
    );
    (
        ProjectSettings {
            features: normalize_remote_feature_settings(features),
            ui: normalize_ui_settings(&raw["ui"]).into(),
            paths: paths.into(),
            chat_names: chat_names.into(),
            remote_settings_version: normalize_remote_settings_version(
                &raw["remoteSettingsVersion"],
            ),
            pinned_chat_ids: sanitize_string_array(&raw["pinnedChatIds"]),
            normal_chat_ids: sanitize_string_array(&raw["normalChatIds"]),
            archived_chat_ids: sanitize_string_array(&raw["archivedChatIds"]),
            recent_agent_settings: dedupe_recent_agent_settings(recent),
            execution_defaults,
            chat_folders,
            saved_chat_searches,
        },
        migrated,
    )
}

#[cfg(test)]
mod tests;
