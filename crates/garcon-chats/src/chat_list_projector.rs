mod wire;

use std::{collections::HashMap, rc::Rc};

use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_id::ChatId,
    chat_list::{ChatListActivity, ChatListEntry, ChatListPreview, ChatOrderGroup},
    chat_snapshot::{ChatSnapshotActivity, ChatSnapshotChat},
    chat_types::ChatProcessingPhase,
    tags::normalize_tag_strings,
};
use garcon_js::{InvalidTimeValue, OptionalNullable, json::Opaque, to_iso_string, utf16};
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    carryover::segments::carry_over_revision,
    chat_activity_status::project_chat_activity_status,
    chat_title::{extract_first_line, resolve_chat_title},
    metadata_store::{ChatMetadata, MetadataIndex},
    registry_contracts::ChatRegistryEntry,
    store::ChatRegistry,
};

pub use wire::{ProjectedChatListEntry, ProjectedChatSnapshot};

pub trait ChatListSettings {
    fn pinned_chat_ids(&self) -> Vec<String>;
    fn normal_chat_ids(&self) -> Vec<String>;
    fn archived_chat_ids(&self) -> Vec<String>;
    fn chat_name(&self, chat_id: &ChatId) -> Option<String>;
}

#[derive(Debug, Clone, Default)]
pub struct ChatListMembershipSnapshot {
    pub pinned: Vec<String>,
    pub normal: Vec<String>,
    pub archived: Vec<String>,
}

impl ChatListMembershipSnapshot {
    pub fn capture(settings: &dyn ChatListSettings) -> Self {
        Self {
            pinned: settings.pinned_chat_ids(),
            normal: settings.normal_chat_ids(),
            archived: settings.archived_chat_ids(),
        }
    }

    fn groups(&self) -> impl Iterator<Item = (&str, ChatOrderGroup)> {
        self.pinned
            .iter()
            .map(|id| (id.as_str(), ChatOrderGroup::Pinned))
            .chain(
                self.normal
                    .iter()
                    .map(|id| (id.as_str(), ChatOrderGroup::Normal)),
            )
            .chain(
                self.archived
                    .iter()
                    .map(|id| (id.as_str(), ChatOrderGroup::Archived)),
            )
    }
}

type ProcessingPhase = dyn Fn(&ChatId) -> Option<ChatProcessingPhase>;
type PendingUserAction = dyn Fn(&ChatId) -> bool;
type NativeHistoryCapability = dyn Fn(&ChatId, &ChatRegistryEntry) -> bool;

pub struct ChatListProjectorDeps {
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<dyn ChatListSettings>,
    pub metadata: Rc<MetadataIndex>,
    pub processing_phase: Rc<ProcessingPhase>,
    pub has_pending_user_action: Rc<PendingUserAction>,
    pub can_reload_from_native_history: Rc<NativeHistoryCapability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummaryProjection {
    pub chat: ProjectedChatSnapshot,
    pub processing_phase: Option<ChatProcessingPhase>,
}

#[derive(Debug, thiserror::Error)]
pub enum ChatListProjectionError {
    #[error(transparent)]
    Time(#[from] InvalidTimeValue),
}

pub struct ChatListProjector(ChatListProjectorDeps);

impl ChatListProjector {
    pub fn new(deps: ChatListProjectorDeps) -> Self {
        Self(deps)
    }

    pub fn build_summary(
        &self,
        chat_id: &ChatId,
    ) -> Result<Option<ChatSummaryProjection>, ChatListProjectionError> {
        let registry = self.0.registry.snapshot();
        let Some((_, session)) = registry.lookup(chat_id) else {
            return Ok(None);
        };
        let previews = self.0.metadata.validated_metadata();
        let metadata = previews.get(chat_id);
        self.summary(chat_id, session, metadata).map(Some)
    }

    pub fn build_one(
        &self,
        chat_id: &ChatId,
    ) -> Result<Option<ProjectedChatListEntry>, ChatListProjectionError> {
        let order = ChatListMembershipSnapshot::capture(self.0.settings.as_ref());
        self.build_one_in_group(chat_id, classify_order_group(chat_id, &order))
    }

    pub(crate) fn membership_snapshot(&self) -> HashMap<String, ChatOrderGroup> {
        let order = ChatListMembershipSnapshot::capture(self.0.settings.as_ref());
        let mut membership = HashMap::new();
        for (ids, group) in [
            (order.pinned, ChatOrderGroup::Pinned),
            (order.normal, ChatOrderGroup::Normal),
            (order.archived, ChatOrderGroup::Archived),
        ] {
            for id in ids {
                membership.entry(id).or_insert_with(|| group.clone());
            }
        }
        membership
    }

    pub(crate) fn build_one_with_membership(
        &self,
        chat_id: &ChatId,
        membership: &HashMap<String, ChatOrderGroup>,
    ) -> Result<Option<ProjectedChatListEntry>, ChatListProjectionError> {
        self.build_one_in_group(
            chat_id,
            membership
                .get(chat_id.as_str())
                .cloned()
                .unwrap_or(ChatOrderGroup::Orphan),
        )
    }

    fn build_one_in_group(
        &self,
        chat_id: &ChatId,
        group: ChatOrderGroup,
    ) -> Result<Option<ProjectedChatListEntry>, ChatListProjectionError> {
        let registry = self.0.registry.snapshot();
        let Some((_, session)) = registry.lookup(chat_id) else {
            return Ok(None);
        };
        let previews = self.0.metadata.validated_metadata();
        let metadata = previews.get(chat_id);
        let summary = self.summary(chat_id, session, metadata)?;
        Ok(Some(list_entry(
            &self.0.metadata,
            summary,
            session,
            metadata,
            group,
        )))
    }

    pub(crate) fn metadata_only_title(&self, chat_id: &ChatId) -> String {
        let name = self.0.settings.chat_name(chat_id);
        resolve_chat_title(name.as_deref(), None).to_owned()
    }

    pub fn build_many<'a>(
        &self,
        sessions: impl IntoIterator<Item = (&'a ChatId, &'a ChatRegistryEntry)>,
    ) -> Result<IndexMap<&'a str, ProjectedChatListEntry>, ChatListProjectionError> {
        self.build_many_with_order(
            sessions,
            &ChatListMembershipSnapshot::capture(self.0.settings.as_ref()),
        )
    }

    pub fn build_many_with_order<'a>(
        &self,
        sessions: impl IntoIterator<Item = (&'a ChatId, &'a ChatRegistryEntry)>,
        order: &ChatListMembershipSnapshot,
    ) -> Result<IndexMap<&'a str, ProjectedChatListEntry>, ChatListProjectionError> {
        let metadata = self.0.metadata.validated_metadata();
        let mut membership =
            HashMap::with_capacity(order.pinned.len() + order.normal.len() + order.archived.len());
        for (id, group) in order.groups() {
            membership.entry(id).or_insert(group);
        }
        sessions
            .into_iter()
            .map(|(id, session)| {
                let metadata = metadata.get(id.as_str());
                let summary = self.summary(id, session, metadata)?;
                Ok((
                    id.as_str(),
                    list_entry(
                        &self.0.metadata,
                        summary,
                        session,
                        metadata,
                        membership
                            .get(id.as_str())
                            .cloned()
                            .unwrap_or(ChatOrderGroup::Orphan),
                    ),
                ))
            })
            .collect()
    }

    fn summary(
        &self,
        chat_id: &ChatId,
        session: &ChatRegistryEntry,
        metadata: Option<&ChatMetadata>,
    ) -> Result<ChatSummaryProjection, ChatListProjectionError> {
        let created_at = creation_timestamp(
            metadata.and_then(|entry| entry.created_at.as_deref()),
            || Ok(to_iso_string(chat_id.created_at_ms())?),
        )?;
        let override_title = self.0.settings.chat_name(chat_id);
        let title = resolve_chat_title(
            override_title.as_deref(),
            metadata.map(|entry| entry.first_message.as_str()),
        );
        let processing_phase = (self.0.processing_phase)(chat_id);
        let activity_status = project_chat_activity_status(
            processing_phase,
            (self.0.has_pending_user_action)(chat_id),
            self.0.metadata.get_run_outcome(chat_id),
        );
        Ok(ChatSummaryProjection {
            chat: ProjectedChatSnapshot(ChatSnapshotChat {
                id: chat_id.clone(),
                executor_id: session.executor_id.clone(),
                title: title.into(),
                activity_status,
                agent_id: session.agent_id.clone(),
                agent_ownership_epoch: session.agent_ownership_epoch.clone(),
                carry_over_revision: carry_over_revision(
                    &session.carry_over_segments,
                    session.carry_over_migration_quarantine.as_ref(),
                ),
                model: nonempty(Some(&session.model)).map(str::to_owned),
                api_provider_id: session.api_provider_id.as_deref().map(str::to_owned),
                model_endpoint_id: session.model_endpoint_id.as_deref().map(str::to_owned),
                model_protocol: session.model_protocol,
                permission_mode: session.permission_mode,
                thinking_mode: session.thinking_mode,
                project_path: session.project_path.clone(),
                tags: normalize_tag_strings(session.tags.iter().map(String::as_str)),
                can_reload_from_native_history: (self.0.can_reload_from_native_history)(
                    chat_id, session,
                ),
                activity: ChatSnapshotActivity {
                    created_at: Some(created_at),
                    last_activity_at: metadata.and_then(|entry| entry.last_activity.clone()),
                },
            }),
            processing_phase,
        })
    }
}

fn list_entry(
    index: &MetadataIndex,
    summary: ChatSummaryProjection,
    session: &ChatRegistryEntry,
    metadata: Option<&ChatMetadata>,
    order_group: ChatOrderGroup,
) -> ProjectedChatListEntry {
    let ChatSummaryProjection {
        chat: ProjectedChatSnapshot(chat),
        processing_phase,
    } = summary;
    let first_message = nonempty(metadata.map(|entry| entry.first_message.as_str()));
    let first_preview = extract_first_line(first_message.unwrap_or(&chat.title)).to_owned();
    let last_preview = extract_first_line(
        nonempty(metadata.map(|entry| entry.last_message.as_str()))
            .or(first_message)
            .unwrap_or(&chat.title),
    )
    .to_owned();
    let last_read_at = session.last_read_at.as_deref().map(str::to_owned);
    let last_activity_at = chat.activity.last_activity_at;
    let active_order_at = index.active_order_at(&chat.id, processing_phase);
    let is_unread = nonempty(last_activity_at.as_deref()).is_some_and(|activity| {
        nonempty(last_read_at.as_deref()).is_none_or(|read| utf16::cmp(activity, read).is_gt())
    });
    ProjectedChatListEntry(ChatListEntry {
        id: chat.id,
        executor_id: chat.executor_id,
        parent_chat_id: session.parent_chat_id.clone(),
        lineage: session.lineage.clone(),
        agent_settings: session
            .agent_settings_by_id
            .get(&chat.agent_id)
            .cloned()
            .unwrap_or_else(|| AgentSettingsEnvelope {
                owner_id: chat.agent_id.clone(),
                schema_version: 1,
                values: Opaque::from_value(Value::Object(Map::new())),
            }),
        agent_id: chat.agent_id,
        agent_ownership_epoch: chat.agent_ownership_epoch,
        model: chat.model,
        api_provider_id: nullable(chat.api_provider_id),
        model_endpoint_id: nullable(chat.model_endpoint_id),
        model_protocol: nullable(chat.model_protocol),
        permission_mode: chat.permission_mode,
        script_permissions: (session.script_permissions.mode()
            != garcon_contract::script_permissions::ScriptPermissionMode::Global)
            .then(|| session.script_permissions.clone()),
        thinking_mode: chat.thinking_mode,
        title: chat.title,
        project_path: chat.project_path,
        is_pinned: order_group == ChatOrderGroup::Pinned,
        is_archived: order_group == ChatOrderGroup::Archived,
        order_group,
        tags: chat.tags,
        activity: ChatListActivity {
            created_at: chat.activity.created_at,
            last_activity_at,
            active_order_at,
            last_read_at,
        },
        preview: ChatListPreview {
            last_message: last_preview,
            first_message: Some(first_preview),
        },
        is_active: processing_phase.is_some(),
        is_processing: processing_phase.is_some(),
        processing_phase,
        activity_status: chat.activity_status,
        can_reload_from_native_history: chat.can_reload_from_native_history,
        is_unread,
    })
}

pub fn classify_order_group(
    chat_id: &str,
    membership: &ChatListMembershipSnapshot,
) -> ChatOrderGroup {
    membership
        .groups()
        .find_map(|(id, group)| (id == chat_id).then_some(group))
        .unwrap_or(ChatOrderGroup::Orphan)
}

fn nullable<T>(value: Option<T>) -> OptionalNullable<T> {
    value.map_or(OptionalNullable::NULL, OptionalNullable::some)
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn creation_timestamp(
    stored: Option<&str>,
    infer: impl FnOnce() -> Result<String, ChatListProjectionError>,
) -> Result<String, ChatListProjectionError> {
    match nonempty(stored) {
        Some(timestamp) => Ok(timestamp.to_owned()),
        None => infer(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_or_empty_creation_timestamps_invoke_the_formatter() {
        for (stored, expected, calls) in [
            (Some("stored"), "stored", 0),
            (Some(" "), " ", 0),
            (Some(""), "1970-01-01T00:00:00.001Z", 1),
            (None, "1970-01-01T00:00:00.001Z", 1),
        ] {
            let mut formatted = 0;
            let actual = creation_timestamp(stored, || {
                formatted += 1;
                Ok(to_iso_string(1)?)
            })
            .unwrap();
            assert_eq!(actual, expected);
            assert_eq!(formatted, calls);
        }
    }
}
