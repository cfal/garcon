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
    preambles::{ChatPreambleSelection, PendingPreambleBoundary},
    script_permissions::ScriptPermissions,
    transcript_seed::NativeSeedReceipt,
    trimmed_string::NonEmptyTrimmedString,
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_interface::transcript::AgentNativeSessionRef;
use garcon_js::{OptionalNullable, trim};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{
    ChatRegistry, ChatRegistrySnapshot, ChatRemovalReason, PreparedRemoval, RegistryError,
    RegistryEvent, State, provider_ids,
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

#[derive(Clone, Default)]
struct Update {
    patch: ChatRegistryPatch,
    project_path: Option<String>,
    executor_id: Option<OptionalNullable<String>>,
    parent: Option<Option<ChatId>>,
    revoke_script_launch: bool,
    script_policy: Option<ScriptPolicyUpdate>,
}

#[derive(Clone)]
struct ScriptPolicyUpdate {
    expected_revision: u64,
    permissions: ScriptPermissions,
}

enum PhasedTarget {
    Lookup(String),
    Delegation(ChatId, DelegationWrite),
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
    entry: ResolvedChat,
    previous: StoredEntry,
    revision: u64,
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

    fn apply(&self, entry: &mut StoredEntry) {
        let executor_changed = self.executor_id.as_ref().is_some_and(|executor| {
            executor.as_deref().unwrap_or(LOCAL_EXECUTOR_ID)
                != entry
                    .entry
                    .executor_id
                    .as_deref()
                    .unwrap_or(LOCAL_EXECUTOR_ID)
        });
        if executor_changed {
            entry.ownership = Rc::new(());
        }
        entry.script_policy_generation += u64::from(
            self.patch
                .agent_ownership_epoch
                .as_ref()
                .is_some_and(|owner| *owner != entry.entry.agent_ownership_epoch)
                || self
                    .executor_id
                    .as_ref()
                    .is_some_and(|executor| *executor != entry.entry.executor_id)
                || self
                    .script_policy
                    .as_ref()
                    .is_some_and(|policy| policy.permissions != entry.entry.script_permissions),
        );
        self.patch.apply(entry);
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
        if let Some(policy) = &self.script_policy {
            entry
                .entry
                .script_permissions
                .clone_from(&policy.permissions);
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
        if before.script_permissions != after.script_permissions {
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

    fn changed(&mut self, id: ChatId) -> u64 {
        let revision = self.dirty();
        self.chat_revisions.insert(id, revision);
        revision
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

impl ChatRegistry {
    pub fn add_chat(self: &Rc<Self>, new: NewChatRegistryEntry) -> Result<bool, RegistryError> {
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
        if self.has_chat(&id) {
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
        {
            let mut state = self.state.borrow_mut();
            Rc::make_mut(&mut state.snapshot)
                .sessions
                .insert(id.clone(), StoredEntry::added(entry));
            state.changed(id.clone());
            state.ownership_revision += 1;
        }
        self.emit(RegistryEvent::ChatAdded(id))?;
        self.schedule_save();
        Ok(true)
    }

    pub fn remove_chat(
        self: &Rc<Self>,
        chat_id: &str,
        reason: ChatRemovalReason,
    ) -> Result<bool, RegistryError> {
        self.remove_chat_with(chat_id, reason, None)
    }

    pub async fn remove_chat_prepared(
        self: &Rc<Self>,
        chat_id: &str,
        reason: ChatRemovalReason,
    ) -> Result<bool, RegistryError> {
        let Some(prepare) = self.removal_preparer.get() else {
            return self.remove_chat(chat_id, reason);
        };
        self.persistence.check()?;
        let (id, incarnation) = {
            let state = self.state.borrow();
            let Some((id, stored)) = state.snapshot.sessions.get_key_value(chat_id) else {
                return Ok(false);
            };
            stored.check_handoff_edit(None)?;
            (id.clone(), stored.incarnation.clone())
        };
        let prepared = prepare(id.clone()).await;
        if !self.is_removal_target(&id, &incarnation) {
            return Ok(false);
        }
        self.remove_chat_with(&id, reason, prepared)
    }

    fn is_removal_target(&self, chat_id: &ChatId, incarnation: &ChatIncarnation) -> bool {
        self.state
            .borrow()
            .snapshot
            .sessions
            .get(chat_id)
            .is_some_and(|stored| Rc::ptr_eq(&stored.incarnation, incarnation))
    }

    fn remove_chat_with(
        self: &Rc<Self>,
        chat_id: &str,
        reason: ChatRemovalReason,
        prepared: Option<PreparedRemoval>,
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
        let mut detached = Vec::new();
        for (child_id, child) in &mut Rc::make_mut(&mut state.snapshot).sessions {
            if child.entry.parent_chat_id.as_ref() == Some(&id) {
                child.set_parent(None);
                detached.push(child_id.clone());
            }
        }
        state.chat_revisions.remove(&id);
        state.ownership_revision += 1;
        let revision = state.dirty();
        for child in &detached {
            state.chat_revisions.insert(child.clone(), revision);
        }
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
        if let Some(prepared) = prepared {
            (prepared.0)();
        }
        self.schedule_save();
        self.emit(RegistryEvent::ChatRemoved(id, reason))?;
        for child in detached {
            self.emit(RegistryEvent::ChatParentUpdated(child))?;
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
                if let Err(error) = registry.flush_ordered().await {
                    use garcon_base::log::Logger;
                    garcon_base::log::create_logger("chats:registry")
                        .warn(&format!("sessions: failed to persist registry: {error}"));
                }
            },
        );
    }

    async fn write_snapshot(
        &self,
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
                let mut state = self.state.borrow_mut();
                state.durable_providers = providers;
                state.uncertain_providers.clear();
                if !state.unknown.is_empty() {
                    state.unknown.clear();
                    state.ownership_revision += 1;
                }
                Ok(())
            }
            Err(error) => {
                if error.renamed {
                    self.state
                        .borrow_mut()
                        .uncertain_providers
                        .extend(providers);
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

    async fn flush_ordered(&self) -> Result<(), RegistryError> {
        self.save_timer.cancel();
        let _lock = self.persistence.lock(&self.write_lock).await?;
        self.flush_current(None).await
    }

    async fn flush_current(
        &self,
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
                if self.flush().await.is_ok()
                    && self.chat_mutation_durability(id) != ChatMutationDurability::Unknown
                {
                    ReconciledDurability::Confirmed
                } else {
                    ReconciledDurability::StillUnknown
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
        let mut candidate = old.clone();
        update.apply(&mut candidate);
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
        state.ownership_revision += u64::from(!Rc::ptr_eq(&old.ownership, &candidate.ownership));
        Rc::make_mut(&mut state.snapshot)
            .sessions
            .insert(id.clone(), candidate);
        let revision = state.changed(id);
        Ok(Some(LiveUpdate {
            entry: resolved,
            previous: old,
            revision,
            events,
        }))
    }

    pub fn update_chat(
        self: &Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        let Some(LiveUpdate { entry, events, .. }) = self.update_live(
            id,
            Update {
                patch,
                ..Default::default()
            },
        )?
        else {
            return Ok(None);
        };
        for event in events {
            self.emit(event)?;
        }
        self.schedule_save();
        Ok(Some(entry))
    }

    pub async fn update_chat_flushed(
        self: &Rc<Self>,
        id: &str,
        patch: ChatRegistryPatch,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        self.update_flushed(
            id,
            Update {
                patch,
                ..Default::default()
            },
        )
        .await
    }

    async fn update_flushed(
        self: &Rc<Self>,
        id: &str,
        update: Update,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        let Some(LiveUpdate {
            entry,
            previous,
            revision,
            events,
        }) = self.update_live(id, update)?
        else {
            return Ok(None);
        };
        let owner = self.clone();
        self.writes
            .run_started(async move {
                owner
                    .finish_live_write(entry, previous, revision, events)
                    .await
            })
            .await
    }

    async fn finish_live_write(
        self: &Rc<Self>,
        entry: ResolvedChat,
        mut previous: StoredEntry,
        revision: u64,
        events: Vec<RegistryEvent>,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        self.save_timer.cancel();
        let (lock, flushed) = match self.persistence.lock(&self.write_lock).await {
            Ok(lock) => (Some(lock), self.flush_current(None).await),
            Err(error) => (None, Err(error.into())),
        };
        if let Err(error) = flushed {
            let mut state = self.state.borrow_mut();
            if state.chat_revisions.get(&entry.id) == Some(&revision)
                && let Some(current) = state.snapshot.sessions.get(&entry.id)
                && current.check_handoff_edit(Some(&previous.entry)).is_ok()
            {
                if !Rc::ptr_eq(&current.ownership, &previous.ownership) {
                    previous.ownership = Rc::new(());
                    state.ownership_revision += 1;
                }
                Rc::make_mut(&mut state.snapshot)
                    .sessions
                    .insert(entry.id.clone(), previous);
                state.changed(entry.id.clone());
                drop(state);
                self.schedule_save();
            }
            return Err(error);
        }
        drop(lock);
        for event in events {
            self.emit(event)?;
        }
        Ok(Some(entry))
    }

    pub async fn install_agent_ownership(
        self: &Rc<Self>,
        id: &str,
        executor: Option<String>,
        project_path: String,
        patch: ChatRegistryPatch,
    ) -> Result<Option<ResolvedChat>, RegistryError> {
        self.update_flushed(id, Update::ownership(executor, project_path, patch)?)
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
        if !self.has_chat(id) {
            return Ok(None);
        }
        if update.path.chat_id != id {
            return Err(invalid(format!(
                "Project path update identity mismatch: {id}"
            )));
        }
        let patch = ChatRegistryPatch {
            permission_mode,
            native_session: (!update.native_session.is_absent())
                .then(|| update.native_session.as_option().cloned()),
            ..Default::default()
        };
        let result = self
            .update_flushed(
                id,
                Update {
                    patch,
                    project_path: Some(update.path.project_path.clone()),
                    ..Default::default()
                },
            )
            .await?;
        self.publish_project_path(update.path);
        Ok(result)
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

    pub async fn set_script_permissions(
        self: &Rc<Self>,
        id: &str,
        expected_revision: u64,
        permissions: ScriptPermissions,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        self.update_phased(
            id,
            Update {
                script_policy: Some(ScriptPolicyUpdate {
                    expected_revision,
                    permissions,
                }),
                ..Default::default()
            },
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
        let result = self
            .update_phased(
                id,
                Update {
                    project_path: Some(update.project_path.clone()),
                    ..Default::default()
                },
            )
            .await?;
        if result
            .as_ref()
            .is_some_and(|result| result.durability == RegistryDurability::Durable)
        {
            self.publish_project_path(update);
        }
        Ok(result)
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
        if let Some(entry) = self.state.borrow().snapshot.sessions.get(id)
            && entry.incarnation.borrow().strong_count() != 0
        {
            let mut candidate = entry.clone();
            update.apply(&mut candidate);
            entry.check_handoff_edit(Some(&candidate.entry))?;
        }
        let target = if update.parent.is_some() || update.revoke_script_launch {
            let state = self.state.borrow();
            let Some((child, entry)) = state.snapshot.sessions.get_key_value(id) else {
                return Ok(None);
            };
            PhasedTarget::Delegation(
                child.clone(),
                DelegationWrite::capture(&state.snapshot, entry, &update)?,
            )
        } else {
            PhasedTarget::Lookup(id.to_owned())
        };
        let owner = self.clone();
        self.writes
            .run_started(async move { owner.write_phased(target, update, authority).await })
            .await
    }

    async fn write_phased(
        &self,
        target: PhasedTarget,
        update: Update,
        authority: Option<AssertAuthority>,
    ) -> Result<Option<PhasedChatUpdate>, RegistryError> {
        let _lock = self.persistence.lock(&self.write_lock).await?;
        if let Some(check) = authority {
            check()?;
        }
        let written = self.write_phased_locked(target, update).await;
        let Some((result, events)) = written? else {
            return Ok(None);
        };
        drop(_lock);
        for event in events {
            self.emit(event)?;
        }
        Ok(Some(result))
    }

    async fn write_phased_locked(
        &self,
        target: PhasedTarget,
        mut update: Update,
    ) -> Result<Option<(PhasedChatUpdate, Vec<RegistryEvent>)>, RegistryError> {
        let (id, candidate, candidate_snapshot, base, changed) = {
            let state = self.state.borrow();
            let id = match &target {
                PhasedTarget::Lookup(id) => id.as_str(),
                PhasedTarget::Delegation(child, binding) => {
                    binding.check(&state.snapshot, child)?;
                    child.as_str()
                }
            };
            let Some((id, existing)) = state.snapshot.sessions.get_key_value(id) else {
                return Ok(None);
            };
            if state.unknown.contains(id) {
                return Err(RegistryError::DurabilityUnknown(id.clone()));
            }
            if let Some(policy) = &update.script_policy
                && existing.script_policy_generation != policy.expected_revision
            {
                return Err(DomainError::new(
                    ErrorCode::SCRIPT_POLICY_CHANGED,
                    "Chat script policy changed",
                    409,
                    false,
                )
                .into());
            }
            if let Some(parent) = &update.parent {
                validate_parent(&state, id, &existing.entry, parent.as_ref())?;
            }
            normalize_update(id, &existing.entry, &mut update)?;
            let mut candidate = existing.clone();
            update.apply(&mut candidate);
            existing.check_handoff_edit(Some(&candidate.entry))?;
            check_binding(&candidate.entry)?;
            let changed = candidate.entry != existing.entry;
            let entry = ResolvedChat {
                id: id.clone(),
                entry: candidate.entry.clone(),
            };
            if !changed && !state.dirty {
                return Ok(Some((
                    PhasedChatUpdate {
                        entry,
                        durability: RegistryDurability::Durable,
                        changed,
                    },
                    Vec::new(),
                )));
            }
            let mut snapshot = (*state.snapshot).clone();
            snapshot.sessions.insert(id.clone(), candidate);
            (id.clone(), entry, snapshot, state.revision, changed)
        };
        let durability = match self.write_snapshot(&candidate_snapshot, None, None).await {
            Ok(()) => RegistryDurability::Durable,
            Err(RegistryError::Write(error)) if error.renamed => {
                let mut state = self.state.borrow_mut();
                if state.unknown.insert(id.clone()) {
                    if let Some(current) = Rc::make_mut(&mut state.snapshot).sessions.get_mut(&id) {
                        current.ownership = Rc::new(());
                    }
                    state.ownership_revision += 1;
                }
                RegistryDurability::Unknown
            }
            Err(error) => return Err(error),
        };
        let events = {
            let mut state = self.state.borrow_mut();
            if let PhasedTarget::Delegation(child, binding) = &target {
                binding.check(&state.snapshot, child)?;
            }
            let Some(current) = Rc::make_mut(&mut state.snapshot).sessions.get_mut(&id) else {
                return Ok(None);
            };
            if (update.project_path.is_some() || update.script_policy.is_some())
                && durability == RegistryDurability::Unknown
            {
                return Ok(Some((
                    PhasedChatUpdate {
                        entry: candidate,
                        durability,
                        changed,
                    },
                    Vec::new(),
                )));
            }
            let previous_ownership = current.ownership.clone();
            let events = if changed {
                let previous = current.entry.clone();
                update.apply(current);
                check_binding(&current.entry)?;
                update.events(&id, &previous, &current.entry)
            } else {
                Vec::new()
            };
            state.ownership_revision +=
                u64::from(!Rc::ptr_eq(&previous_ownership, &current.ownership));
            let revision = if changed {
                state.changed(id)
            } else {
                state.revision
            };
            if durability == RegistryDurability::Durable && revision == base + u64::from(changed) {
                state.dirty = false;
            }
            events
        };
        Ok(Some((
            PhasedChatUpdate {
                entry: candidate,
                durability,
                changed,
            },
            events,
        )))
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
