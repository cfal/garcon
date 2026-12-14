mod mutations;
#[cfg(test)]
mod shutdown_tests;

use garcon_base::reference_retention::{ReferenceLease, RetainReferences};
use garcon_stores::persistence::{DetachedWrites, Persistence};
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    error::Error,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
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
use indexmap::IndexMap;
use tokio::sync::Mutex;

use crate::{
    debounced_save::DebouncedSave,
    registry_contracts::{ChatRegistryEntry, ChatRegistrySnapshot},
    registry_entry_codec::{RegistryCodecError, parse_registry},
};

pub use mutations::{
    ChatMutationDurability, ChatRegistryPatch, ChatRegistryProjectPathUpdate, NewChatRegistryEntry,
    PhasedChatUpdate, ReconciledDurability, RegistryDurability, ResolvedChat,
};

type RegistryCallback = dyn Fn(&RegistryEvent) -> Result<(), Box<dyn Error>>;
type RemovalPreparation = Pin<Box<dyn Future<Output = Option<PreparedRemoval>>>>;
pub(crate) type RemovalPreparer = dyn Fn(ChatId) -> RemovalPreparation;

pub struct PreparedRemoval(Box<dyn FnOnce()>);

impl PreparedRemoval {
    pub fn new(removed: impl FnOnce() + 'static) -> Self {
        Self(Box::new(removed))
    }
}
pub(crate) type RegistryListener = Rc<RegistryCallback>;

pub struct ScriptChatAuthority {
    pub revision: u64,
    pub executor_id: String,
    pub agent_ownership_epoch: String,
    pub script_permissions: ScriptPermissions,
}

#[derive(Debug, Clone)]
pub struct ChatOwnership(Rc<()>);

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
    ChatRemoved(ChatId, ChatRemovalReason),
    ChatReadUpdated(ChatId, OptionalNullable<String>),
    ChatProjectPathUpdated(ChatProjectPathUpdatedPayload),
    ChatTagsUpdated(ChatId),
    ChatParentUpdated(ChatId),
    ChatScriptPermissionsUpdated(ChatId),
    ChatScriptAuthorityUpdated(ChatId),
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
    removal_preparer: OnceCell<Rc<RemovalPreparer>>,
    writes: DetachedWrites,
    save_timer: DebouncedSave,
}

struct State {
    snapshot: ChatRegistrySnapshot,
    revision: u64,
    ownership_revision: u64,
    chat_revisions: HashMap<ChatId, u64>,
    dirty: bool,
    unknown: HashSet<ChatId>,
    durable_providers: HashSet<String>,
    uncertain_providers: HashSet<String>,
    removed_executors: HashMap<String, (u64, ReferenceLease)>,
}

#[derive(Hash)]
struct IdLookup<'a>(&'a str);

impl indexmap::Equivalent<ChatId> for IdLookup<'_> {
    fn equivalent(&self, key: &ChatId) -> bool {
        self.0 == key.as_str()
    }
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
                (parse_registry(&value)?, true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (ChatRegistrySnapshot::empty(), false)
            }
            Err(error) => return Err(error.into()),
        };
        let durable_providers = provider_ids(&snapshot);
        Ok(Rc::new(Self {
            path,
            loaded_from_disk,
            options,
            write_lock: Mutex::new(()),
            persistence: Persistence::default(),
            listeners: ListenerSet::default(),
            removal_preparer: OnceCell::new(),
            writes: DetachedWrites::new(),
            save_timer: DebouncedSave::default(),
            state: RefCell::new(State {
                snapshot,
                revision: 0,
                ownership_revision: 0,
                chat_revisions: HashMap::new(),
                dirty: false,
                unknown: HashSet::new(),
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

    pub fn list_all_chats(&self) -> IndexMap<ChatId, ChatRegistryEntry> {
        self.state
            .borrow()
            .snapshot
            .sessions
            .iter()
            .map(|(id, stored)| (id.clone(), stored.entry.clone()))
            .collect()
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

    pub fn ownership_revision(&self) -> u64 {
        self.state.borrow().ownership_revision
    }

    pub fn chat_ownership(&self, chat_id: &str, executor_id: &str) -> Option<ChatOwnership> {
        let state = self.state.borrow();
        let (id, stored) = state.snapshot.sessions.get_key_value(&IdLookup(chat_id))?;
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

    pub fn has_chat(&self, chat_id: &str) -> bool {
        self.state
            .borrow()
            .snapshot
            .sessions
            .contains_key(&IdLookup(chat_id))
    }

    pub fn set_removal_preparer(&self, prepare: Rc<RemovalPreparer>) {
        assert!(
            self.removal_preparer.set(prepare).is_ok(),
            "chat removal preparer installed twice"
        );
    }

    pub fn get_chat(&self, chat_id: &str) -> Option<ChatRegistryEntry> {
        self.state
            .borrow()
            .snapshot
            .sessions
            .get(&IdLookup(chat_id))
            .map(|stored| stored.entry.clone())
    }

    pub fn script_policy(&self, chat_id: &str) -> Option<ScriptChatAuthority> {
        let state = self.state.borrow();
        let (id, stored) = state.snapshot.sessions.get_key_value(&IdLookup(chat_id))?;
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
            script_permissions: entry.script_permissions.clone(),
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

    fn emit(&self, event: RegistryEvent) -> Result<(), RegistryError> {
        let listeners = self.listeners.snapshot();
        for listener in listeners {
            listener(&event).map_err(RegistryError::Listener)?;
        }
        Ok(())
    }

    fn publish_project_path(&self, path: ChatProjectPathUpdatedPayload) {
        if let Err(error) = self.emit(RegistryEvent::ChatProjectPathUpdated(path)) {
            create_logger("chats:registry").warn(&format!(
                "Project-path update publication failed after persistence: {error}"
            ));
        }
    }
}

fn provider_ids(snapshot: &ChatRegistrySnapshot) -> HashSet<String> {
    snapshot
        .sessions
        .values()
        .filter_map(|stored| stored.entry.api_provider_id.as_deref())
        .map(str::to_owned)
        .collect()
}
