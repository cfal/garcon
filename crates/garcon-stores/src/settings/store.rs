use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::persistence::{DetachedWrites, Persistence};
use garcon_base::{
    errors::NamedError,
    event_loop::microtask_hop,
    json_file_store::{AtomicJsonWriter, JsonFileStore},
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    reference_retention::{ReferenceLease, RetainReferences},
    subscription::Subscription,
};
use garcon_contract::script_permissions::{
    ScriptPermissionProfile, WorkspaceScriptPermissions, validate_script_profiles,
};
use garcon_contract::settings::{
    AGENT_COMMAND_SETTING_KEYS, DEFAULT_REMOTE_FEATURE_SETTINGS, GENERATION_UI_SETTING_KEYS,
    default_execution_defaults, normalize_remote_feature_settings,
};
use garcon_js::json;
use garcon_js::json::Opaque;
use serde_json::{Map, Value};

use super::settings_shared::{
    normalize_remote_settings_version, normalize_ui_settings, optional_string,
    sanitize_folder_filter, sanitize_string_array,
};
use super::startup_recents::{
    dedupe_recent_agent_settings, sanitize_execution_defaults_settings, sanitize_path_settings,
    sanitize_recent_agent_settings,
};
use super::types::{ChatFolder, ProjectSettings, SavedChatSearch};
use crate::error::{StoreError, StoreResult};

type BoxError = Box<dyn Error>;
type ChangeListener = dyn Fn(&SettingsChange) -> Result<(), BoxError>;

const WRITE_LOCK: &str = "project-settings";
const INVALID_PROFILES: &str = "Invalid scriptPermissionProfiles in project-settings.json. Check profile identifiers, names and rules before retrying.";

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
    pub retain_executor_references: Option<RetainReferences>,
    pub retain_provider_references: Option<RetainReferences>,
}

pub struct SettingsStore {
    file_path: PathBuf,
    current: RefCell<Rc<ProjectSettings>>,
    script_authority_generation: Cell<uuid::Uuid>,
    write_lock: KeyedLock,
    persistence: Persistence,
    catalog_mutations: DetachedWrites,
    writer: Rc<dyn AtomicJsonWriter<ProjectSettings>>,
    options: SettingsStoreOptions,
    pending: RefCell<Option<PendingDurability>>,
    active_writes: Cell<usize>,
    pub(super) cli_defaults_leases: Rc<()>,
    listeners: ListenerSet<ChangeListener>,
}

struct PendingDurability {
    notifications: Vec<SettingsChange>,
    providers: HashSet<String>,
}

struct ActiveWrite<'a>(&'a Cell<usize>);

impl Drop for ActiveWrite<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

fn retain(
    port: Option<&RetainReferences>,
    next: &[String],
    previous: &[String],
) -> StoreResult<Option<ReferenceLease>> {
    port.map(|callback| callback(next, previous))
        .transpose()
        .map_err(StoreError::from)
}

impl SettingsStore {
    pub(super) fn confirmed_snapshot(&self) -> Option<Rc<ProjectSettings>> {
        self.pending.borrow().is_none().then(|| self.snapshot())
    }

    pub(super) fn settled_confirmed_snapshot(&self) -> Option<Rc<ProjectSettings>> {
        if self.active_writes.get() > 0 || !self.catalog_mutations.is_empty() {
            return None;
        }
        self.confirmed_snapshot()
    }

    fn begin_write(&self) -> ActiveWrite<'_> {
        self.active_writes.set(self.active_writes.get() + 1);
        ActiveWrite(&self.active_writes)
    }

    pub fn persistence(&self) -> Persistence {
        self.persistence.clone()
    }

    pub async fn open(
        workspace_dir: impl AsRef<Path>,
        options: SettingsStoreOptions,
    ) -> StoreResult<Rc<Self>> {
        Self::open_with_writer(workspace_dir, options, Rc::new(JsonFileStore::default())).await
    }

    async fn open_with_writer(
        workspace_dir: impl AsRef<Path>,
        options: SettingsStoreOptions,
        writer: Rc<dyn AtomicJsonWriter<ProjectSettings>>,
    ) -> StoreResult<Rc<Self>> {
        let workspace_dir = workspace_dir.as_ref();
        tokio::fs::create_dir_all(workspace_dir).await?;
        let file_path = workspace_dir.join("project-settings.json");
        let (settings, migrated) = read(&file_path).await?;
        let store = Rc::new(Self {
            file_path,
            current: RefCell::new(Rc::new(settings)),
            script_authority_generation: Cell::new(uuid::Uuid::new_v4()),
            write_lock: KeyedLock::new(),
            persistence: Persistence::default(),
            catalog_mutations: DetachedWrites::new(),
            writer,
            options,
            pending: RefCell::new(None),
            active_writes: Cell::new(0),
            cli_defaults_leases: Rc::new(()),
            listeners: ListenerSet::default(),
        });
        if migrated {
            store.write_candidate(store.snapshot(), Vec::new()).await?;
        }
        Ok(store)
    }

    pub fn script_authority_generation(&self) -> Option<String> {
        self.confirmed_snapshot()
            .map(|_| self.script_authority_generation.get().to_string())
    }

    fn replace_settings(&self, next: Rc<ProjectSettings>) {
        let previous = self.current.replace(next.clone());
        if super::script_permissions_store::script_authority_changed(&previous, &next) {
            self.script_authority_generation.set(uuid::Uuid::new_v4());
        }
    }

    pub fn snapshot(&self) -> Rc<ProjectSettings> {
        Rc::clone(&self.current.borrow())
    }

    pub fn on_change(&self, listener: Rc<ChangeListener>) -> Subscription {
        self.listeners.subscribe(listener)
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        self.pending
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.providers.contains(id))
            || generation_references(&self.snapshot(), "apiProviderId")
                .iter()
                .any(|provider| provider == id)
    }

    pub async fn reload(&self) -> StoreResult<Rc<ProjectSettings>> {
        let _active = self.begin_write();
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || async {
                let (settings, migrated) = read(&self.file_path).await?;
                let settings = Rc::new(settings);
                self.check_cli_defaults_change(&settings)?;
                self.replace_settings(Rc::clone(&settings));
                self.pending.replace(None);
                if migrated {
                    self.write_candidate(Rc::clone(&settings), Vec::new())
                        .await?;
                }
                Ok(settings)
            })
            .await?
    }

    pub async fn confirm_durability(&self) -> StoreResult<()> {
        let _active = self.begin_write();
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || self.confirm_pending())
            .await?
    }

    pub async fn confirm_archive_state(&self, chat_id: &str) -> StoreResult<bool> {
        let _active = self.begin_write();
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || async {
                self.confirm_pending().await?;
                Ok(self
                    .snapshot()
                    .archived_chat_ids
                    .iter()
                    .any(|id| id == chat_id))
            })
            .await?
    }

    pub async fn save_settings(&self, raw: &Value) -> StoreResult<()> {
        let _active = self.begin_write();
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || async {
                let mut candidate = sanitize_project_settings(raw)?.0;
                self.confirm_pending().await?;
                let current = self.snapshot();
                candidate
                    .script_permissions
                    .clone_from(&current.script_permissions);
                candidate
                    .script_permission_profiles
                    .clone_from(&current.script_permission_profiles);
                candidate.script_policy_configured = current.script_policy_configured;
                candidate.features.agent_commands.scripts_enabled =
                    current.features.agent_commands.scripts_enabled;
                self.write_candidate(Rc::new(candidate), Vec::new()).await
            })
            .await?
    }

    pub async fn drain_catalog_mutations(&self) {
        self.catalog_mutations.drain().await;
    }

    pub(super) async fn mutate_detached<T: 'static>(
        self: &Rc<Self>,
        change: impl FnOnce(&mut ProjectSettings) -> StoreResult<Mutation<T>> + 'static,
    ) -> StoreResult<T> {
        let store = self.clone();
        self.catalog_mutations
            .run_started(async move { store.mutate(change).await })
            .await
    }

    pub(super) async fn mutate<T>(
        &self,
        change: impl FnOnce(&mut ProjectSettings) -> StoreResult<Mutation<T>>,
    ) -> StoreResult<T> {
        let _active = self.begin_write();
        self.persistence
            .run_exclusive(&self.write_lock, WRITE_LOCK, || async {
                let confirmed = self.confirm_pending().await;
                microtask_hop().await;
                confirmed?;
                let mut next = (*self.snapshot()).clone();
                let (result, notifications) = match change(&mut next)? {
                    Mutation::Unchanged(result) => return Ok(result),
                    Mutation::Save(result, notifications) => (result, notifications),
                };
                let raw = json::from_slice(&serde_json::to_vec(&next)?)?;
                self.write_candidate(Rc::new(sanitize_project_settings(&raw)?.0), notifications)
                    .await?;
                Ok(result)
            })
            .await?
    }

    async fn confirm_pending(&self) -> StoreResult<()> {
        if self.pending.borrow().is_none() {
            return Ok(());
        }
        let current = self.snapshot();
        let providers = self.retain_providers(&current, &current)?;
        self.writer
            .write_json(&self.file_path, &current)
            .await
            .map_err(|error| error.cause)?;
        drop(providers);
        self.publish(Vec::new())
    }

    async fn write_candidate(
        &self,
        candidate: Rc<ProjectSettings>,
        notifications: Vec<SettingsChange>,
    ) -> StoreResult<()> {
        let previous = self.snapshot();
        self.check_cli_defaults_change(&candidate)?;
        let _executors = retain(
            self.options.retain_executor_references.as_ref(),
            &generation_references(&candidate, "executorId"),
            &generation_references(&previous, "executorId"),
        )?;
        let providers = self.retain_providers(&candidate, &previous)?;
        if let Err(error) = self.writer.write_json(&self.file_path, &candidate).await {
            if error.renamed {
                let mut pending = self.pending.borrow_mut();
                let pending = pending.get_or_insert_with(|| PendingDurability {
                    notifications: Vec::new(),
                    providers: generation_references(&previous, "apiProviderId")
                        .into_iter()
                        .collect(),
                });
                pending
                    .providers
                    .extend(generation_references(&candidate, "apiProviderId"));
                pending.notifications.extend(notifications);
                self.replace_settings(candidate);
            }
            return Err(error.cause.into());
        }
        self.replace_settings(candidate);
        drop(providers);
        self.publish(notifications)
    }

    fn retain_providers(
        &self,
        candidate: &ProjectSettings,
        previous: &ProjectSettings,
    ) -> StoreResult<Option<ReferenceLease>> {
        let mut existing = generation_references(previous, "apiProviderId");
        if let Some(pending) = self.pending.borrow().as_ref() {
            existing.extend(pending.providers.iter().cloned());
        }
        retain(
            self.options.retain_provider_references.as_ref(),
            &generation_references(candidate, "apiProviderId"),
            &existing,
        )
    }

    fn publish(&self, notifications: Vec<SettingsChange>) -> StoreResult<()> {
        let mut confirmed = self
            .pending
            .take()
            .map_or_else(Vec::new, |pending| pending.notifications);
        confirmed.extend(notifications);
        for notification in &confirmed {
            let listeners = self.listeners.snapshot();
            for listener in listeners {
                listener(notification)?;
            }
        }
        Ok(())
    }
}

fn generation_references(settings: &ProjectSettings, field: &str) -> Vec<String> {
    GENERATION_UI_SETTING_KEYS
        .iter()
        .filter_map(|key| settings.ui[*key][field].as_str().map(str::to_owned))
        .collect()
}

async fn read(file_path: &Path) -> StoreResult<(ProjectSettings, bool)> {
    let raw = JsonFileStore::default()
        .read_json_state_file(
            file_path,
            || None,
            |value| {
                if !value.is_object() {
                    return Err(Box::new(NamedError {
                        name: "TypeError".into(),
                        message: "Project settings state must be a JSON object".into(),
                        code: None,
                    }));
                }
                Ok(Some(value))
            },
        )
        .await?;
    match raw {
        Some(value) => sanitize_project_settings(&value),
        None => Ok((empty_settings(), false)),
    }
}

fn empty_settings() -> ProjectSettings {
    let empty_object = || Opaque::from(Value::Object(Map::new()));
    ProjectSettings {
        features: DEFAULT_REMOTE_FEATURE_SETTINGS,
        script_permissions: None,
        script_permission_profiles: Vec::new(),
        script_policy_configured: None,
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

fn sanitize_project_settings(raw: &Value) -> StoreResult<(ProjectSettings, bool)> {
    let features = &raw["features"];
    let commands = &features["agentCommands"];
    let mut migrated = !raw.is_object()
        || !features["transcriptSearch"]["enabled"].is_boolean()
        || AGENT_COMMAND_SETTING_KEYS
            .iter()
            .any(|key| !commands[*key].is_boolean())
        || commands.as_object().is_some_and(|map| {
            map.keys().any(|key| {
                key != "scriptsEnabled" && !AGENT_COMMAND_SETTING_KEYS.contains(&key.as_str())
            })
        })
        || features.get("chatIdDiscovery").is_some();
    let script_permissions = raw
        .get("scriptPermissions")
        .map(|value| serde_json::from_value::<WorkspaceScriptPermissions>(value.clone()))
        .transpose()
        .map_err(|_| "Invalid scriptPermissions in project-settings.json. Check permission keys and values before retrying.")?;
    let script_permission_profiles = match raw.get("scriptPermissionProfiles") {
        Some(value) => {
            let profiles = serde_json::from_value::<Vec<ScriptPermissionProfile>>(value.clone())
                .map_err(|_| INVALID_PROFILES)?;
            if !validate_script_profiles(&profiles) {
                return Err(INVALID_PROFILES.into());
            }
            migrated |= value.as_array().is_some_and(Vec::is_empty)
                || serde_json::to_value(&profiles).ok().as_ref() != Some(value);
            profiles
        }
        None => Vec::new(),
    };
    let mut features = normalize_remote_feature_settings(features);
    features.agent_commands.script_policy_configured = false;
    features.agent_commands.scripts_enabled = script_permissions
        .as_ref()
        .is_some_and(|policy| policy.scripts_enabled);
    let script_policy_configured = features.agent_commands.scripts_enabled
        || match raw.get("scriptPolicyConfigured") {
            Some(Value::Bool(configured)) => *configured,
            _ => script_permissions.is_some() || raw.get("scriptPolicyConfigured").is_some(),
        };
    let script_policy_configured = (script_policy_configured || script_permissions.is_some())
        .then_some(script_policy_configured);
    migrated |=
        raw.get("scriptPolicyConfigured") != script_policy_configured.map(Value::Bool).as_ref();
    migrated |= commands.get("scriptsEnabled").is_some_and(|field| {
        field.as_bool() != Some(features.agent_commands.scripts_enabled)
            || field.as_bool() == Some(false)
    });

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

    let (paths, paths_migrated) = sanitize_path_settings(raw);
    let (recent, recent_migrated) = sanitize_recent_agent_settings(&raw["recentAgentSettings"]);
    let (execution_defaults, execution_migrated) =
        sanitize_execution_defaults_settings(&raw["executionDefaults"]);
    migrated |= paths_migrated || recent_migrated || execution_migrated;
    let chat_names = Value::Object(
        raw["chatNames"]
            .as_object()
            .into_iter()
            .flat_map(|map| map.iter())
            .filter(|(key, name)| key.as_str() != "__proto__" && name.is_string())
            .map(|(key, name)| (key.clone(), name.clone()))
            .collect(),
    );
    Ok((
        ProjectSettings {
            features,
            script_permissions,
            script_permission_profiles,
            script_policy_configured,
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
    ))
}

#[cfg(test)]
mod tests;
