pub(crate) mod handoff;

use std::{future::Future, rc::Rc};

use garcon_base::reference_retention::{ReferenceLease, RetainReferences};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    api_providers::ApiProtocol,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    executors::{LOCAL_EXECUTOR_ID, is_executor_id},
    permission_review::PermissionConfirmation,
    preambles::{ChatPreambleSelection, PendingPreambleBoundary},
    script_permissions::ScriptPermissions,
    transcript_seed::NativeSeedReceipt,
    trimmed_string::NonEmptyTrimmedString,
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_interface::transcript::AgentNativeSessionRef;
use garcon_js::{OptionalNullable, trim};
use garcon_ledger::store::{LedgerKey, TranscriptLedgerStore};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{
    ChatRegistry, ChatRegistrySnapshot, ChatRemovalReason, RegistryError, RegistryEvent, State,
    provider_ids,
};
use crate::{
    ShutdownFlushPhase, ShutdownFlushProgress,
    debounced_save::DebouncedSave,
    registry_contracts::{
        CarryOverMigrationQuarantine, CarryOverSegmentRef, ChatIncarnation, ChatRegistryEntry,
        EntryField, StoredEntry,
    },
    registry_entry_codec::{assert_preamble_boundary_binding, assert_seed_receipt_binding},
};

#[derive(Debug, Clone)]
pub struct NewChatRegistryEntry {
    pub id: ChatId,
    pub entry: ChatRegistryEntry,
}

impl NewChatRegistryEntry {
    pub fn new(
        id: ChatId,
        agent_id: String,
        model: String,
        project_path: String,
        preamble_selection: ChatPreambleSelection,
    ) -> Self {
        Self {
            id,
            entry: ChatRegistryEntry {
                executor_id: OptionalNullable::ABSENT,
                agent_id,
                agent_session_id: None,
                native_session: None,
                agent_ownership_epoch: Uuid::new_v4().to_string(),
                agent_settings_by_id: IndexMap::new(),
                project_path,
                tags: Vec::new(),
                model,
                api_provider_id: None,
                model_endpoint_id: None,
                model_protocol: None,
                last_read_at: OptionalNullable::ABSENT,
                permission_mode: PermissionMode::Default,
                script_permissions: ScriptPermissions::default(),
                chat_script_permissions: ScriptPermissions::default(),
                thinking_mode: ThinkingMode::None,
                carry_over_segments: Vec::new(),
                native_seed_receipt: None,
                carry_over_migration_quarantine: None,
                pending_preamble_boundary: None,
                preamble_selection,
                parent_chat_id: None,
                script_launch: None,
                lineage: None,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedChat {
    pub id: ChatId,
    pub entry: ChatRegistryEntry,
}

#[derive(Debug, Clone)]
pub struct ChatRegistryProjectPathUpdate {
    pub path: ChatProjectPathUpdatedPayload,
    pub native_session: OptionalNullable<AgentNativeSessionRef>,
}

macro_rules! patch_fields {
    ($($field:ident: $ty:ty),+ $(,)?) => {
        #[derive(Debug, Clone, Default)]
        pub struct ChatRegistryPatch { $(pub $field: Option<$ty>,)+ }

        impl ChatRegistryPatch {
            fn is_empty(&self) -> bool {
                true $(&& self.$field.is_none())+
            }

            fn conflicts(&self, old: &ChatRegistryEntry, current: &ChatRegistryEntry) -> bool {
                false $(|| self.$field.is_some() && old.$field != current.$field)+
            }

            fn apply(&self, entry: &mut StoredEntry) {
                $(if let Some(value) = &self.$field { entry.entry.$field = value.clone(); })+
                if self.last_read_at.is_some() { entry.touch(EntryField::LastReadAt); }
            }
        }
    }
}

patch_fields! {
    agent_id: String,
    native_session: Option<AgentNativeSessionRef>,
    agent_ownership_epoch: String,
    agent_settings_by_id: IndexMap<String, AgentSettingsEnvelope>,
    tags: Vec<String>,
    agent_session_id: Option<String>,
    model: String,
    api_provider_id: Option<NonEmptyTrimmedString>,
    model_endpoint_id: Option<NonEmptyTrimmedString>,
    model_protocol: Option<ApiProtocol>,
    last_read_at: OptionalNullable<String>,
    permission_mode: PermissionMode,
    thinking_mode: ThinkingMode,
    carry_over_segments: Vec<CarryOverSegmentRef>,
    native_seed_receipt: Option<NativeSeedReceipt>,
    carry_over_migration_quarantine: Option<CarryOverMigrationQuarantine>,
    pending_preamble_boundary: Option<PendingPreambleBoundary>,
    preamble_selection: ChatPreambleSelection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatMutationDurability {
    Confirmed,
    Unknown,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryDurability {
    Durable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconciledDurability {
    Confirmed,
    Unavailable,
    StillUnknown,
}

#[derive(Debug, Clone)]
pub struct PhasedChatUpdate {
    pub entry: ResolvedChat,
    pub durability: RegistryDurability,
    pub changed: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("Project path worker replaced")]
pub struct ProjectWorkerReplaced;

#[derive(Clone)]
pub struct ProjectPathConfirmation {
    pub review: Option<PermissionConfirmation>,
    pub prepared: bool,
    pub ledger: Option<(std::rc::Weak<TranscriptLedgerStore>, LedgerKey)>,
    pub check_worker: PathPublication,
    pub publish: PathPublication,
}

pub type ProjectSettingsNotification = Rc<dyn Fn(&str) -> Result<(), Box<dyn std::error::Error>>>;

type PathPublication = Rc<dyn Fn(&ChatRegistryEntry) -> Result<(), Box<dyn std::error::Error>>>;

impl ProjectPathConfirmation {
    fn committed(
        &self,
        id: &str,
        entry: &ChatRegistryEntry,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let Some((store, key)) = &self.ledger else {
            return Ok(false);
        };
        let store = store.upgrade().ok_or("Project ledger unavailable")?;
        if store.capture_chat_key(id)? != *key {
            return Err("Project ledger replaced".into());
        }
        let Some(row) = store.current_session(id)? else {
            return Ok(entry.agent_session_id.is_none()
                && entry.native_session.is_none()
                && entry.native_seed_receipt.is_none());
        };
        Ok(
            matches!(row.data, garcon_ledger::contracts::LedgerRowData::Session { detail }
            if Some(&detail.agent_session_id) == entry.agent_session_id.as_ref()
                && detail.native_session == entry.native_session
                && detail.native_seed_receipt == entry.native_seed_receipt),
        )
    }

    fn publish_for_binding(
        &self,
        id: &str,
        entry: &ChatRegistryEntry,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pinned = self.prepared || self.ledger.is_some();
        if pinned {
            (self.check_worker)(entry)?;
        }
        if !self.committed(id, entry)? {
            (self.publish)(entry)?;
            if self.ledger.is_some() && !self.committed(id, entry)? {
                return Err("Project session publication unconfirmed".into());
            }
        }
        if pinned {
            (self.check_worker)(entry)?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProjectMoveRetry {
    Stale,
    Unconfirmed,
    CleanupUnknown,
    Published,
}

#[derive(Clone)]
pub struct ProjectMoveReceipt {
    source_native: Option<AgentNativeSessionRef>,
    notify_path: bool,
    notify_settings: Option<ProjectSettingsNotification>,
    published: Rc<std::cell::Cell<bool>>,
    owner: Rc<StoredEntry>,
    event: ChatProjectPathUpdatedPayload,
    confirmation: Option<ProjectPathConfirmation>,
}

impl ProjectMoveReceipt {
    fn matches(&self, current: &StoredEntry) -> bool {
        Rc::ptr_eq(&self.owner.incarnation, &current.incarnation)
            && Rc::ptr_eq(&self.owner.ownership, &current.ownership)
            && self.matches_entry(&current.entry)
    }

    fn matches_entry(&self, entry: &ChatRegistryEntry) -> bool {
        Self::same_session(&self.owner.entry, entry)
    }

    fn same_session(expected: &ChatRegistryEntry, entry: &ChatRegistryEntry) -> bool {
        expected.agent_ownership_epoch == entry.agent_ownership_epoch
            && expected.agent_id == entry.agent_id
            && expected.executor_id == entry.executor_id
            && expected.agent_session_id == entry.agent_session_id
            && expected.native_session == entry.native_session
            && expected.native_seed_receipt == entry.native_seed_receipt
            && expected.project_path == entry.project_path
    }
}

#[derive(Clone, Default)]
struct Update {
    path_confirmation: Option<ProjectPathConfirmation>,
    notify_settings: Option<ProjectSettingsNotification>,
    patch: ChatRegistryPatch,
    project_path: Option<String>,
    path_event: Option<ChatProjectPathUpdatedPayload>,
    executor_id: Option<OptionalNullable<String>>,
    parent: Option<Option<ChatId>>,
    revoke_script_launch: bool,
    chat_script_permissions: Option<ScriptPermissions>,
    expected_script_policy_revision: Option<u64>,
}

#[derive(Debug)]
pub enum WriteOutcome {
    Missing,
    Rejected(RegistryError),
    Installed {
        update: Box<PhasedChatUpdate>,
        sync_error: Option<RegistryError>,
        observer_error: Option<RegistryError>,
    },
    Replaced {
        written: Option<RegistryDurability>,
        installed: bool,
        error: Option<RegistryError>,
    },
}

impl WriteOutcome {
    fn result(self) -> Result<Option<ResolvedChat>, RegistryError> {
        match self {
            Self::Installed {
                update,
                sync_error,
                observer_error,
            } => match sync_error.or(observer_error) {
                Some(error) => Err(error),
                None => Ok(Some(update.entry)),
            },
            Self::Missing => Ok(None),
            Self::Rejected(error) => Err(error),
            Self::Replaced { error, .. } => Err(error.unwrap_or_else(stale_write)),
        }
    }
}

fn stale_write() -> RegistryError {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "Chat changed during the registry write",
        409,
        false,
    )
    .into()
}

#[derive(Clone, Copy)]
enum WriteMode {
    Ordinary,
    Phased,
}

struct WriteTarget {
    mode: WriteMode,
    id: ChatId,
    original: Rc<StoredEntry>,
    delegation: Option<DelegationWrite>,
}

impl WriteTarget {
    fn resolve(
        &self,
        snapshot: &ChatRegistrySnapshot,
        update: &Update,
        outcome: WriteOutcome,
    ) -> WriteOutcome {
        if let Err(error) = self.check(snapshot, update) {
            return match outcome {
                WriteOutcome::Installed { update, .. } => WriteOutcome::Replaced {
                    written: Some(update.durability),
                    installed: true,
                    error: Some(error),
                },
                WriteOutcome::Rejected(reason) => WriteOutcome::Replaced {
                    written: None,
                    installed: false,
                    error: Some(reason),
                },
                other => other,
            };
        }
        outcome
    }

    fn check(&self, snapshot: &ChatRegistrySnapshot, update: &Update) -> Result<(), RegistryError> {
        if let Some(binding) = &self.delegation {
            binding.check(snapshot, &self.id)?;
        }
        let current = snapshot.sessions.get(&self.id).ok_or_else(stale_write)?;
        if update.expected_script_policy_revision.is_some()
            && current.script_policy_generation != self.original.script_policy_generation
        {
            return Err(stale_write());
        }
        let old = &self.original.entry;
        let live = &current.entry;
        if !Rc::ptr_eq(&self.original.incarnation, &current.incarnation)
            || !Rc::ptr_eq(&self.original.ownership, &current.ownership)
            || old.agent_ownership_epoch != live.agent_ownership_epoch
            || (update.project_path.is_some() && old.project_path != live.project_path)
            || (matches!(self.mode, WriteMode::Ordinary)
                && (old.agent_id != live.agent_id
                    || old.native_session != live.native_session
                    || old.agent_session_id != live.agent_session_id
                    || old.project_path != live.project_path
                    || old.executor_id != live.executor_id
                    || old.permission_mode != live.permission_mode
                    || old.thinking_mode != live.thinking_mode
                    || old.agent_settings_by_id != live.agent_settings_by_id
                    || old.model != live.model
                    || old.api_provider_id != live.api_provider_id
                    || old.model_endpoint_id != live.model_endpoint_id
                    || old.model_protocol != live.model_protocol))
            || update.patch.conflicts(old, live)
        {
            return Err(stale_write());
        }
        Ok(())
    }
}

struct DelegationWrite {
    child: ChatIncarnation,
    parent_revision: u64,
    target: Option<(ChatId, ChatIncarnation)>,
}

impl DelegationWrite {
    fn capture(
        snapshot: &ChatRegistrySnapshot,
        entry: &StoredEntry,
        update: &Update,
    ) -> Result<Self, RegistryError> {
        let target = if let Some(Some(parent)) = &update.parent {
            match snapshot.sessions.get(parent) {
                Some(target) => Some((parent.clone(), target.incarnation.clone())),
                None if entry.entry.parent_chat_id.as_ref() == Some(parent) => None,
                None => return Err(parent_not_found()),
            }
        } else {
            None
        };
        Ok(Self {
            child: entry.incarnation.clone(),
            parent_revision: entry.parent_revision,
            target,
        })
    }

    fn check(&self, snapshot: &ChatRegistrySnapshot, id: &ChatId) -> Result<(), RegistryError> {
        if snapshot.sessions.get(id).is_none_or(|entry| {
            !Rc::ptr_eq(&self.child, &entry.incarnation)
                || entry.parent_revision != self.parent_revision
        }) || self.target.as_ref().is_some_and(|(parent, incarnation)| {
            snapshot
                .sessions
                .get(parent)
                .is_none_or(|entry| !Rc::ptr_eq(incarnation, &entry.incarnation))
        }) {
            return Err(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Delegation changed during the registry write",
                409,
                false,
            )
            .into());
        }
        Ok(())
    }
}

struct LiveUpdate {
    incarnation: ChatIncarnation,
    entry: ResolvedChat,
    events: Vec<RegistryEvent>,
}

impl Update {
    fn ownership(
        executor: Option<String>,
        project_path: String,
        patch: ChatRegistryPatch,
    ) -> Result<Self, RegistryError> {
        let executor = executor.unwrap_or_else(|| LOCAL_EXECUTOR_ID.into());
        if !is_executor_id(&Value::String(executor.clone())) || trim(&project_path).is_empty() {
            return Err(invalid("Invalid execution target"));
        }
        let executor_id = if executor == LOCAL_EXECUTOR_ID {
            OptionalNullable::ABSENT
        } else {
            OptionalNullable::some(executor)
        };
        Ok(Self {
            patch,
            executor_id: Some(executor_id),
            project_path: Some(project_path),
            ..Default::default()
        })
    }

    fn candidate(&self, current: &Rc<StoredEntry>) -> Rc<StoredEntry> {
        let mut candidate = current.clone();
        if !self.patch.is_empty()
            || self.project_path.is_some()
            || self.executor_id.is_some()
            || self.parent.is_some()
            || self.revoke_script_launch
            || self.chat_script_permissions.is_some()
        {
            self.apply(Rc::make_mut(&mut candidate));
        }
        candidate
    }

    fn apply(&self, entry: &mut StoredEntry) {
        let executor_changed = self.executor_id.as_ref().is_some_and(|executor| {
            executor.as_deref().unwrap_or(LOCAL_EXECUTOR_ID)
                != entry
                    .entry
                    .executor_id
                    .as_deref()
                    .unwrap_or(LOCAL_EXECUTOR_ID)
        });
        let chat_script_permissions_changed = self
            .chat_script_permissions
            .as_ref()
            .is_some_and(|permissions| *permissions != entry.entry.chat_script_permissions);
        if executor_changed {
            entry.ownership = Rc::new(());
        }
        entry.script_policy_generation += u64::from(
            chat_script_permissions_changed
                || self
                    .patch
                    .agent_ownership_epoch
                    .as_ref()
                    .is_some_and(|owner| *owner != entry.entry.agent_ownership_epoch)
                || executor_changed,
        );
        self.patch.apply(entry);
        if let Some(permissions) = &self.chat_script_permissions {
            entry.entry.chat_script_permissions = permissions.clone();
            entry.touch(EntryField::ChatScriptPermissions);
        }
        if let Some(path) = &self.project_path {
            entry.entry.project_path.clone_from(path);
        }
        if let Some(executor) = &self.executor_id {
            entry.entry.executor_id.clone_from(executor);
            entry.touch(EntryField::ExecutorId);
        }
        if self.revoke_script_launch {
            entry.entry.script_launch = None;
        }
        if let Some(parent) = &self.parent {
            entry.set_parent(parent.clone());
        }
    }

    fn events(
        &self,
        id: &ChatId,
        before: &ChatRegistryEntry,
        after: &ChatRegistryEntry,
    ) -> Vec<RegistryEvent> {
        let mut events = Vec::new();
        if let Some(last_read_at) = &self.patch.last_read_at {
            events.push(RegistryEvent::ChatReadUpdated(
                id.clone(),
                last_read_at.clone(),
            ));
        }
        if self.patch.tags.is_some() && before.tags != after.tags {
            events.push(RegistryEvent::ChatTagsUpdated(id.clone()));
        }
        if before.preamble_selection != after.preamble_selection {
            events.push(RegistryEvent::ChatPreambleSelectionUpdated(id.clone()));
        }
        if before.parent_chat_id != after.parent_chat_id {
            events.push(RegistryEvent::ChatParentUpdated(id.clone()));
        } else if before.script_launch.is_some() && after.script_launch.is_none() {
            events.push(RegistryEvent::ChatScriptLaunchRevoked(id.clone()));
        }
        if before.chat_script_permissions != after.chat_script_permissions {
            events.push(RegistryEvent::ChatScriptPermissionsUpdated(id.clone()));
        }
        if before.agent_ownership_epoch != after.agent_ownership_epoch
            || before.executor_id != after.executor_id
        {
            events.push(RegistryEvent::ChatScriptAuthorityUpdated(id.clone()));
        }
        events
    }
}

impl State {
    fn dirty(&mut self) -> u64 {
        self.revision += 1;
        self.dirty = true;
        self.revision
    }
}

fn invalid(message: impl Into<String>) -> RegistryError {
    RegistryError::Invalid(message.into())
}

fn check_binding(entry: &ChatRegistryEntry) -> Result<(), RegistryError> {
    assert_preamble_boundary_binding(
        &entry.agent_ownership_epoch,
        entry.pending_preamble_boundary.as_ref(),
        &entry.preamble_selection,
    )?;
    assert_seed_receipt_binding(
        entry.agent_session_id.as_deref(),
        entry.native_seed_receipt.as_ref(),
    )?;
    Ok(())
}

fn normalize_json<T, U>(
    value: &T,
    parse: impl FnOnce(&Value) -> Result<U, crate::registry_entry_codec::RegistryCodecError>,
) -> Result<U, RegistryError>
where
    T: Serialize + ?Sized,
{
    let input = serde_json::to_string(value)
        .and_then(|wire| garcon_js::json::from_str(&wire))
        .map_err(|error| invalid(error.to_string()))?;
    Ok(parse(&input)?)
}

impl ChatRegistryPatch {
    fn normalize_related(&mut self) -> Result<(), RegistryError> {
        use crate::registry_entry_codec::{
            normalize_migration_quarantine, normalize_native_seed_receipt,
            normalize_preamble_selection, parse_carry_over_segment_refs,
            parse_pending_preamble_boundary,
        };
        if let Some(value) = &self.carry_over_segments {
            self.carry_over_segments = Some(normalize_json(value, parse_carry_over_segment_refs)?);
        }
        if let Some(value) = &self.native_seed_receipt {
            self.native_seed_receipt = Some(normalize_json(value, |v| {
                normalize_native_seed_receipt(Some(v))
            })?);
        }
        if let Some(value) = &self.carry_over_migration_quarantine {
            self.carry_over_migration_quarantine = Some(normalize_json(value, |v| {
                normalize_migration_quarantine(Some(v))
            })?);
        }
        if let Some(value) = &self.pending_preamble_boundary {
            self.pending_preamble_boundary = Some(normalize_json(value, |v| {
                parse_pending_preamble_boundary(Some(v))
            })?);
        }
        if let Some(value) = &self.preamble_selection {
            self.preamble_selection = Some(normalize_json(value, |v| {
                normalize_preamble_selection(Some(v))
            })?);
        }
        Ok(())
    }
}

fn normalize_update(
    id: &ChatId,
    current: &ChatRegistryEntry,
    update: &mut Update,
) -> Result<(), RegistryError> {
    let future_agent = update
        .patch
        .agent_id
        .as_deref()
        .unwrap_or(&current.agent_id);
    if let Some(Some(native)) = &update.patch.native_session
        && native.owner_id != future_agent
    {
        return Err(invalid(format!("Native session owner mismatch for {id}")));
    }
    if let Some(settings) = &update.patch.agent_settings_by_id
        && settings.iter().any(|(id, setting)| {
            id.is_empty()
                || id != &setting.owner_id
                || !(1..=9_007_199_254_740_991).contains(&setting.schema_version)
                || !setting.values.is_object()
        })
    {
        return Err(invalid(format!("Invalid agent settings for {id}")));
    }
    update.patch.normalize_related()
}

fn retain<'a>(
    option: Option<&RetainReferences>,
    next: impl IntoIterator<Item = &'a str>,
    previous: impl IntoIterator<Item = &'a str>,
) -> Result<Option<ReferenceLease>, RegistryError> {
    option
        .map(|callback| {
            let next = next.into_iter().map(str::to_owned).collect::<Vec<_>>();
            let previous = previous.into_iter().map(str::to_owned).collect::<Vec<_>>();
            callback(&next, &previous).map_err(RegistryError::Reference)
        })
        .transpose()
}

struct PendingRun(Rc<ChatRegistry>, ChatId);

impl Drop for PendingRun {
    fn drop(&mut self) {
        self.0.state.borrow_mut().pending_runs.remove(&self.1);
    }
}

#[derive(Debug)]
pub struct WorkflowChildReservation {
    registry: std::rc::Weak<ChatRegistry>,
    id: ChatId,
    claimed: std::cell::Cell<bool>,
}

impl Drop for WorkflowChildReservation {
    fn drop(&mut self) {
        if !self.claimed.get()
            && let Some(registry) = self.registry.upgrade()
        {
            registry
                .state
                .borrow_mut()
                .pending_children
                .remove(&self.id);
        }
    }
}

impl ChatRegistry {
    pub fn reserve_workflow_run(
        self: &Rc<Self>,
        id: ChatId,
    ) -> Result<impl Drop + use<>, RegistryError> {
        self.persistence.check()?;
        if self.id_in_use(&id) {
            return Err(invalid("Workflow run ID already in use"));
        }
        self.state.borrow_mut().pending_runs.insert(id.clone());
        Ok(PendingRun(self.clone(), id))
    }

    pub async fn register_workflow_run(
        self: &Rc<Self>,
        id: ChatId,
        run: crate::registry_contracts::WorkflowRunEntry,
    ) -> Result<(), RegistryError> {
        self.persistence.check()?;
        {
            let mut state = self.state.borrow_mut();
            if state.snapshot.sessions.contains_key(&id)
                || state.pending_children.contains_key(&id)
                || run.definition_id.is_empty()
                || (!run.project_path.is_empty() && run.executor_id.is_empty())
            {
                return Err(invalid("Invalid workflow run identity"));
            }
            if let Some(existing) = state.snapshot.workflow_runs.get(&id) {
                if existing != &run {
                    return Err(invalid("Conflicting workflow run identity"));
                }
            } else {
                let snapshot = Rc::make_mut(&mut state.snapshot);
                snapshot.observe_run(&id);
                snapshot.workflow_runs.insert(id, run);
                state.dirty();
            }
        }
        self.flush().await
    }

    pub fn reserve_workflow_child(
        self: &Rc<Self>,
        id: ChatId,
        run: &str,
    ) -> Result<WorkflowChildReservation, RegistryError> {
        self.persistence.check()?;
        let mut state = self.state.borrow_mut();
        let Some((parent, _)) = state.snapshot.workflow_runs.get_key_value(run) else {
            return Err(invalid("Unknown workflow run"));
        };
        let parent = parent.clone();
        if state.snapshot.sessions.contains_key(&id)
            || state.snapshot.workflow_runs.contains_key(&id)
            || state.pending_runs.contains(&id)
            || state.pending_children.contains_key(&id)
        {
            return Err(invalid("Workflow child ID already in use"));
        }
        state.pending_children.insert(id.clone(), parent);
        Ok(WorkflowChildReservation {
            registry: Rc::downgrade(self),
            id,
            claimed: std::cell::Cell::new(false),
        })
    }

    pub async fn remove_workflow_run(self: &Rc<Self>, id: &ChatId) -> Result<(), RegistryError> {
        self.persistence.check()?;
        {
            let mut state = self.state.borrow_mut();
            if state.pending_children.values().any(|parent| parent == id) {
                return Err(invalid("Workflow has pending children"));
            }
            let snapshot = Rc::make_mut(&mut state.snapshot);
            if snapshot.workflow_runs.shift_remove(id).is_some() {
                snapshot.retire_run(id);
                snapshot.workflow_descendants.retain(|_, owner| owner != id);
                snapshot.workflow_parents.retain(|_, parent| parent != id);
                state.workflow_branches.remove(id);
                state.dirty();
            }
        }
        self.flush().await
    }

    pub fn workflow_owned_branch(&self, run: &str) -> Vec<ChatId> {
        self.state
            .borrow()
            .workflow_branches
            .get(run)
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    pub fn can_register_chat(
        self: &Rc<Self>,
        id: &ChatId,
        reservation: Option<&WorkflowChildReservation>,
    ) -> bool {
        let state = self.state.borrow();
        if self.has_entry(id) || state.pending_runs.contains(id) {
            return false;
        }
        let pending = state.pending_children.contains_key(id);
        match reservation {
            None => !pending,
            Some(child) => {
                pending
                    && child.id == *id
                    && !child.claimed.get()
                    && child.registry.ptr_eq(&Rc::downgrade(self))
            }
        }
    }

    pub fn add_chat(self: &Rc<Self>, new: NewChatRegistryEntry) -> Result<bool, RegistryError> {
        self.register_chat(new, None)
    }

    pub fn register_chat(
        self: &Rc<Self>,
        new: NewChatRegistryEntry,
        reservation: Option<&WorkflowChildReservation>,
    ) -> Result<bool, RegistryError> {
        self.insert_chat(new, reservation, None)
    }

    pub fn add_delegated_chat(
        self: &Rc<Self>,
        new: NewChatRegistryEntry,
    ) -> Result<bool, RegistryError> {
        let parent = new
            .entry
            .parent_chat_id
            .clone()
            .ok_or_else(parent_not_found)?;
        self.insert_chat(new, None, Some(parent))
    }

    fn insert_chat(
        self: &Rc<Self>,
        new: NewChatRegistryEntry,
        reservation: Option<&WorkflowChildReservation>,
        delegated_by: Option<ChatId>,
    ) -> Result<bool, RegistryError> {
        self.persistence.check()?;
        let NewChatRegistryEntry { id, mut entry } = new;
        if entry.agent_id.is_empty() {
            return Err(invalid("Agent not specified"));
        }
        let executor = entry.executor_id.as_deref();
        if executor.is_some_and(|text| !is_executor_id(&Value::String(text.into()))) {
            return Err(invalid("Invalid executor ID"));
        }
        if entry.model.is_empty() {
            return Err(invalid("Model not specified"));
        }
        if entry.project_path.is_empty() {
            return Err(invalid("Project path not specified"));
        }
        if !self.can_register_chat(&id, reservation) {
            return Err(invalid(format!("Chat with ID {id} already exists")));
        }
        if entry
            .native_session
            .as_ref()
            .is_some_and(|native| native.owner_id != entry.agent_id)
        {
            return Err(invalid(format!("Native session owner mismatch for {id}")));
        }
        use crate::registry_entry_codec::{
            normalize_migration_quarantine, normalize_native_seed_receipt,
            normalize_preamble_selection, parse_carry_over_segment_refs,
            parse_pending_preamble_boundary, require_chat_lineage,
        };
        entry.carry_over_segments =
            normalize_json(&entry.carry_over_segments, parse_carry_over_segment_refs)?;
        entry.native_seed_receipt = normalize_json(&entry.native_seed_receipt, |v| {
            normalize_native_seed_receipt(Some(v))
        })?;
        entry.carry_over_migration_quarantine =
            normalize_json(&entry.carry_over_migration_quarantine, |v| {
                normalize_migration_quarantine(Some(v))
            })?;
        entry.pending_preamble_boundary = normalize_json(&entry.pending_preamble_boundary, |v| {
            parse_pending_preamble_boundary(Some(v))
        })?;
        entry.preamble_selection = normalize_json(&entry.preamble_selection, |v| {
            normalize_preamble_selection(Some(v))
        })?;
        assert_preamble_boundary_binding(
            &entry.agent_ownership_epoch,
            entry.pending_preamble_boundary.as_ref(),
            &entry.preamble_selection,
        )?;
        if entry.parent_chat_id.as_ref() == Some(&id) {
            return Err(invalid(format!("Chat {id} cannot be its own parent")));
        }
        if entry.script_launch.as_ref().is_some_and(|launch| {
            !launch.matches_parent(entry.parent_chat_id.as_ref())
                || !self.has_chat(&launch.parent_chat_id)
        }) {
            return Err(invalid(format!("Invalid script launch binding for {id}")));
        }
        entry.lineage = normalize_json(&entry.lineage, |v| require_chat_lineage(Some(v), &id))?;
        assert_seed_receipt_binding(
            entry.agent_session_id.as_deref(),
            entry.native_seed_receipt.as_ref(),
        )?;
        let _executor = retain(
            self.options.retain_executor_references.as_ref(),
            entry.executor_id.as_deref(),
            [],
        )?;
        let _provider = retain(
            self.options.retain_provider_references.as_ref(),
            entry.api_provider_id.as_deref(),
            [],
        )?;
        if entry
            .executor_id
            .as_deref()
            .is_none_or(|executor| executor == LOCAL_EXECUTOR_ID)
        {
            entry.executor_id = OptionalNullable::ABSENT;
        }
        entry.last_read_at = OptionalNullable::ABSENT;
        if !self.can_register_chat(&id, reservation) {
            return Err(invalid(format!("Chat with ID {id} already exists")));
        }
        if let Some(child) = reservation {
            child.claimed.set(true);
        }
        let stored = Rc::new(StoredEntry::added(entry));
        {
            let mut state = self.state.borrow_mut();
            if let Some(parent) = &delegated_by
                && !state.snapshot.sessions.contains_key(parent)
            {
                return Err(parent_not_found());
            }
            let direct = state.pending_children.remove(&id);
            let within_issued_range = state.last_issued.as_ref().is_some_and(|last| &id <= last);
            let snapshot = Rc::make_mut(&mut state.snapshot);
            if within_issued_range && snapshot.highest_id.as_ref().is_none_or(|high| &id > high) {
                snapshot.highest_id = Some(id.clone());
                snapshot.allocation_high_water = Some(id.clone());
            }
            snapshot.sessions.insert(id.clone(), stored.clone());
            if let Some(run) = direct {
                snapshot.workflow_parents.insert(id.clone(), run);
            } else if let Some(run) = delegated_by
                .as_ref()
                .and_then(|parent| snapshot.workflow_owner(parent))
                .cloned()
            {
                snapshot.workflow_descendants.insert(id.clone(), run);
            }
            if let Some(owner) = snapshot.workflow_owner(&id).cloned() {
                state
                    .workflow_branches
                    .entry(owner)
                    .or_default()
                    .insert(id.clone());
            }
            state.dirty();
            state.ownership_revision += 1;
        }
        self.schedule_save();
        self.notify_live(RegistryEvent::ChatAdded(id.clone()), || {
            self.same_incarnation(&id, &stored.incarnation)
        });
        Ok(true)
    }

    fn same_incarnation(&self, chat_id: &ChatId, incarnation: &ChatIncarnation) -> bool {
        self.state
            .borrow()
            .snapshot
            .sessions
            .get(chat_id)
            .is_some_and(|stored| Rc::ptr_eq(&stored.incarnation, incarnation))
    }

    pub fn remove_chat(
        self: &Rc<Self>,
        chat_id: &str,
        reason: ChatRemovalReason,
    ) -> Result<bool, RegistryError> {
        self.persistence.check()?;
        let mut state = self.state.borrow_mut();
        if let Some(stored) = state.snapshot.sessions.get(chat_id) {
            stored.check_handoff_edit(None)?;
        }
        let Some((id, stored)) = Rc::make_mut(&mut state.snapshot)
            .sessions
            .shift_remove_entry(chat_id)
        else {
            return Ok(false);
        };
        let snapshot = Rc::make_mut(&mut state.snapshot);
        let owner = snapshot
            .workflow_parents
            .shift_remove(&id)
            .or_else(|| snapshot.workflow_descendants.shift_remove(&id));
        if let Some(owner) = owner
            && let Some(branch) = state.workflow_branches.get_mut(&owner)
        {
            branch.shift_remove(&id);
        }
        let mut detached = Vec::new();
        for (child_id, child) in &mut Rc::make_mut(&mut state.snapshot).sessions {
            if child.entry.parent_chat_id.as_ref() == Some(&id) {
                Rc::make_mut(child).set_parent(None);
                detached.push((child_id.clone(), child.clone()));
            }
        }
        state.unknown.remove(&id);
        state.pending_paths.remove(&id);
        state.ownership_revision += 1;
        let revision = state.dirty();
        if let Some(executor) = stored
            .entry
            .executor_id
            .as_deref()
            .filter(|executor| *executor != LOCAL_EXECUTOR_ID)
        {
            if let Some((held, _)) = state.removed_executors.get_mut(executor) {
                *held = revision;
            } else if let Some(lease) = retain(
                self.options.retain_executor_references.as_ref(),
                [],
                [executor],
            )? {
                state
                    .removed_executors
                    .insert(executor.into(), (revision, lease));
            }
        }
        drop(state);
        self.schedule_save();
        self.notify_live(RegistryEvent::ChatRemoved(id.clone(), reason), || {
            !self.has_chat(id.as_str())
        });
        for (child_id, child) in detached {
            self.notify_live(RegistryEvent::ChatParentUpdated(child_id.clone()), || {
                self.state
                    .borrow()
                    .snapshot
                    .sessions
                    .get(&child_id)
                    .is_some_and(|live| {
                        Rc::ptr_eq(&live.incarnation, &child.incarnation)
                            && live.parent_revision == child.parent_revision
                    })
            });
        }
        Ok(true)
    }

    fn schedule_save(self: &Rc<Self>) {
        if self.writes.is_closed() {
            return;
        }
        DebouncedSave::schedule(
            self,
            |registry| &registry.save_timer,
            &self.writes,
            self.options.save_delay,
            |registry| async move {
                if let Err(error) = registry.flush_scheduled().await {
                    use garcon_base::log::Logger;
                    garcon_base::log::create_logger("chats:registry")
                        .warn(&format!("sessions: failed to persist registry: {error}"));
                }
            },
        );
    }

    async fn confirm_saved_chat(self: &Rc<Self>, id: &ChatId, saved: &StoredEntry) {
        let ledger = self
            .state
            .borrow()
            .pending_paths
            .get(id)
            .filter(|pending| pending.matches(saved))
            .and_then(|pending| pending.confirmation.as_ref()?.ledger.clone());
        let _pin = if let Some((store, key)) = ledger {
            let Some(store) = store.upgrade() else {
                self.report_observer_error(RegistryError::Listener(
                    "Project ledger unavailable".into(),
                ));
                return;
            };
            match store.ensure_open_pinned(&key).await {
                Ok(pin) => Some(pin),
                Err(error) => {
                    self.report_observer_error(RegistryError::Listener(error.into()));
                    return;
                }
            }
        } else {
            None
        };
        let pending = self.state.borrow().pending_paths.get(id).cloned();
        let current = || {
            let state = self.state.borrow();
            state.unknown.contains(id)
                && state.snapshot.sessions.get(id).is_some_and(|live| {
                    Rc::ptr_eq(&live.incarnation, &saved.incarnation)
                        && Rc::ptr_eq(&live.ownership, &saved.ownership)
                        && live.entry == saved.entry
                        && pending.as_ref().is_none_or(|path| path.matches(live))
                })
        };
        if !current() {
            return;
        }
        let mut repair = None;
        if let Some(path) = &pending {
            if let Some(confirmation) = &path.confirmation
                && let Err(error) = confirmation.publish_for_binding(id, &saved.entry)
            {
                let replaced = error.is::<ProjectWorkerReplaced>();
                if !replaced {
                    self.report_observer_error(RegistryError::Listener(error));
                }
                if !confirmation.committed(id, &saved.entry).unwrap_or(false) {
                    if !replaced {
                        return;
                    }
                    if confirmation.ledger.is_some() {
                        let mut original = saved.clone();
                        original.entry.native_session = path.source_native.clone();
                        if !confirmation.committed(id, &original.entry).unwrap_or(false) {
                            return;
                        }
                        repair = Some(Rc::new(original));
                    }
                }
            }
            if !current() {
                return;
            }
        }
        let mut pending = pending;
        if let (Some(original), Some(path)) = (repair, &mut pending) {
            path.owner = original.clone();
            {
                let mut state = self.state.borrow_mut();
                Rc::make_mut(&mut state.snapshot)
                    .sessions
                    .insert(id.clone(), original);
                state.dirty();
            }
            self.schedule_save();
        }
        {
            let mut state = self.state.borrow_mut();
            state.unknown.remove(id);
            state.pending_paths.remove(id);
            state.ownership_revision += 1;
        }
        if let Some(path) = pending {
            let still_owned = || {
                let state = self.state.borrow();
                !state.unknown.contains(id)
                    && state
                        .snapshot
                        .sessions
                        .get(id)
                        .is_some_and(|live| path.matches(live))
            };
            path.published.set(true);
            if let Some(notify) = &path.notify_settings
                && let Err(error) = notify(id)
            {
                self.report_observer_error(RegistryError::Listener(error));
            }
            if path.notify_path
                && let Some(error) = self.notify_while(
                    [RegistryEvent::ChatProjectPathUpdated(path.event.clone())],
                    still_owned,
                )
            {
                self.report_observer_error(error);
            }
        }
        self.notify_live(RegistryEvent::ChatDurabilityConfirmed(id.clone()), || {
            let state = self.state.borrow();
            !state.unknown.contains(id)
                && state.snapshot.sessions.get(id).is_some_and(|live| {
                    Rc::ptr_eq(&live.incarnation, &saved.incarnation)
                        && Rc::ptr_eq(&live.ownership, &saved.ownership)
                        && live.entry.agent_ownership_epoch == saved.entry.agent_ownership_epoch
                })
        });
    }

    async fn write_snapshot(
        self: &Rc<Self>,
        snapshot: &ChatRegistrySnapshot,
        shutdown: Option<&ShutdownFlushProgress>,
        inherited_provider: Option<&str>,
    ) -> Result<(), RegistryError> {
        let mut displaced = Vec::new();
        let providers = provider_ids(snapshot.sessions.values().inspect(|stored| {
            if let Some(pending) = stored.displaced_handoff() {
                displaced.push(pending);
            }
        }));
        let inherited = {
            let state = self.state.borrow();
            let mut inherited = provider_ids(state.snapshot.sessions.values());
            inherited.extend(state.durable_providers.iter().cloned());
            inherited.extend(state.uncertain_providers.iter().cloned());
            inherited
        };
        let _lease = retain(
            self.options.retain_provider_references.as_ref(),
            providers.iter().map(String::as_str),
            inherited
                .iter()
                .map(String::as_str)
                .chain(inherited_provider),
        )?;
        let write = match shutdown {
            Some(progress) => {
                self.options
                    .writer
                    .write_final_snapshot(&self.path, snapshot, progress.enter_writer())
                    .await
            }
            None => self.options.writer.write(&self.path, snapshot).await,
        };
        if write.is_ok() || write.as_ref().is_err_and(|error| error.renamed) {
            for pending in displaced {
                pending.invalidate();
            }
        }
        match write {
            Ok(()) => {
                let unknown = {
                    let mut state = self.state.borrow_mut();
                    state.durable_providers = providers;
                    state.uncertain_providers.clear();
                    state.unknown.iter().cloned().collect::<Vec<_>>()
                };
                for id in unknown {
                    if let Some(saved) = snapshot.sessions.get(&id) {
                        self.confirm_saved_chat(&id, saved).await;
                    }
                }
                Ok(())
            }
            Err(error) => {
                if error.renamed {
                    self.state
                        .borrow_mut()
                        .uncertain_providers
                        .extend(providers.into_iter().chain(inherited));
                }
                Err(error.into())
            }
        }
    }

    pub async fn flush(self: &Rc<Self>) -> Result<(), RegistryError> {
        let owner = self.clone();
        self.writes
            .run_started(async move { owner.flush_ordered().await })
            .await
    }

    fn stop_save_scheduling(&self) {
        self.writes.close();
        self.save_timer.cancel();
    }

    pub async fn drain(&self) {
        self.stop_save_scheduling();
        self.writes.wait().await;
    }

    pub fn cancel_save_waits(&self) {
        self.persistence.seal();
    }

    pub fn flush_on_shutdown(
        self: &Rc<Self>,
        progress: Rc<ShutdownFlushProgress>,
    ) -> impl Future<Output = Result<(), RegistryError>> + use<> {
        self.stop_save_scheduling();
        if self.writes.is_empty() {
            self.cancel_save_waits();
        }
        let registry = self.clone();
        async move {
            progress.set_phase(ShutdownFlushPhase::DrainingWrites);
            registry.writes.wait().await;
            registry.cancel_save_waits();
            progress.set_phase(ShutdownFlushPhase::TakingWriteLock);
            let _lock = registry.write_lock.lock().await;
            progress.set_phase(ShutdownFlushPhase::WritingFinalSnapshot);
            registry.flush_current(Some(&progress)).await
        }
    }

    async fn flush_scheduled(self: &Rc<Self>) -> Result<(), RegistryError> {
        let _lock = self.persistence.lock(&self.write_lock).await?;
        if !self.state.borrow().dirty {
            return Ok(());
        }
        self.flush_current(None).await
    }

    async fn flush_ordered(self: &Rc<Self>) -> Result<(), RegistryError> {
        self.save_timer.cancel();
        let _lock = self.persistence.lock(&self.write_lock).await?;
        self.flush_current(None).await
    }

    async fn flush_current(
        self: &Rc<Self>,
        shutdown: Option<&ShutdownFlushProgress>,
    ) -> Result<(), RegistryError> {
        let (snapshot, revision) = {
            let state = self.state.borrow();
            (state.snapshot.clone(), state.revision)
        };
        self.write_snapshot(&snapshot, shutdown, None).await?;
        let mut state = self.state.borrow_mut();
        if state.revision == revision {
            state.dirty = false;
        }
        state
            .removed_executors
            .retain(|_, (removed, _)| *removed > revision);
        Ok(())
    }

    pub fn chat_mutation_durability(&self, id: &str) -> ChatMutationDurability {
        let state = self.state.borrow();
        let Some((id, _)) = state.snapshot.sessions.get_key_value(id) else {
            return ChatMutationDurability::Unavailable;
        };
        if state.unknown.contains(id) {
            ChatMutationDurability::Unknown
        } else {
            ChatMutationDurability::Confirmed
        }
    }

    pub async fn reconcile_unknown_durability(self: &Rc<Self>, id: &str) -> ReconciledDurability {
        match self.chat_mutation_durability(id) {
            ChatMutationDurability::Confirmed => ReconciledDurability::Confirmed,
            ChatMutationDurability::Unavailable => ReconciledDurability::Unavailable,
            ChatMutationDurability::Unknown => {
                let incarnation = self.chat_incarnation(id);
                let _ = self.flush().await;
                if self.chat_incarnation(id) != incarnation {
                    return ReconciledDurability::Unavailable;
                }
                match self.chat_mutation_durability(id) {
                    ChatMutationDurability::Confirmed => ReconciledDurability::Confirmed,
                    ChatMutationDurability::Unknown => ReconciledDurability::StillUnknown,
                    ChatMutationDurability::Unavailable => ReconciledDurability::Unavailable,
                }
            }
        }
    }

    fn update_live(
        &self,
        id: &str,
        mut update: Update,
    ) -> Result<Option<LiveUpdate>, RegistryError> {
        self.persistence.check()?;
        let current = self
            .state
            .borrow()
            .snapshot
            .sessions
            .get_key_value(id)
            .map(|(id, entry)| (id.clone(), entry.clone()));
        let Some((id, old)) = current else {
            return Ok(None);
        };
        normalize_update(&id, &old.entry, &mut update)?;
        let candidate = update.candidate(&old);
        old.check_live_handoff_edit(&candidate.entry)?;
        check_binding(&candidate.entry)?;
        let next_provider = candidate.entry.api_provider_id.as_deref();
        let current_provider = old
            .entry
            .api_provider_id
            .as_deref()
            .into_iter()
            .chain(update.executor_id.as_ref().and(next_provider));
        let _provider = retain(
            self.options.retain_provider_references.as_ref(),
            next_provider,
            current_provider,
        )?;
        let events = update.events(&id, &old.entry, &candidate.entry);
        let resolved = ResolvedChat {
            id: id.clone(),
            entry: candidate.entry.clone(),
        };
        let mut state = self.state.borrow_mut();
        if state
            .pending_paths
            .get(&id)
            .is_some_and(|pending| !pending.matches(&candidate))
        {
            state.pending_paths.remove(&id);
        }
        state.ownership_revision += u64::from(!Rc::ptr_eq(&old.ownership, &candidate.ownership));
        Rc::make_mut(&mut state.snapshot)
            .sessions
            .insert(id, candidate.clone());
        state.dirty();
        Ok(Some(LiveUpdate {
            incarnation: candidate.incarnation.clone(),
            entry: resolved,
            events,
        }))
    }

    pub fn update_chat(
        self: &Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        let Some(LiveUpdate {
            incarnation,
            entry,
            events,
        }) = self.update_live(
            id,
            Update {
                patch,
                ..Default::default()
            },
        )?
        else {
            return Ok(None);
        };
        self.schedule_save();
        for event in events {
            self.notify_live(event.clone(), || {
                self.state
                    .borrow()
                    .snapshot
                    .sessions
                    .get(&entry.id)
                    .is_some_and(|live| {
                        Rc::ptr_eq(&live.incarnation, &incarnation)
                            && match &event {
                                RegistryEvent::ChatReadUpdated(_, value) => {
                                    live.entry.last_read_at == *value
                                }
                                RegistryEvent::ChatTagsUpdated(_) => {
                                    live.entry.tags == entry.entry.tags
                                }
                                RegistryEvent::ChatPreambleSelectionUpdated(_) => {
                                    live.entry.preamble_selection == entry.entry.preamble_selection
                                }
                                RegistryEvent::ChatScriptAuthorityUpdated(_) => {
                                    live.entry.agent_ownership_epoch
                                        == entry.entry.agent_ownership_epoch
                                }
                                _ => true,
                            }
                    })
            });
        }
        Ok(Some(entry))
    }

    pub async fn update_chat_flushed(
        self: &Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        self.update_chat_outcome(id, patch).await.result()
    }

    pub async fn update_chat_outcome(
        self: &Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
    ) -> WriteOutcome {
        self.update_flushed_outcome(
            id,
            Update {
                patch,
                ..Default::default()
            },
        )
        .await
    }

    async fn update_flushed_outcome(self: &Rc<Self>, id: &str, update: Update) -> WriteOutcome {
        self.track_write(id, update, None, WriteMode::Ordinary)
            .await
    }

    pub async fn install_agent_ownership(
        self: &Rc<Self>,
        id: &str,
        executor: Option<String>,
        project_path: String,
        patch: ChatRegistryPatch,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        self.update_flushed_outcome(id, Update::ownership(executor, project_path, patch)?)
            .await
            .result()
    }

    pub async fn set_chat_script_permissions(
        self: &Rc<Self>,
        chat_id: &str,
        expected_revision: u64,
        chat_script_permissions: ScriptPermissions,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.set_chat_script_permissions_with_authority(
            chat_id,
            expected_revision,
            chat_script_permissions,
            None,
        )
        .await
    }

    pub async fn set_chat_script_permissions_with_authority(
        self: &Rc<Self>,
        chat_id: &str,
        expected_revision: u64,
        chat_script_permissions: ScriptPermissions,
        authority: Option<AssertAuthority>,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.track_phased_update(
            chat_id,
            Update {
                chat_script_permissions: Some(chat_script_permissions),
                expected_script_policy_revision: Some(expected_revision),
                ..Default::default()
            },
            authority,
        )
        .await
    }

    pub async fn update_project_path(
        self: &Rc<Self>,
        id: &str,
        update: ChatRegistryProjectPathUpdate,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        self.update_project_path_and_permission(id, update, None)
            .await
    }

    pub async fn update_project_path_and_permission(
        self: &Rc<Self>,
        id: &str,
        update: ChatRegistryProjectPathUpdate,
        permission_mode: Option<PermissionMode>,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        self.update_project_path_outcome(id, update, permission_mode)
            .await
            .result()
    }

    pub fn publish_project_session(
        &self,
        owner: &super::ChatOwnership,
        updated: &ResolvedChat,
        expected: &ProjectPathConfirmation,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let id = &updated.id;
        let Some(receipt) = self.pending_project_move(id) else {
            let current = || {
                let state = self.state.borrow();
                !state.unknown.contains(id)
                    && state.snapshot.sessions.get(id).is_some_and(|live| {
                        Rc::ptr_eq(&owner.0, &live.ownership)
                            && ProjectMoveReceipt::same_session(&updated.entry, &live.entry)
                    })
            };
            if current() && expected.committed(id, &updated.entry)? {
                (expected.check_worker)(&updated.entry)?;
                if current() {
                    return Ok(());
                }
            }
            return Err("Project move replaced".into());
        };
        if receipt.notify_path
            || !Rc::ptr_eq(&owner.0, &receipt.owner.ownership)
            || !receipt.matches_entry(&updated.entry)
            || !self
                .state
                .borrow()
                .snapshot
                .sessions
                .get(id)
                .is_some_and(|live| receipt.matches(live))
        {
            return Err("Project session replaced".into());
        }
        let confirmation = receipt
            .confirmation
            .as_ref()
            .ok_or("Project confirmation missing")?;
        let result = confirmation.publish_for_binding(id, &updated.entry);
        let committed =
            result.is_ok() || confirmation.committed(id, &updated.entry).unwrap_or(false);
        let mut state = self.state.borrow_mut();
        if !state
            .pending_paths
            .get(id)
            .is_some_and(|active| Rc::ptr_eq(&active.published, &receipt.published))
            || !state
                .snapshot
                .sessions
                .get(id)
                .is_some_and(|live| receipt.matches(live))
        {
            return Err("Project session replaced during publication".into());
        }
        if committed {
            receipt.published.set(true);
            state.pending_paths.remove(id);
            state.unknown.remove(id);
        } else {
            let current = state.snapshot.sessions[id].clone();
            let mut pending = receipt;
            pending.notify_settings = None;
            pending.owner = current;
            Rc::make_mut(&mut pending.owner).ownership = Rc::new(());
            Rc::make_mut(&mut state.snapshot)
                .sessions
                .insert(id.clone(), pending.owner.clone());
            state.pending_paths.insert(id.clone(), pending);
        }
        state.ownership_revision += 1;
        result
    }

    pub fn pending_project_move(&self, id: &str) -> Option<ProjectMoveReceipt> {
        self.state.borrow().pending_paths.get(id).cloned()
    }

    pub async fn reconcile_project_move(
        self: &Rc<Self>,
        id: &str,
        previous: &str,
        next: &str,
        review: Option<&PermissionConfirmation>,
    ) -> Option<ProjectMoveRetry> {
        let pending = self.pending_project_move(id)?;
        Some(
            self.reconcile_project_receipt(id, pending, previous, next, review)
                .await,
        )
    }

    pub async fn reconcile_project_receipt(
        self: &Rc<Self>,
        id: &str,
        pending: ProjectMoveReceipt,
        previous: &str,
        next: &str,
        review: Option<&PermissionConfirmation>,
    ) -> ProjectMoveRetry {
        let current = || {
            let state = self.state.borrow();
            state.snapshot.sessions.get(id).is_some_and(|entry| {
                let target = &pending.owner.entry;
                pending.matches(entry)
                    && entry.entry.permission_mode == target.permission_mode
                    && entry.entry.model == target.model
                    && entry.entry.api_provider_id == target.api_provider_id
                    && entry.entry.model_endpoint_id == target.model_endpoint_id
                    && entry.entry.model_protocol == target.model_protocol
            }) && if let Some(active) = state.pending_paths.get(id) {
                Rc::ptr_eq(&active.published, &pending.published)
            } else {
                pending.published.get() && !state.unknown.contains(id)
            }
        };
        if pending.event.previous_project_path != previous
            || pending.event.project_path != next
            || pending
                .confirmation
                .as_ref()
                .and_then(|c| c.review.as_ref())
                != review
            || !current()
        {
            return ProjectMoveRetry::Stale;
        }
        if !matches!(
            self.reconcile_unknown_durability(id).await,
            ReconciledDurability::Confirmed
        ) || !pending.published.get()
            || !current()
        {
            ProjectMoveRetry::Unconfirmed
        } else if pending.confirmation.as_ref().is_some_and(|c| c.prepared) {
            ProjectMoveRetry::CleanupUnknown
        } else if pending.confirmation.as_ref().is_some_and(|confirmation| {
            confirmation.ledger.is_some()
                && (confirmation.check_worker)(&pending.owner.entry).is_err()
        }) {
            ProjectMoveRetry::Unconfirmed
        } else {
            ProjectMoveRetry::Published
        }
    }

    pub async fn update_project_path_outcome(
        self: &Rc<Self>,
        id: &str,
        update: ChatRegistryProjectPathUpdate,
        permission_mode: Option<PermissionMode>,
    ) -> WriteOutcome {
        self.update_project_path_with_confirmation(id, update, permission_mode, None)
            .await
    }

    pub async fn update_project_path_with_confirmation(
        self: &Rc<Self>,
        id: &str,
        update: ChatRegistryProjectPathUpdate,
        permission_mode: Option<PermissionMode>,
        path_confirmation: Option<ProjectPathConfirmation>,
    ) -> WriteOutcome {
        self.update_project_path_with_notifications(
            id,
            update,
            permission_mode,
            path_confirmation,
            None,
        )
        .await
    }

    pub async fn update_project_path_with_notifications(
        self: &Rc<Self>,
        id: &str,
        update: ChatRegistryProjectPathUpdate,
        permission_mode: Option<PermissionMode>,
        path_confirmation: Option<ProjectPathConfirmation>,
        notify_settings: Option<ProjectSettingsNotification>,
    ) -> WriteOutcome {
        if !self.has_chat(id) {
            return WriteOutcome::Missing;
        }
        if update.path.chat_id != id {
            return WriteOutcome::Rejected(invalid(format!(
                "Project path update identity mismatch: {id}"
            )));
        }
        let patch = ChatRegistryPatch {
            permission_mode,
            native_session: (!update.native_session.is_absent())
                .then(|| update.native_session.as_option().cloned()),
            ..Default::default()
        };
        self.update_flushed_outcome(
            id,
            Update {
                patch,
                project_path: Some(update.path.project_path.clone()),
                path_event: Some(update.path),
                path_confirmation,
                notify_settings,
                ..Default::default()
            },
        )
        .await
    }

    pub async fn update_chat_phased(
        self: &Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.update_chat_phased_with_authority(id, patch, None)
            .await
    }

    pub(crate) async fn update_chat_phased_with_authority(
        self: &Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
        authority: Option<AssertAuthority>,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.track_phased_update(
            id,
            Update {
                patch,
                ..Default::default()
            },
            authority,
        )
        .await
    }

    pub async fn update_observed_project_path(
        self: &Rc<Self>,
        id: &str,
        update: ChatProjectPathUpdatedPayload,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        if update.chat_id != id {
            return Err(invalid(format!(
                "Project path update identity mismatch: {id}"
            )));
        }
        self.update_phased(
            id,
            Update {
                project_path: Some(update.project_path.clone()),
                path_event: Some(update),
                ..Default::default()
            },
        )
        .await
    }

    pub async fn set_delegation_parent_phased(
        self: &Rc<Self>,
        id: &str,
        parent: Option<ChatId>,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.set_delegation_parent_with_authority(id, parent, None)
            .await
    }

    pub async fn revoke_script_launch(
        self: &Rc<Self>,
        id: &ChatId,
        authority: AssertAuthority,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.track_phased_update(
            id,
            Update {
                revoke_script_launch: true,
                ..Default::default()
            },
            Some(authority),
        )
        .await
    }

    pub(crate) async fn set_delegation_parent_with_authority(
        self: &Rc<Self>,
        id: &str,
        parent: Option<ChatId>,
        authority: Option<AssertAuthority>,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        ChatId::parse_str(id).map_err(crate::registry_entry_codec::RegistryCodecError::from)?;
        let update = Update {
            parent: Some(parent),
            ..Default::default()
        };
        self.track_phased_update(id, update, authority).await
    }

    async fn update_phased(
        self: &Rc<Self>,
        id: &str,
        update: Update,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.track_phased_update(id, update, None).await
    }

    async fn track_phased_update(
        self: &Rc<Self>,
        id: &str,
        update: Update,
        authority: Option<AssertAuthority>,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        match self
            .track_write(id, update, authority, WriteMode::Phased)
            .await
        {
            WriteOutcome::Missing => Ok(None),
            WriteOutcome::Rejected(error) => Err(error),
            WriteOutcome::Replaced { error, .. } => Err(error.unwrap_or_else(stale_write)),
            WriteOutcome::Installed {
                update,
                observer_error,
                ..
            } => {
                if let Some(error) = observer_error {
                    return Err(error);
                }
                Ok(Some(*update))
            }
        }
    }

    fn capture_target(
        &self,
        id: &str,
        update: &Update,
        mode: WriteMode,
    ) -> Result<Option<WriteTarget>, RegistryError> {
        let state = self.state.borrow();
        let Some((id, entry)) = state.snapshot.sessions.get_key_value(id) else {
            return Ok(None);
        };
        if update
            .expected_script_policy_revision
            .is_some_and(|expected| entry.script_policy_generation != expected)
        {
            return Err(stale_write());
        }
        if entry.incarnation.borrow().strong_count() != 0 {
            let candidate = update.candidate(entry);
            mode.check(entry, &candidate.entry)?;
        }
        let delegation = if update.parent.is_some() || update.revoke_script_launch {
            Some(DelegationWrite::capture(&state.snapshot, entry, update)?)
        } else {
            None
        };
        Ok(Some(WriteTarget {
            mode,
            id: id.clone(),
            original: entry.clone(),
            delegation,
        }))
    }

    async fn track_write(
        self: &Rc<Self>,
        id: &str,
        mut update: Update,
        authority: Option<AssertAuthority>,
        mode: WriteMode,
    ) -> WriteOutcome {
        let mut target = match self.capture_target(id, &update, mode) {
            Ok(Some(target)) => target,
            Ok(None) => return WriteOutcome::Missing,
            Err(error) => return WriteOutcome::Rejected(error),
        };
        let owner = self.clone();
        let result = self
            .writes
            .run_started(async move {
                let outcome = match owner
                    .write_ordered(&mut target, &mut update, authority)
                    .await
                {
                    Ok(outcome) => outcome,
                    Err(error) => WriteOutcome::Rejected(error),
                };
                let outcome = target.resolve(&owner.state.borrow().snapshot, &update, outcome);
                Ok::<_, RegistryError>((outcome, target, update))
            })
            .await;
        let (outcome, target, update) = match result {
            Ok(result) => result,
            Err(error) => {
                return WriteOutcome::Replaced {
                    written: None,
                    installed: false,
                    error: Some(error),
                };
            }
        };
        target.resolve(&self.state.borrow().snapshot, &update, outcome)
    }

    async fn write_ordered(
        self: &Rc<Self>,
        target: &mut WriteTarget,
        update: &mut Update,
        authority: Option<AssertAuthority>,
    ) -> Result<WriteOutcome, RegistryError> {
        let mode = target.mode;
        let lock = self.persistence.lock(&self.write_lock).await?;
        target.check(&self.state.borrow().snapshot, update)?;
        if let Some(check) = authority {
            check()?;
        }
        let id = &target.id;
        let (candidate_snapshot, base, changed) = {
            let state = self.state.borrow();
            target.check(&state.snapshot, update)?;
            let existing = &state.snapshot.sessions[id];
            if state.unknown.contains(id) {
                return Err(RegistryError::DurabilityUnknown(id.clone()));
            }
            if let Some(parent) = &update.parent {
                validate_parent(&state, id, &existing.entry, parent.as_ref())?;
            }
            normalize_update(id, &existing.entry, update)?;
            let candidate = update.candidate(existing);
            mode.check(existing, &candidate.entry)?;
            check_binding(&candidate.entry)?;
            let changed = candidate.entry != existing.entry;
            let snapshot = if changed || state.dirty || matches!(mode, WriteMode::Ordinary) {
                let mut snapshot = state.snapshot.clone();
                if changed || !existing.same_order(&candidate) {
                    Rc::make_mut(&mut snapshot)
                        .sessions
                        .insert(id.clone(), candidate);
                }
                Some(snapshot)
            } else {
                None
            };
            (snapshot, state.revision, changed)
        };
        let sync_error = if let Some(snapshot) = candidate_snapshot {
            let inherited = update
                .executor_id
                .as_ref()
                .and(snapshot.sessions[id].entry.api_provider_id.as_deref());
            match self.write_snapshot(&snapshot, None, inherited).await {
                Ok(()) => None,
                Err(error) if matches!(&error, RegistryError::Write(failure) if failure.renamed) => {
                    Some(error)
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let durability = if sync_error.is_some() {
            RegistryDurability::Unknown
        } else {
            RegistryDurability::Durable
        };
        let source_native = update
            .path_event
            .as_ref()
            .and_then(|_| target.original.entry.native_session.clone());
        let installed = self.install_write(target, update, mode, durability, base, changed);
        drop(lock);
        if installed.is_ok() && durability == RegistryDurability::Unknown {
            self.schedule_save();
        }
        let (result, mut events) = match installed {
            Ok(result) => result,
            Err(error) => {
                self.state.borrow_mut().dirty = true;
                self.schedule_save();
                return Ok(WriteOutcome::Replaced {
                    written: Some(durability),
                    installed: false,
                    error: Some(error),
                });
            }
        };
        if let Some(path) = update.path_event.take() {
            let delayed = durability == RegistryDurability::Unknown;
            let publish_session = update
                .path_confirmation
                .as_ref()
                .is_some_and(|c| c.ledger.is_some());
            if matches!(mode, WriteMode::Ordinary) && (delayed || publish_session) {
                let mut state = self.state.borrow_mut();
                if state.unknown.insert(target.id.clone()) {
                    state.ownership_revision += 1;
                }
                state.pending_paths.insert(
                    target.id.clone(),
                    ProjectMoveReceipt {
                        source_native,
                        notify_path: delayed,
                        notify_settings: update.notify_settings.take(),
                        published: Rc::default(),
                        owner: target.original.clone(),
                        event: path.clone(),
                        confirmation: update.path_confirmation.take(),
                    },
                );
            }
            if !delayed {
                events.push(RegistryEvent::ChatProjectPathUpdated(path));
            }
        }
        let observer_error = self.notify_while(events, || {
            target.check(&self.state.borrow().snapshot, update).is_ok()
        });
        Ok(WriteOutcome::Installed {
            update: Box::new(result),
            sync_error,
            observer_error,
        })
    }

    fn install_write(
        &self,
        target: &mut WriteTarget,
        update: &Update,
        mode: WriteMode,
        durability: RegistryDurability,
        base: u64,
        changed: bool,
    ) -> Result<(PhasedChatUpdate, Vec<RegistryEvent>), RegistryError> {
        let mut state = self.state.borrow_mut();
        target.check(&state.snapshot, update)?;
        let id = &target.id;
        let current = state.snapshot.sessions[id].clone();
        if let Some(parent) = &update.parent {
            validate_parent(&state, id, &current.entry, parent.as_ref())?;
        }
        let mut candidate = update.candidate(&current);
        mode.check(&current, &candidate.entry)?;
        check_binding(&candidate.entry)?;
        let result = PhasedChatUpdate {
            entry: ResolvedChat {
                id: id.clone(),
                entry: candidate.entry.clone(),
            },
            durability,
            changed,
        };
        let retained = matches!(mode, WriteMode::Phased) && update.project_path.is_none();
        let events = if (durability == RegistryDurability::Durable || retained)
            && (changed || matches!(mode, WriteMode::Ordinary))
        {
            update.events(id, &current.entry, &candidate.entry)
        } else {
            Vec::new()
        };
        if durability == RegistryDurability::Unknown {
            if matches!(mode, WriteMode::Phased) && !retained {
                candidate = current.clone();
            }
            Rc::make_mut(&mut candidate).ownership = Rc::new(());
            state.unknown.insert(id.clone());
            state.dirty = true;
        }
        state.ownership_revision += u64::from(!Rc::ptr_eq(
            &target.original.ownership,
            &candidate.ownership,
        ));
        if let Some(binding) = &mut target.delegation {
            binding.parent_revision = candidate.parent_revision;
        }
        if changed || durability == RegistryDurability::Unknown || !current.same_order(&candidate) {
            target.original = candidate.clone();
            Rc::make_mut(&mut state.snapshot)
                .sessions
                .insert(id.clone(), candidate);
        } else {
            target.original = current;
        }
        let covered = state.revision == base;
        if changed {
            state.dirty();
        }
        if covered && durability == RegistryDurability::Durable {
            self.save_timer.cancel();
            state.dirty = false;
            state
                .removed_executors
                .retain(|_, (removed, _)| *removed > base);
        }
        Ok((result, events))
    }
}

impl WriteMode {
    fn check(self, current: &StoredEntry, next: &ChatRegistryEntry) -> Result<(), RegistryError> {
        match self {
            Self::Ordinary => current.check_live_handoff_edit(next),
            Self::Phased => current.check_handoff_edit(Some(next)),
        }
    }
}

fn parent_not_found() -> RegistryError {
    DomainError::new(
        ErrorCode::PARENT_CHAT_NOT_FOUND,
        "Parent chat not found",
        404,
        false,
    )
    .into()
}

fn validate_parent(
    state: &State,
    id: &ChatId,
    entry: &ChatRegistryEntry,
    parent: Option<&ChatId>,
) -> Result<(), RegistryError> {
    if entry.parent_chat_id.as_ref() == parent {
        return Ok(());
    }
    let Some(parent) = parent else { return Ok(()) };
    let sessions = &state.snapshot.sessions;
    if !sessions.contains_key(parent) {
        return Err(parent_not_found());
    }
    let mut visited = std::collections::HashSet::from([id]);
    let mut next = Some(parent);
    while let Some(ancestor) = next {
        if !visited.insert(ancestor) {
            return Err(DomainError::new(
                ErrorCode::CHAT_PARENT_CYCLE,
                "The parent relationship would contain a cycle",
                409,
                false,
            )
            .into());
        }
        next = sessions
            .get(ancestor)
            .and_then(|chat| chat.entry.parent_chat_id.as_ref());
    }
    Ok(())
}
