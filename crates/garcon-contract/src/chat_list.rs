use garcon_js::OptionalNullable;
use serde::{Deserialize, Deserializer, Serialize, de::IgnoredAny};
use serde_json::Value;

use crate::agent_integration::{AgentSettingsEnvelope, parse_agent_settings_envelope};
use crate::api_providers::ApiProtocol;
use crate::chat_activity::ChatActivityStatus;
use crate::chat_id::ChatId;
use crate::chat_modes::{PermissionMode, ThinkingMode};
use crate::chat_parentage::{ChatLineage, LineageFields};
use crate::chat_types::ChatProcessingPhase;
use crate::executors::{ExecutorId, is_executor_id_text};
use crate::script_permissions::ScriptPermissions;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatListEntry {
    pub id: ChatId,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub executor_id: OptionalNullable<ExecutorId>,
    pub parent_chat_id: Option<ChatId>,
    pub lineage: Option<ChatLineage>,
    pub agent_id: String,
    pub agent_ownership_epoch: String,
    pub model: Option<String>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub api_provider_id: OptionalNullable<String>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub model_endpoint_id: OptionalNullable<String>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub model_protocol: OptionalNullable<ApiProtocol>,
    pub permission_mode: PermissionMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_permissions: Option<ScriptPermissions>,
    pub thinking_mode: ThinkingMode,
    pub agent_settings: AgentSettingsEnvelope,
    pub title: String,
    pub project_path: String,
    pub order_group: ChatOrderGroup,
    pub tags: Vec<String>,
    pub activity: ChatListActivity,
    pub preview: ChatListPreview,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub is_active: bool,
    pub is_processing: bool,
    pub processing_phase: Option<ChatProcessingPhase>,
    pub activity_status: Option<ChatActivityStatus>,
    pub can_reload_from_native_history: bool,
    pub is_unread: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatOrderGroup {
    Pinned,
    Orphan,
    Normal,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatListActivity {
    pub created_at: Option<String>,
    pub last_activity_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_order_at: Option<String>,
    pub last_read_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatListPreview {
    pub last_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatListContractError {
    #[error("Invalid chat list response: {0}")]
    Field(String),
}

impl ChatListContractError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Field(message.into())
    }

    pub fn name(&self) -> &'static str {
        "ChatListContractError"
    }
}

impl ChatListEntry {
    pub fn decode(value: &Value) -> Result<Self, ChatListContractError> {
        parse_chat_list_entry(value)
    }
}

#[derive(Default)]
enum EntryField<T> {
    #[default]
    Missing,
    Invalid,
    Present(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for EntryField<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match T::deserialize(deserializer) {
            Ok(value) => Self::Present(value),
            Err(_) => Self::Invalid,
        })
    }
}

fn field(name: &str) -> ChatListContractError {
    ChatListContractError::Field(format!("sessions[0].{name}"))
}

impl<T> EntryField<T> {
    fn required(self, name: &str) -> Result<T, ChatListContractError> {
        match self {
            Self::Present(value) => Ok(value),
            _ => Err(field(name)),
        }
    }

    fn optional(self, name: &str) -> Result<Option<T>, ChatListContractError> {
        match self {
            Self::Missing => Ok(None),
            other => other.required(name).map(Some),
        }
    }
}

impl<T> EntryField<Option<T>> {
    fn nullable(self, name: &str) -> Result<OptionalNullable<T>, ChatListContractError> {
        match self.optional(name)? {
            None => Ok(OptionalNullable::ABSENT),
            Some(value) => Ok(value.into()),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct EntryFields {
    id: EntryField<ChatId>,
    parent_chat: EntryField<IgnoredAny>,
    parent_chat_id: EntryField<Option<ChatId>>,
    lineage: EntryField<Option<LineageFields>>,
    agent_id: EntryField<String>,
    executor_id: EntryField<Option<String>>,
    agent_ownership_epoch: EntryField<String>,
    model: EntryField<Option<String>>,
    api_provider_id: EntryField<Option<String>>,
    model_endpoint_id: EntryField<Option<String>>,
    model_protocol: EntryField<Option<ApiProtocol>>,
    permission_mode: EntryField<PermissionMode>,
    thinking_mode: EntryField<ThinkingMode>,
    title: EntryField<String>,
    project_path: EntryField<String>,
    order_group: EntryField<ChatOrderGroup>,
    tags: EntryField<Vec<String>>,
    activity: EntryField<ActivityFields>,
    preview: EntryField<PreviewFields>,
    is_pinned: EntryField<bool>,
    is_archived: EntryField<bool>,
    is_active: EntryField<bool>,
    is_processing: EntryField<bool>,
    can_reload_from_native_history: EntryField<bool>,
    is_unread: EntryField<bool>,
    activity_status: EntryField<Option<ChatActivityStatus>>,
    processing_phase: EntryField<Option<ChatProcessingPhase>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ActivityFields {
    created_at: EntryField<Option<String>>,
    last_activity_at: EntryField<Option<String>>,
    active_order_at: EntryField<String>,
    last_read_at: EntryField<Option<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PreviewFields {
    last_message: EntryField<String>,
    first_message: EntryField<String>,
}

fn parse_chat_list_entry(value: &Value) -> Result<ChatListEntry, ChatListContractError> {
    let entry: EntryFields = crate::strict_json::decode(value)
        .map_err(|_| ChatListContractError::Field("sessions[0]".into()))?;
    let id = entry.id.required("id")?;
    if !matches!(entry.parent_chat, EntryField::Missing) {
        return Err(field("parentChat is no longer supported"));
    }
    let parent_chat_id = entry.parent_chat_id.required("parentChatId")?;
    if parent_chat_id.as_ref() == Some(&id) {
        return Err(field("parentChatId"));
    }
    let lineage = entry
        .lineage
        .required("lineage")?
        .map(|fields| {
            fields
                .into_lineage()
                .filter(|lineage| lineage.source_chat_id != id)
                .ok_or_else(|| field("lineage"))
        })
        .transpose()?;
    let agent_id = entry.agent_id.required("agentId")?;
    if agent_id.is_empty() {
        return Err(field("agentId"));
    }
    let executor_id = entry.executor_id.nullable("executorId")?;
    if executor_id
        .as_deref()
        .is_some_and(|id| !is_executor_id_text(id))
    {
        return Err(field("executorId"));
    }
    let agent_ownership_epoch = entry
        .agent_ownership_epoch
        .required("agentOwnershipEpoch")?;
    if agent_ownership_epoch.is_empty() {
        return Err(field("agentOwnershipEpoch"));
    }
    let model = entry.model.required("model")?;
    if model.as_deref() == Some("") {
        return Err(field("model"));
    }
    let api_provider_id = entry.api_provider_id.nullable("apiProviderId")?;
    if api_provider_id.as_deref() == Some("") {
        return Err(field("apiProviderId"));
    }
    let model_endpoint_id = entry.model_endpoint_id.nullable("modelEndpointId")?;
    if model_endpoint_id.as_deref() == Some("") {
        return Err(field("modelEndpointId"));
    }
    let model_protocol = entry.model_protocol.nullable("modelProtocol")?;
    let permission_mode = entry.permission_mode.required("permissionMode")?;
    let script_permissions = value
        .get("scriptPermissions")
        .map(|value| serde_json::from_value(value.clone()).map_err(|_| field("scriptPermissions")))
        .transpose()?;
    let thinking_mode = entry.thinking_mode.required("thinkingMode")?;
    let agent_settings = parse_agent_settings_envelope(&value["agentSettings"])
        .filter(|settings| settings.owner_id == agent_id)
        .ok_or_else(|| field("agentSettings"))?;
    let title = entry.title.required("title")?;
    let project_path = entry.project_path.required("projectPath")?;
    let order_group = entry.order_group.required("orderGroup")?;
    let tags = entry.tags.required("tags")?;
    let activity = entry.activity.required("activity")?;
    let activity = ChatListActivity {
        created_at: activity.created_at.required("activity.createdAt")?,
        last_activity_at: activity
            .last_activity_at
            .required("activity.lastActivityAt")?,
        active_order_at: activity
            .active_order_at
            .optional("activity.activeOrderAt")?,
        last_read_at: activity.last_read_at.required("activity.lastReadAt")?,
    };
    let preview = entry.preview.required("preview")?;
    let preview = ChatListPreview {
        last_message: preview.last_message.required("preview.lastMessage")?,
        first_message: preview.first_message.optional("preview.firstMessage")?,
    };
    let is_pinned = entry.is_pinned.required("isPinned")?;
    let is_archived = entry.is_archived.required("isArchived")?;
    let is_active = entry.is_active.required("isActive")?;
    let is_processing = entry.is_processing.required("isProcessing")?;
    let can_reload_from_native_history = entry
        .can_reload_from_native_history
        .required("canReloadFromNativeHistory")?;
    let is_unread = entry.is_unread.required("isUnread")?;
    let activity_status = entry.activity_status.required("activityStatus")?;
    let processing_phase = entry.processing_phase.required("processingPhase")?;
    let processing = processing_phase.is_some();
    if is_processing != processing || is_active != processing {
        return Err(field("processing state"));
    }
    if is_pinned != (order_group == ChatOrderGroup::Pinned) {
        return Err(field("isPinned"));
    }
    if is_archived != (order_group == ChatOrderGroup::Archived) {
        return Err(field("isArchived"));
    }
    Ok(ChatListEntry {
        id,
        executor_id,
        parent_chat_id,
        lineage,
        agent_id,
        agent_ownership_epoch,
        model,
        api_provider_id,
        model_endpoint_id,
        model_protocol,
        permission_mode,
        script_permissions,
        thinking_mode,
        agent_settings,
        title,
        project_path,
        order_group,
        tags,
        activity,
        preview,
        is_pinned,
        is_archived,
        is_active,
        is_processing,
        processing_phase,
        activity_status,
        can_reload_from_native_history,
        is_unread,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkChatsReadEntry {
    pub chat_id: ChatId,
    pub last_read_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarkChatsReadResponse {
    pub success: bool,
    pub results: Vec<MarkChatsReadEntry>,
}
