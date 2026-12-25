use std::collections::HashSet;

use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};

use crate::chat_export_contracts::is_canonical_timestamp;
use crate::chat_id::ChatId;
use crate::js_safe_u64::JsSafeU64;

use super::{WorkflowRunOrigin, WorkflowRunStatus, present_string, unique_chat_ids};

const MAX_LINKS_PER_RUN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "SidebarAttemptLinkWire")]
pub struct SidebarAttemptLink {
    pub operation_id: String,
    pub attempt: u32,
    pub chat_id: String,
    pub attempt_count: u32,
    pub active: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SidebarAttemptLinkWire {
    operation_id: String,
    attempt: u32,
    chat_id: String,
    attempt_count: u32,
    #[serde(default)]
    active: bool,
}

impl SidebarAttemptLink {
    fn check(&self) -> Result<(), &'static str> {
        if self.attempt == 0 {
            return Err("attempt must be positive");
        }
        if self.attempt_count == 0 {
            return Err("attemptCount must be positive");
        }
        if ChatId::parse_str(&self.chat_id).is_err() {
            return Err("chatId must be a valid chat ID");
        }
        Ok(())
    }
}

impl TryFrom<SidebarAttemptLinkWire> for SidebarAttemptLink {
    type Error = &'static str;

    fn try_from(wire: SidebarAttemptLinkWire) -> Result<Self, Self::Error> {
        let link = Self {
            operation_id: wire.operation_id,
            attempt: wire.attempt,
            chat_id: wire.chat_id,
            attempt_count: wire.attempt_count,
            active: wire.active,
        };
        link.check()?;
        Ok(link)
    }
}

impl Serialize for SidebarAttemptLink {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.check()
            .map_err(<S::Error as serde::ser::Error>::custom)?;
        let mut wire =
            serializer.serialize_struct("SidebarAttemptLink", 4 + usize::from(self.active))?;
        wire.serialize_field("operationId", &self.operation_id)?;
        wire.serialize_field("attempt", &self.attempt)?;
        wire.serialize_field("chatId", &self.chat_id)?;
        wire.serialize_field("attemptCount", &self.attempt_count)?;
        if self.active {
            wire.serialize_field("active", &self.active)?;
        }
        wire.end()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSidebarAttention {
    pub running: u32,
    pub awaiting_decision: u32,
    pub failed: u32,
    pub unknown: u32,
    pub budget_limited: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "WorkflowSidebarRunWire")]
pub struct WorkflowSidebarRun {
    pub run_id: String,
    pub name: String,
    pub status: WorkflowRunStatus,
    pub origin: WorkflowRunOrigin,
    pub parent_chat_id: Option<ChatId>,
    pub definition_id: Option<String>,
    pub updated_at: String,
    pub journal_version: JsSafeU64,
    pub attention: WorkflowSidebarAttention,
    pub has_unresolved_attempts: bool,
    pub links: Vec<SidebarAttemptLink>,
    pub links_truncated: bool,
    pub child_chat_ids: Vec<ChatId>,
    pub owned_chat_ids: Vec<ChatId>,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub executor_id: String,
    pub project_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkflowSidebarRunWire {
    run_id: String,
    name: String,
    status: WorkflowRunStatus,
    origin: WorkflowRunOrigin,
    #[serde(default, deserialize_with = "present_string")]
    parent_chat_id: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    definition_id: Option<String>,
    updated_at: String,
    journal_version: JsSafeU64,
    attention: WorkflowSidebarAttention,
    has_unresolved_attempts: bool,
    links: Vec<SidebarAttemptLink>,
    links_truncated: bool,
    child_chat_ids: Vec<ChatId>,
    owned_chat_ids: Vec<ChatId>,
    is_pinned: bool,
    is_archived: bool,
    executor_id: String,
    project_path: String,
}

impl WorkflowSidebarRun {
    pub fn validate(&self) -> bool {
        self.check().is_ok()
    }

    fn check(&self) -> Result<(), &'static str> {
        if !is_canonical_timestamp(&self.updated_at) {
            return Err("updatedAt must be a canonical UTC timestamp");
        }
        if self.links.len() > MAX_LINKS_PER_RUN {
            return Err("links exceed the workflow sidebar run link limit");
        }
        let owned = unique_chat_ids(&self.owned_chat_ids)?;
        let direct = unique_chat_ids(&self.child_chat_ids)?;
        if let Some(parent) = &self.parent_chat_id
            && (!matches!(&self.origin, WorkflowRunOrigin::Chat { chat_id } if chat_id == parent)
                || parent.as_str() == self.run_id
                || owned.contains(parent))
        {
            return Err("Invalid workflow parent chat");
        }
        if !direct.is_subset(&owned) {
            return Err("childChatIds must be included in ownedChatIds");
        }
        let mut chats = HashSet::with_capacity(self.links.len());
        let mut attempts = HashSet::with_capacity(self.links.len());
        for link in &self.links {
            link.check()?;
            if !chats.insert(link.chat_id.as_str()) {
                return Err("chatId appears more than once in workflow sidebar run links");
            }
            if !attempts.insert((link.operation_id.as_str(), link.attempt)) {
                return Err(
                    "operation attempt appears more than once in workflow sidebar run links",
                );
            }
        }
        Ok(())
    }
}

impl TryFrom<WorkflowSidebarRunWire> for WorkflowSidebarRun {
    type Error = &'static str;

    fn try_from(wire: WorkflowSidebarRunWire) -> Result<Self, Self::Error> {
        let run = Self {
            run_id: wire.run_id,
            name: wire.name,
            status: wire.status,
            origin: wire.origin,
            parent_chat_id: wire
                .parent_chat_id
                .as_deref()
                .map(ChatId::parse_str)
                .transpose()
                .map_err(|_| "Invalid parentChatId")?,
            definition_id: wire.definition_id,
            updated_at: wire.updated_at,
            journal_version: wire.journal_version,
            attention: wire.attention,
            has_unresolved_attempts: wire.has_unresolved_attempts,
            links: wire.links,
            links_truncated: wire.links_truncated,
            child_chat_ids: wire.child_chat_ids,
            owned_chat_ids: wire.owned_chat_ids,
            is_pinned: wire.is_pinned,
            is_archived: wire.is_archived,
            executor_id: wire.executor_id,
            project_path: wire.project_path,
        };
        run.check()?;
        Ok(run)
    }
}

impl Serialize for WorkflowSidebarRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.check()
            .map_err(<S::Error as serde::ser::Error>::custom)?;
        let fields = 16
            + usize::from(self.definition_id.is_some())
            + usize::from(self.parent_chat_id.is_some());
        let mut wire = serializer.serialize_struct("WorkflowSidebarRun", fields)?;
        wire.serialize_field("runId", &self.run_id)?;
        wire.serialize_field("name", &self.name)?;
        wire.serialize_field("status", &self.status)?;
        wire.serialize_field("origin", &self.origin)?;
        if let Some(parent) = &self.parent_chat_id {
            wire.serialize_field("parentChatId", parent)?;
        }
        if let Some(definition_id) = &self.definition_id {
            wire.serialize_field("definitionId", definition_id)?;
        }
        wire.serialize_field("updatedAt", &self.updated_at)?;
        wire.serialize_field("journalVersion", &self.journal_version)?;
        wire.serialize_field("attention", &self.attention)?;
        wire.serialize_field("hasUnresolvedAttempts", &self.has_unresolved_attempts)?;
        wire.serialize_field("links", &self.links)?;
        wire.serialize_field("linksTruncated", &self.links_truncated)?;
        wire.serialize_field("childChatIds", &self.child_chat_ids)?;
        wire.serialize_field("ownedChatIds", &self.owned_chat_ids)?;
        wire.serialize_field("isPinned", &self.is_pinned)?;
        wire.serialize_field("isArchived", &self.is_archived)?;
        wire.serialize_field("executorId", &self.executor_id)?;
        wire.serialize_field("projectPath", &self.project_path)?;
        wire.end()
    }
}

pub fn validate_workflow_sidebar_runs(runs: &[WorkflowSidebarRun]) -> Result<(), &'static str> {
    let mut run_ids = HashSet::with_capacity(runs.len());
    for run in runs {
        run.check()?;
        if !run_ids.insert(run.run_id.as_str()) {
            return Err("runId appears more than once in the workflow sidebar runs");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
