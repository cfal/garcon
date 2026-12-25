mod mutations;
#[cfg(test)]
mod shutdown_tests;

use garcon_base::reference_retention::{ReferenceLease, RetainReferences};
use garcon_stores::persistence::{DetachedWrites, Persistence};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    error::Error,
    io,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::{
    errors::{DiagnosticError, ErrorMetadata},
    json_file_store::{
        AtomicJsonWriter, AtomicWriteProgress, JsonFileStore, WriteFileError,
        repair_private_permissions,
    },
    listener_set::ListenerSet,
    log::{Logger, create_logger},
    stored_json::parse_stored_json,
    subscription::Subscription,
};
use garcon_contract::{
    chat_id::ChatId, executors::LOCAL_EXECUTOR_ID, script_permissions::ScriptPermissions,
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_js::OptionalNullable;
use tokio::sync::Mutex;

use crate::{
    debounced_save::DebouncedSave,
    registry_contracts::{ChatRegistryEntry, ChatRegistrySnapshot, StoredEntry},
    registry_entry_codec::{RegistryCodecError, parse_registry},
};

pub(crate) use mutations::handoff::{HandoffAction, PendingHandoff, stale_handoff};

pub use mutations::{
    ChatMutationDurability, ChatRegistryPatch, ChatRegistryProjectPathUpdate, NewChatRegistryEntry,
    PhasedChatUpdate, ProjectMoveReceipt, ProjectMoveRetry, ProjectPathConfirmation,
    ProjectWorkerReplaced, ReconciledDurability, RegistryDurability, ResolvedChat,
    WorkflowChildReservation, WriteOutcome,
};

type RegistryCallback = dyn Fn(&RegistryEvent) -> Result<(), Box<dyn Error>>;
pub(crate) type RegistryListener = Rc<RegistryCallback>;

pub struct ScriptChatAuthority {
    pub revision: u64,
    pub executor_id: String,
    pub agent_ownership_epoch: String,
    pub chat_script_permissions: ScriptPermissions,
    pub launch_script_restriction: ScriptPermissions,
    pub script_permissions: ScriptPermissions,
}

#[derive(Debug, Clone)]
pub struct ChatOwnership(Rc<()>);

#[derive(Clone)]
pub struct ChatIncarnationToken(crate::registry_contracts::ChatIncarnation);

impl std::fmt::Debug for ChatIncarnationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ChatIncarnationToken")
            .finish_non_exhaustive()
    }
}

impl PartialEq for ChatIncarnationToken {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ChatIncarnationToken {}

impl PartialEq for ChatOwnership {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ChatOwnership {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRemovalReason {
    UserDeletion,
    StartCompensation,
}

#[derive(Debug, Clone)]
pub enum RegistryEvent {
    ChatAdded(ChatId),
    ChatDurabilityConfirmed(ChatId),
    ChatRemoved(ChatId, ChatRemovalReason),
    ChatReadUpdated(ChatId, OptionalNullable<String>),
    ChatProjectPathUpdated(ChatProjectPathUpdatedPayload),
    ChatTagsUpdated(ChatId),
    ChatParentUpdated(ChatId),
    ChatPreambleSelectionUpdated(ChatId),
    ChatScriptAuthorityUpdated(ChatId),
    ChatScriptPermissionsUpdated(ChatId),
}

#[async_trait(?Send)]
pub trait RegistryWriter {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure>;

    async fn write_final_snapshot(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
        _progress: &AtomicWriteProgress,
    ) -> Result<(), RegistryWriteFailure> {
        self.write(path, snapshot).await
    }
}

pub use garcon_base::json_file_store::AtomicWriteFailure as RegistryWriteFailure;

#[async_trait(?Send)]
impl RegistryWriter for JsonFileStore {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        self.write_json(path, snapshot).await
    }

    async fn write_final_snapshot(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
        progress: &AtomicWriteProgress,
    ) -> Result<(), RegistryWriteFailure> {
        self.write_private_json_with_progress(path, snapshot, progress)
            .await
    }
}

pub struct ChatRegistryOptions {
    pub save_delay: Duration,
    pub writer: Rc<dyn RegistryWriter>,
    pub retain_executor_references: Option<RetainReferences>,
    pub retain_provider_references: Option<RetainReferences>,
}

impl Default for ChatRegistryOptions {
    fn default() -> Self {
        Self {
            save_delay: Duration::from_secs(1),
            writer: Rc::new(JsonFileStore::default()),
            retain_executor_references: None,
            retain_provider_references: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    StoredJson(#[from] garcon_base::stored_json::MalformedStoredJsonError),
    #[error(transparent)]
    Codec(#[from] RegistryCodecError),
    #[error(transparent)]
    Write(#[from] RegistryWriteFailure),
    #[error(transparent)]
    Reference(Box<dyn Error>),
    #[error(transparent)]
    Listener(Box<dyn Error>),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
    #[error("{0}")]
    Invalid(String),
    #[error("The chat registry has an unconfirmed save for {0}; reload before further changes.")]
    DurabilityUnknown(ChatId),
    #[error(transparent)]
    Domain(#[from] garcon_interface::domain_error::DomainError),
}

impl RegistryError {
    pub(crate) fn into_cause(self) -> Box<dyn Error> {
        match self {
            Self::Reference(error) | Self::Listener(error) => error,
            Self::Write(error) => error.cause,
            Self::Domain(error) => Box::new(error),
            error => Box::new(error),
        }
    }
}

impl DiagnosticError for RegistryError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        let name = match self {
            Self::DurabilityUnknown(_) => "ChatRegistryDurabilityUnknownError",
            Self::Codec(RegistryCodecError::ChatId(_)) => "InvalidChatIdError",
            Self::Write(error)
                if matches!(
                    error.cause.downcast_ref::<WriteFileError>(),
                    Some(WriteFileError::Atomic(_))
                ) =>
            {
                "AtomicJsonWriteError"
            }
            Self::Domain(error) => {
                return ErrorMetadata {
                    name: error.kind.name(),
                    code: Some(error.code.as_str()),
                };
            }
            _ => "Error",
        };
        ErrorMetadata { name, code: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum NativeSessionLookupResult {
    Found { chat_id: ChatId },
    NotFound,
    Ambiguous,
}

pub struct ChatRegistry {
    path: PathBuf,
    state: RefCell<State>,
    loaded_from_disk: bool,
    options: ChatRegistryOptions,
    write_lock: Mutex<()>,
    persistence: Persistence,
    listeners: ListenerSet<RegistryCallback>,
    writes: DetachedWrites,
    save_timer: DebouncedSave,
}

#[derive(Default)]
struct PinIndex {
    settings: std::rc::Weak<garcon_stores::settings::ProjectSettings>,
    ids: Rc<HashSet<String>>,
}

struct State {
    last_issued: Option<ChatId>,
    pins: PinIndex,
    workflow_branches: HashMap<ChatId, indexmap::IndexSet<ChatId>>,
    pending_runs: HashSet<ChatId>,
    pending_children: HashMap<ChatId, ChatId>,
    snapshot: Rc<ChatRegistrySnapshot>,
    revision: u64,
    ownership_revision: u64,
    dirty: bool,
    unknown: HashSet<ChatId>,
    pending_paths: HashMap<ChatId, ProjectMoveReceipt>,
    durable_providers: HashSet<String>,
    uncertain_providers: HashSet<String>,
    removed_executors: HashMap<String, (u64, ReferenceLease)>,
}

impl ChatRegistry {
    pub async fn open(workspace: &Path) -> Result<Rc<Self>, RegistryError> {
        Self::open_with_options(workspace, ChatRegistryOptions::default()).await
    }

    pub async fn open_with_options(
        workspace: &Path,
        options: ChatRegistryOptions,
    ) -> Result<Rc<Self>, RegistryError> {
        let path = workspace.join("chats.json");
        let (snapshot, loaded_from_disk) = match tokio::fs::read(&path).await {
            Ok(bytes) => {
                repair_private_permissions(
                    &path,
                    &create_logger("chats:registry"),
                    "sessions",
                    "chats.json",
                )
                .await;
                let value = parse_stored_json(&String::from_utf8_lossy(&bytes), "chats.json")?;
                let snapshot = parse_registry(&value)?;
                if value["sessions"].as_object().is_some_and(|sessions| {
                    sessions.values().any(|entry| {
                        entry.get("scriptPermissions").is_some()
                            || ["launchScriptRestriction", "chatScriptPermissions"]
                                .iter()
                                .any(|key| entry[*key].get("mode").is_some())
                    })
                }) {
                    options.writer.write(&path, &snapshot).await?;
                }
                (snapshot, true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (ChatRegistrySnapshot::empty(), false)
            }
            Err(error) => return Err(error.into()),
        };
        let durable_providers = provider_ids(snapshot.sessions.values());
        let mut workflow_branches = HashMap::<_, indexmap::IndexSet<_>>::new();
        for id in snapshot.sessions.keys() {
            if let Some(run) = snapshot.workflow_owner(id) {
                workflow_branches
                    .entry(run.clone())
                    .or_default()
                    .insert(id.clone());
            }
        }
        Ok(Rc::new(Self {
            path,
            loaded_from_disk,
            options,
            write_lock: Mutex::new(()),
            persistence: Persistence::default(),
            listeners: ListenerSet::default(),
            writes: DetachedWrites::new(),
            save_timer: DebouncedSave::default(),
            state: RefCell::new(State {
                last_issued: None,
                workflow_branches,
                pins: PinIndex::default(),
                pending_runs: HashSet::new(),
                pending_children: HashMap::new(),
                snapshot: Rc::new(snapshot),
                revision: 0,
                ownership_revision: 0,
                dirty: false,
                unknown: HashSet::new(),
                pending_paths: HashMap::new(),
                durable_providers,
                uncertain_providers: HashSet::new(),
                removed_executors: HashMap::new(),
            }),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn loaded_from_disk(&self) -> bool {
        self.loaded_from_disk
    }

    pub fn pinned_chat_ids(
        &self,
        settings: &Rc<garcon_stores::settings::ProjectSettings>,
    ) -> Rc<HashSet<String>> {
        let mut state = self.state.borrow_mut();
        let pins = &mut state.pins;
        let current = Rc::downgrade(settings);
        if !pins.settings.ptr_eq(&current) {
            pins.settings = current;
            pins.ids = Rc::new(settings.pinned_chat_ids.iter().cloned().collect());
        }
        pins.ids.clone()
    }

    pub fn snapshot(&self) -> Rc<ChatRegistrySnapshot> {
        self.state.borrow().snapshot.clone()
    }

    pub fn list_chat_ids(&self) -> Vec<ChatId> {
        self.state
            .borrow()
            .snapshot
            .sessions
            .keys()
            .cloned()
            .collect()
    }

    pub fn parent_revision(&self, chat: &str) -> Option<u64> {
        self.state
            .borrow()
            .snapshot
            .sessions
            .get(chat)
            .map(|entry| entry.parent_revision)
    }

    pub fn ownership_revision(&self) -> u64 {
        self.state.borrow().ownership_revision
    }

    pub fn chat_incarnation(&self, chat_id: &str) -> Option<ChatIncarnationToken> {
        self.state
            .borrow()
            .snapshot
            .sessions
            .get(chat_id)
            .map(|entry| ChatIncarnationToken(entry.incarnation.clone()))
    }

    pub fn chat_ownership(&self, chat_id: &str, executor_id: &str) -> Option<ChatOwnership> {
        let state = self.state.borrow();
        let (id, stored) = state.snapshot.sessions.get_key_value(chat_id)?;
        if state.unknown.contains(id)
            || stored
                .entry
                .executor_id
                .as_deref()
                .unwrap_or(LOCAL_EXECUTOR_ID)
                != executor_id
        {
            return None;
        }
        Some(ChatOwnership(stored.ownership.clone()))
    }

    pub(crate) fn record_allocation(&self, id: &ChatId) {
        let mut state = self.state.borrow_mut();
        if state.last_issued.as_ref().is_none_or(|last| id > last) {
            state.last_issued = Some(id.clone());
        }
    }

    pub fn id_in_use(&self, id: &str) -> bool {
        let state = self.state.borrow();
        self.has_entry(id)
            || state.pending_runs.contains(id)
            || state.pending_children.contains_key(id)
    }

    pub fn has_entry(&self, id: &str) -> bool {
        let state = self.state.borrow();
        state.snapshot.sessions.contains_key(id) || state.snapshot.workflow_runs.contains_key(id)
    }

    pub fn has_chat(&self, chat_id: &str) -> bool {
        self.state.borrow().snapshot.sessions.contains_key(chat_id)
    }

    pub fn get_chat(&self, chat_id: &str) -> Option<ChatRegistryEntry> {
        self.state
            .borrow()
            .snapshot
            .sessions
            .get(chat_id)
            .map(|stored| stored.entry.clone())
    }

    pub fn script_policy(&self, chat_id: &str) -> Option<ScriptChatAuthority> {
        let state = self.state.borrow();
        let (id, stored) = state.snapshot.sessions.get_key_value(chat_id)?;
        if state.unknown.contains(id) {
            return None;
        }
        let entry = &stored.entry;
        Some(ScriptChatAuthority {
            revision: stored.script_policy_generation,
            executor_id: entry
                .executor_id
                .as_deref()
                .unwrap_or(LOCAL_EXECUTOR_ID)
                .into(),
            agent_ownership_epoch: entry.agent_ownership_epoch.clone(),
            chat_script_permissions: entry.chat_script_permissions.clone(),
            launch_script_restriction: entry.script_permissions.clone(),
            script_permissions: entry
                .script_permissions
                .intersect(&entry.chat_script_permissions),
        })
    }

    pub fn lookup_native_session(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        executor_id: Option<&str>,
    ) -> NativeSessionLookupResult {
        let state = self.state.borrow();
        let mut entries = state.snapshot.sessions.iter().filter(|(_, stored)| {
            let entry = &stored.entry;
            entry.executor_id.as_deref().unwrap_or(LOCAL_EXECUTOR_ID)
                == executor_id.unwrap_or(LOCAL_EXECUTOR_ID)
                && entry.agent_session_id.as_deref() == Some(session_id)
                && agent_id.is_none_or(|agent| entry.agent_id == agent)
        });
        let Some((chat_id, _)) = entries.next() else {
            return NativeSessionLookupResult::NotFound;
        };
        if entries.next().is_some() {
            return NativeSessionLookupResult::Ambiguous;
        }
        NativeSessionLookupResult::Found {
            chat_id: chat_id.clone(),
        }
    }

    pub fn native_session_chats(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
    ) -> Vec<(ChatId, String)> {
        let state = self.state.borrow();
        let mut matches: Vec<_> = state
            .snapshot
            .sessions
            .iter()
            .filter(|(id, stored)| {
                let entry = &stored.entry;
                !state.unknown.contains(*id)
                    && entry.agent_session_id.as_deref() == Some(session_id)
                    && agent_id.is_none_or(|agent| entry.agent_id == agent)
            })
            .map(|(id, stored)| {
                (
                    id.clone(),
                    stored
                        .entry
                        .executor_id
                        .as_deref()
                        .unwrap_or(LOCAL_EXECUTOR_ID)
                        .to_owned(),
                )
            })
            .collect();
        matches.sort_by(|left, right| left.0.as_str().cmp(right.0.as_str()));
        matches
    }

    pub fn get_chat_by_agent_session_id(
        &self,
        session_id: Option<&str>,
        agent_id: Option<&str>,
        executor_id: Option<&str>,
    ) -> Option<(ChatId, ChatRegistryEntry)> {
        let session_id = session_id.filter(|id| !id.is_empty())?;
        let NativeSessionLookupResult::Found { chat_id } =
            self.lookup_native_session(session_id, agent_id, executor_id)
        else {
            return None;
        };
        let entry = self.get_chat(&chat_id)?;
        Some((chat_id, entry))
    }

    pub fn references_api_provider(&self, id: &str) -> bool {
        let state = self.state.borrow();
        state.durable_providers.contains(id)
            || state.uncertain_providers.contains(id)
            || state
                .snapshot
                .sessions
                .values()
                .any(|stored| stored.entry.api_provider_id.as_deref() == Some(id))
    }

    pub fn subscribe(&self, listener: RegistryListener) -> Subscription {
        self.listeners.subscribe(listener)
    }

    fn notify_while(
        &self,
        events: impl IntoIterator<Item = RegistryEvent>,
        current: impl Fn() -> bool,
    ) -> Option<RegistryError> {
        let mut first = None;
        for event in events {
            for listener in self.listeners.snapshot() {
                if !current() {
                    return first;
                }
                if let Err(error) = listener(&event) {
                    first.get_or_insert(RegistryError::Listener(error));
                }
            }
        }
        first
    }

    fn notify_live(&self, event: RegistryEvent, current: impl Fn() -> bool) {
        if let Some(error) = self.notify_while([event], current) {
            self.report_observer_error(error);
        }
    }

    fn report_observer_error(&self, error: RegistryError) {
        create_logger("chats:registry").warn(&format!("Registry notification failed: {error}"));
    }
}

fn provider_ids<'a>(entries: impl Iterator<Item = &'a Rc<StoredEntry>>) -> HashSet<String> {
    entries
        .filter_map(|stored| stored.entry.api_provider_id.as_deref())
        .map(str::to_owned)
        .collect()
}
