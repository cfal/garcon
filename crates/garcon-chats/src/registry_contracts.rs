use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    api_providers::ApiProtocol,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_parentage::ChatLineage,
    executors::ExecutorId,
    preambles::{ChatPreambleSelection, PendingPreambleBoundary},
    script_permissions::ScriptPermissions,
    transcript_seed::NativeSeedReceipt,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::transcript::AgentNativeSessionRef;
use garcon_js::OptionalNullable;
use indexmap::IndexMap;
use serde::{Serialize, Serializer, ser::SerializeMap};

pub(crate) const CHAT_REGISTRY_VERSION: u64 = 6;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CarryOverMigrationQuarantine {
    pub artifact_id: String,
    pub error_code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CarryOverHandoffTarget {
    pub agent_id: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CarryOverSegmentRef {
    pub id: String,
    pub agent_id: String,
    pub model: String,
    pub captured_at: String,
    pub stored_message_count: u64,
    pub visible_message_count: u64,
    pub trailing_handoff: Option<CarryOverHandoffTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptLaunch {
    pub parent_chat_id: ChatId,
    pub reference: Option<String>,
    pub turn_id: String,
}

impl ScriptLaunch {
    pub(crate) fn matches_parent(&self, parent: Option<&ChatId>) -> bool {
        Some(&self.parent_chat_id) == parent
            && !self.turn_id.trim().is_empty()
            && self
                .reference
                .as_deref()
                .is_none_or(garcon_contract::garcon_agent_request::is_agent_reference)
    }
}

macro_rules! entry_fields {
    ($($variant:ident => $field:ident: $ty:ty = $wire:literal),+ $(,)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub struct ChatRegistryEntry {
            $(pub $field: $ty,)+
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum EntryField { $($variant,)+ }

        impl EntryField {
            fn write<M: SerializeMap>(self, map: &mut M, entry: &ChatRegistryEntry) -> Result<(), M::Error> {
                match self { $(Self::$variant => map.serialize_entry($wire, &entry.$field),)+ }
            }
        }
    };
}

entry_fields! {
    ExecutorId => executor_id: OptionalNullable<ExecutorId> = "executorId",
    AgentId => agent_id: String = "agentId",
    AgentSessionId => agent_session_id: Option<String> = "agentSessionId",
    NativeSession => native_session: Option<AgentNativeSessionRef> = "nativeSession",
    AgentOwnershipEpoch => agent_ownership_epoch: String = "agentOwnershipEpoch",
    AgentSettingsById => agent_settings_by_id: IndexMap<String, AgentSettingsEnvelope> = "agentSettingsById",
    ProjectPath => project_path: String = "projectPath",
    Tags => tags: Vec<String> = "tags",
    Model => model: String = "model",
    ApiProviderId => api_provider_id: Option<NonEmptyTrimmedString> = "apiProviderId",
    ModelEndpointId => model_endpoint_id: Option<NonEmptyTrimmedString> = "modelEndpointId",
    ModelProtocol => model_protocol: Option<ApiProtocol> = "modelProtocol",
    LastReadAt => last_read_at: OptionalNullable<String> = "lastReadAt",
    PermissionMode => permission_mode: PermissionMode = "permissionMode",
    LaunchScriptRestriction => script_permissions: ScriptPermissions = "launchScriptRestriction",
    ChatScriptPermissions => chat_script_permissions: ScriptPermissions = "chatScriptPermissions",
    ThinkingMode => thinking_mode: ThinkingMode = "thinkingMode",
    CarryOverSegments => carry_over_segments: Vec<CarryOverSegmentRef> = "carryOverSegments",
    NativeSeedReceipt => native_seed_receipt: Option<NativeSeedReceipt> = "nativeSeedReceipt",
    CarryOverMigrationQuarantine => carry_over_migration_quarantine: Option<CarryOverMigrationQuarantine> = "carryOverMigrationQuarantine",
    PendingPreambleBoundary => pending_preamble_boundary: Option<PendingPreambleBoundary> = "pendingPreambleBoundary",
    PreambleSelection => preamble_selection: ChatPreambleSelection = "preambleSelection",
    Launch => script_launch: Option<ScriptLaunch> = "scriptLaunch",
    ParentChatId => parent_chat_id: Option<ChatId> = "parentChatId",
    Lineage => lineage: Option<ChatLineage> = "lineage",
}

const LOADED_ORDER: &[EntryField] = {
    use EntryField::*;
    &[
        ExecutorId,
        AgentId,
        AgentSessionId,
        NativeSession,
        AgentOwnershipEpoch,
        AgentSettingsById,
        ProjectPath,
        Tags,
        Model,
        ApiProviderId,
        ModelEndpointId,
        ModelProtocol,
        LastReadAt,
        PermissionMode,
        LaunchScriptRestriction,
        ChatScriptPermissions,
        ThinkingMode,
        CarryOverSegments,
        NativeSeedReceipt,
        CarryOverMigrationQuarantine,
        PendingPreambleBoundary,
        PreambleSelection,
        Launch,
        ParentChatId,
        Lineage,
    ]
};

const ADDED_ORDER: &[EntryField] = {
    use EntryField::*;
    &[
        ExecutorId,
        AgentId,
        NativeSession,
        AgentOwnershipEpoch,
        AgentSettingsById,
        ProjectPath,
        Tags,
        AgentSessionId,
        Model,
        ApiProviderId,
        ModelEndpointId,
        ModelProtocol,
        PermissionMode,
        LaunchScriptRestriction,
        ChatScriptPermissions,
        ThinkingMode,
        CarryOverSegments,
        NativeSeedReceipt,
        CarryOverMigrationQuarantine,
        PendingPreambleBoundary,
        PreambleSelection,
        Launch,
        ParentChatId,
        Lineage,
    ]
};

pub(crate) type ChatIncarnation = Rc<RefCell<Weak<crate::store::PendingHandoff>>>;

#[derive(Debug, Clone)]
pub(crate) struct StoredEntry {
    pub(crate) entry: ChatRegistryEntry,
    pub(crate) incarnation: ChatIncarnation,
    pub(crate) ownership: Rc<()>,
    pub(crate) parent_revision: u64,
    pub(crate) script_policy_generation: u64,
    order: Vec<EntryField>,
}

impl StoredEntry {
    pub(crate) fn same_order(&self, other: &Self) -> bool {
        self.order == other.order
            && self
                .entry
                .agent_settings_by_id
                .keys()
                .eq(other.entry.agent_settings_by_id.keys())
    }

    pub(crate) fn loaded(entry: ChatRegistryEntry) -> Self {
        Self::with_order(entry, LOADED_ORDER)
    }

    pub(crate) fn added(entry: ChatRegistryEntry) -> Self {
        Self::with_order(entry, ADDED_ORDER)
    }

    fn with_order(entry: ChatRegistryEntry, order: &[EntryField]) -> Self {
        let mut order = order.to_vec();
        if entry.executor_id.is_absent() {
            order.retain(|key| *key != EntryField::ExecutorId);
        }
        Self {
            entry,
            order,
            incarnation: ChatIncarnation::default(),
            ownership: Rc::new(()),
            parent_revision: 0,
            script_policy_generation: 0,
        }
    }

    pub(crate) fn set_parent(&mut self, parent: Option<ChatId>) {
        if self.entry.parent_chat_id != parent {
            self.entry.parent_chat_id = parent;
            self.entry.script_launch = None;
            self.parent_revision += 1;
        }
    }

    pub(crate) fn touch(&mut self, field: EntryField) {
        if !self.order.contains(&field) {
            self.order.push(field);
        }
    }
}

impl Serialize for StoredEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for &field in &self.order {
            if (field == EntryField::Launch && self.entry.script_launch.is_none())
                || (field == EntryField::ExecutorId && self.entry.executor_id.is_absent())
                || (field == EntryField::LastReadAt && self.entry.last_read_at.is_absent())
                || (field == EntryField::LaunchScriptRestriction
                    && self.entry.script_permissions == ScriptPermissions::EXECUTOR)
                || (field == EntryField::ChatScriptPermissions
                    && self.entry.chat_script_permissions == ScriptPermissions::EXECUTOR)
            {
                continue;
            }
            field.write(&mut map, &self.entry)?;
        }
        map.end()
    }
}

impl Serialize for ChatRegistryEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for &field in LOADED_ORDER {
            if (field == EntryField::Launch && self.script_launch.is_none())
                || (field == EntryField::ExecutorId && self.executor_id.is_absent())
                || (field == EntryField::LastReadAt && self.last_read_at.is_absent())
                || (field == EntryField::LaunchScriptRestriction
                    && self.script_permissions == ScriptPermissions::EXECUTOR)
                || (field == EntryField::ChatScriptPermissions
                    && self.chat_script_permissions == ScriptPermissions::EXECUTOR)
            {
                continue;
            }
            field.write(&mut map, self)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_chat_id: Option<ChatId>,
    pub project_path: String,
    pub executor_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WorkflowChildBinding {
    executor_id: String,
    project_path: String,
    epoch: String,
}

impl WorkflowChildBinding {
    pub(crate) fn capture(entry: &ChatRegistryEntry) -> Self {
        Self {
            executor_id: garcon_contract::executors::effective_executor_id(
                entry.executor_id.as_deref(),
            ),
            project_path: entry.project_path.clone(),
            epoch: entry.agent_ownership_epoch.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatRegistrySnapshot {
    pub version: u64,
    #[serde(rename = "workflowRuns", skip_serializing_if = "IndexMap::is_empty")]
    pub workflow_runs: IndexMap<ChatId, WorkflowRunEntry>,
    #[serde(rename = "workflowParents", skip_serializing_if = "IndexMap::is_empty")]
    pub workflow_parents: IndexMap<ChatId, ChatId>,
    #[serde(
        rename = "workflowChildBindings",
        skip_serializing_if = "IndexMap::is_empty"
    )]
    pub(crate) workflow_child_bindings: IndexMap<ChatId, WorkflowChildBinding>,
    #[serde(
        rename = "workflowDescendants",
        skip_serializing_if = "IndexMap::is_empty"
    )]
    pub(crate) workflow_descendants: IndexMap<ChatId, ChatId>,
    #[serde(
        rename = "allocationHighWater",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) allocation_high_water: Option<ChatId>,
    #[serde(skip)]
    pub(crate) highest_id: Option<ChatId>,
    #[serde(serialize_with = "serialize_sessions")]
    pub(crate) sessions: IndexMap<ChatId, Rc<StoredEntry>>,
}

fn serialize_sessions<S: Serializer>(
    sessions: &IndexMap<ChatId, Rc<StoredEntry>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(sessions.iter().map(|(id, stored)| (id, stored.as_ref())))
}

impl ChatRegistrySnapshot {
    pub(crate) fn observe_run(&mut self, id: &ChatId) {
        if self.highest_id.as_ref().is_none_or(|highest| id >= highest) {
            self.highest_id = Some(id.clone());
            self.allocation_high_water = None;
        }
    }

    pub(crate) fn retire_run(&mut self, id: &ChatId) {
        if self.highest_id.as_ref() == Some(id) {
            self.allocation_high_water = Some(id.clone());
        }
    }

    pub fn workflow_child(
        &self,
        run: &str,
        id: &ChatId,
    ) -> Result<&ChatRegistryEntry, &'static str> {
        let missing = "The chat is not a direct child of this workflow run.";
        if self.workflow_parents.get(id).map(ChatId::as_str) != Some(run) {
            return Err(missing);
        }
        let binding = self.workflow_child_bindings.get(id).ok_or(missing)?;
        let entry = &self.sessions.get(id).ok_or(missing)?.entry;
        if binding.epoch != entry.agent_ownership_epoch {
            return Err("The workflow chat was handed to another agent.");
        }
        if binding.project_path != entry.project_path
            || binding.executor_id
                != garcon_contract::executors::effective_executor_id(entry.executor_id.as_deref())
        {
            return Err("The workflow chat changed project or executor.");
        }
        Ok(entry)
    }

    pub fn can_start_workflow(&self, id: &ChatId) -> bool {
        self.sessions.contains_key(id) && !self.any_ancestor(id, |_, owner| owner.is_some())
    }

    pub(crate) fn any_ancestor<'a>(
        &'a self,
        id: &'a ChatId,
        matches: impl Fn(&ChatId, Option<&ChatId>) -> bool,
    ) -> bool {
        let mut next = Some(id);
        let mut seen = std::collections::HashSet::new();
        while let Some(chat) = next {
            if !seen.insert(chat) || matches(chat, self.workflow_owner(chat)) {
                return true;
            }
            next = self
                .sessions
                .get(chat)
                .and_then(|entry| entry.entry.parent_chat_id.as_ref())
                .or_else(|| {
                    self.workflow_parents
                        .get(chat)
                        .and_then(|id| self.workflow_runs.get(id))
                        .and_then(|run| run.parent_chat_id.as_ref())
                });
        }
        false
    }

    pub(crate) fn workflow_owner(&self, id: &ChatId) -> Option<&ChatId> {
        self.workflow_parents
            .get(id)
            .or_else(|| self.workflow_descendants.get(id))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ChatId, &ChatRegistryEntry)> {
        self.sessions.iter().map(|(id, stored)| (id, &stored.entry))
    }

    pub fn lookup(&self, id: &str) -> Option<(&ChatId, &ChatRegistryEntry)> {
        self.sessions
            .get_key_value(id)
            .map(|(id, stored)| (id, &stored.entry))
    }

    pub fn empty() -> Self {
        Self {
            version: CHAT_REGISTRY_VERSION,
            sessions: IndexMap::new(),
            workflow_runs: IndexMap::new(),
            workflow_parents: IndexMap::new(),
            workflow_child_bindings: IndexMap::new(),
            workflow_descendants: IndexMap::new(),
            allocation_high_water: None,
            highest_id: None,
        }
    }
}
