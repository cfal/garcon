use std::{fmt, rc::Rc};

use garcon_chats::script_invocations::{ScriptDisclosureGuard, ScriptReplyChain};
use garcon_contract::attachments::MAX_CHAT_ATTACHMENT_TOTAL_BYTES;
use garcon_contract::chat_command_contracts::{
    AgentHandoffRequest, AgentHandoffTarget, QueueDestination,
};
use garcon_contract::chat_execution_control::ChatExecutionControlState;
pub use garcon_contract::queue_state::MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES;
use garcon_contract::queue_state::{
    ChatQueueState, QueueEntry, QueueEntryAttachment, QueueEntryKind, QueuePause,
    RecentlyDispatchedQueueEntry,
};
use garcon_contract::script_permissions::ScriptTurnProfile;
use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;
use garcon_contract::ws_requests::AgentCommandImage;
use garcon_js::{Number, utf16};
use serde::Serialize;

use crate::control_projection::{ClientChatExecutionControlState, ClientQueueEntry};
use crate::selection_snapshot::SelectionSnapshot;

type ReplyRefresh = Rc<dyn Fn() -> Option<(String, ScriptDisclosureGuard)>>;

#[derive(Clone)]
pub struct ScriptControlCheck {
    pub managed_script: Option<Rc<crate::managed_operation::observer::ManagedScript>>,
    check: Rc<dyn Fn() -> bool>,
    profile: ScriptTurnProfile,
    managed: bool,
    reply_chain: Option<Rc<ScriptReplyChain>>,
    refresh: Option<ReplyRefresh>,
}

impl ScriptControlCheck {
    pub fn new(check: impl Fn() -> bool + 'static) -> Self {
        Self::from_turn(ScriptTurnProfile::Unattended, false, check)
    }

    pub fn from_turn(
        profile: ScriptTurnProfile,
        managed: bool,
        check: impl Fn() -> bool + 'static,
    ) -> Self {
        Self {
            managed_script: None,
            check: Rc::new(check),
            profile,
            managed,
            reply_chain: None,
            refresh: None,
        }
    }

    pub fn for_reply(
        profile: ScriptTurnProfile,
        managed: bool,
        chain: Rc<ScriptReplyChain>,
        check: impl Fn() -> bool + 'static,
    ) -> Self {
        Self {
            reply_chain: Some(chain),
            ..Self::from_turn(profile, managed, check)
        }
    }

    pub fn with_reply_refresh(
        mut self,
        refresh: impl Fn() -> Option<(String, ScriptDisclosureGuard)> + 'static,
    ) -> Self {
        self.refresh = Some(Rc::new(refresh));
        self
    }

    pub(crate) fn refresh_reply(
        &mut self,
    ) -> Result<Option<String>, garcon_base::keyed_lock::LockAborted> {
        let Some(refresh) = self.refresh.take() else {
            return Ok(None);
        };
        self.check()?;
        let (content, visible) = refresh().ok_or(garcon_base::keyed_lock::LockAborted)?;
        let origin = self.check.clone();
        self.check = Rc::new(move || origin() && visible());
        self.check()?;
        Ok(Some(content))
    }

    pub(crate) fn reply_chain(&self) -> Option<Rc<ScriptReplyChain>> {
        self.reply_chain.clone()
    }

    pub(crate) fn provenance(&self) -> (ScriptTurnProfile, bool) {
        (self.profile, self.managed)
    }

    pub fn is_current(&self) -> bool {
        self.reply_chain
            .as_ref()
            .is_none_or(|chain| !chain.lifetime().is_cancelled())
            && (self.check)()
    }

    pub(crate) fn check(&self) -> Result<(), garcon_base::keyed_lock::LockAborted> {
        if self.is_current() {
            Ok(())
        } else {
            Err(garcon_base::keyed_lock::LockAborted)
        }
    }
}

impl fmt::Debug for ScriptControlCheck {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ScriptControlCheck")
    }
}

impl PartialEq for ScriptControlCheck {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.check, &other.check)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredQueueSubmissionIdentity {
    #[serde(skip)]
    pub expected_queue_destination: Option<QueueDestination>,
    pub client_message_id: String,
    pub transcript_view_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excluded_resend_ordinals: Option<Vec<Number>>,
    #[serde(skip)]
    pub script_profile: ScriptTurnProfile,
    #[serde(skip)]
    pub handoff: Option<Box<AgentHandoffRequest>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StoredQueueEntryStatus {
    Queued,
    Steering,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredQueueEntry {
    pub id: String,
    pub content: String,
    pub kind: QueueEntryKind,
    pub images: Vec<AgentCommandImage>,
    pub revision: u64,
    pub status: StoredQueueEntryStatus,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission: Option<StoredQueueSubmissionIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<StoredQueueOwner>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct StoredQueueOwner {
    target: Box<AgentHandoffTarget>,
    #[serde(skip)]
    pub(crate) selection: Option<Box<QueueSelection>>,
    #[serde(skip)]
    pub(crate) directory: QueueDirectory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueueDirectory {
    Pinned,
    LiteralCommand,
    LiteralPredecessor,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct QueueSelection {
    pub snapshot: SelectionSnapshot,
    pub durable_source: bool,
    pub committed_epoch: Rc<std::cell::RefCell<Option<String>>>,
}

impl StoredQueueOwner {
    pub(crate) fn literal_command(mut target: AgentHandoffTarget) -> Self {
        target.project_path = None;
        Self {
            directory: QueueDirectory::LiteralCommand,
            ..Self::from(target)
        }
    }
}

impl From<AgentHandoffTarget> for StoredQueueOwner {
    fn from(target: AgentHandoffTarget) -> Self {
        Self {
            target: Box::new(target),
            selection: None,
            directory: QueueDirectory::Pinned,
        }
    }
}

impl std::ops::Deref for StoredQueueOwner {
    type Target = AgentHandoffTarget;

    fn deref(&self) -> &Self::Target {
        &self.target
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueueOwnerPlan {
    pub entry: StoredQueueOwner,
    pub pin_inherited: Option<StoredQueueOwner>,
}

pub(crate) const MAX_QUEUED_ATTACHMENT_BYTES: u64 = 2 * MAX_CHAT_ATTACHMENT_TOTAL_BYTES;

impl StoredChatExecutionControlState {
    pub(crate) fn queued_submission(
        &self,
        transcript_view_id: &str,
        client_message_id: &str,
    ) -> Option<(&StoredQueueEntry, &StoredQueueSubmissionIdentity)> {
        self.entries.iter().find_map(|entry| {
            let submission = entry.submission.as_ref()?;
            (submission.transcript_view_id == transcript_view_id
                && submission.client_message_id == client_message_id)
                .then_some((entry, submission))
        })
    }
}

pub(crate) fn next_queued_turn(
    control: &StoredChatExecutionControlState,
) -> Option<&StoredQueueEntry> {
    if control.pause.is_some()
        || !control.control_entries.is_empty()
        || control
            .entries
            .iter()
            .any(|entry| entry.status == StoredQueueEntryStatus::Steering)
    {
        return None;
    }
    control.entries.first()
}

pub fn queued_attachment_bytes(images: &[AgentCommandImage]) -> i64 {
    images
        .iter()
        .map(|image| {
            let base64 = image
                .data
                .split_once(',')
                .map_or(image.data.as_str(), |(_, rest)| rest);
            let padding = if base64.ends_with("==") {
                2
            } else {
                i64::from(base64.ends_with('='))
            };
            (utf16::len(base64) as i64 * 3) / 4 - padding
        })
        .sum()
}

pub fn queue_entry_attachments(images: &[AgentCommandImage]) -> Vec<QueueEntryAttachment> {
    images
        .iter()
        .enumerate()
        .map(|(index, image)| QueueEntryAttachment {
            name: image
                .name
                .as_ref()
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("image-{}", index + 1)),
            mime_type: image
                .mime_type
                .as_ref()
                .filter(|kind| !kind.is_empty())
                .cloned()
                .unwrap_or_else(|| "application/octet-stream".into()),
        })
        .collect()
}

impl StoredQueueEntry {
    pub(crate) fn handoff_message_id(&self) -> Option<String> {
        let submission = self.submission.as_ref()?;
        submission.handoff.as_ref()?;
        Some(submission.client_message_id.clone())
    }
}

pub fn to_client_queue_entry(entry: &StoredQueueEntry) -> ClientQueueEntry {
    ClientQueueEntry(QueueEntry {
        handoff_message_id: entry.handoff_message_id(),
        id: entry.id.clone(),
        content: entry.content.clone(),
        kind: entry.kind,
        attachments: queue_entry_attachments(&entry.images),
        owner: entry.owner.as_deref().cloned(),
        revision: entry.revision,
        created_at: entry.created_at.clone(),
        updated_at: entry.updated_at.clone(),
    })
}

pub fn clone_stored_queue_entry(entry: &StoredQueueEntry) -> StoredQueueEntry {
    entry.clone()
}

pub(crate) const MAX_CONTROL_INPUT_ENTRIES: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StoredControlReceipt {
    pub title: String,
    pub content: String,
    pub detail: Box<TranscriptNoticeDetail>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredControlInput {
    pub content: String,
    pub transcript_view_id: String,
    pub created_at: String,
    pub receipt: Option<StoredControlReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inter_agent_message:
        Option<garcon_contract::chat_message_coercion::InterAgentMessageMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StoredControlInputEntry {
    pub id: String,
    #[serde(skip)]
    pub script_guard: Option<ScriptControlCheck>,
    #[serde(flatten)]
    pub input: StoredControlInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StoredQueueCommandOperation {
    Create,
    Replace,
    Delete,
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAppliedQueueCommand {
    pub key: String,
    pub operation: StoredQueueCommandOperation,
    pub entry_id: String,
    pub applied_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredChatExecutionControlState {
    pub server_instance_id: String,
    pub entries: Vec<StoredQueueEntry>,
    pub control_entries: Vec<StoredControlInputEntry>,
    pub recently_dispatched: Vec<RecentlyDispatchedQueueEntry>,
    pub applied_commands: Vec<StoredAppliedQueueCommand>,
    pub pause: Option<QueuePause>,
    pub reorder_revision: u64,
    pub version: u64,
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_pauses: Option<Vec<QueuePause>>,
}

pub(crate) const MAX_STORED_APPLIED_QUEUE_COMMANDS: usize = 1000;

pub fn empty_stored_chat_execution_control(
    server_instance_id: &str,
) -> StoredChatExecutionControlState {
    StoredChatExecutionControlState {
        server_instance_id: server_instance_id.to_owned(),
        entries: Vec::new(),
        control_entries: Vec::new(),
        recently_dispatched: Vec::new(),
        applied_commands: Vec::new(),
        pause: None,
        reorder_revision: 0,
        version: 0,
        updated_at: None,
        resume_pauses: None,
    }
}

pub fn clone_stored_chat_execution_control(
    control: &StoredChatExecutionControlState,
) -> StoredChatExecutionControlState {
    let mut cloned = control.clone();
    if cloned.resume_pauses.as_ref().is_some_and(Vec::is_empty) {
        cloned.resume_pauses = None;
    }
    cloned
}

pub fn has_pending_turn_input(control: &StoredChatExecutionControlState) -> bool {
    !control.control_entries.is_empty() || !control.entries.is_empty()
}

pub fn to_client_chat_execution_control_state(
    control: &StoredChatExecutionControlState,
) -> ClientChatExecutionControlState {
    let first_retained = control
        .recently_dispatched
        .len()
        .saturating_sub(MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES);
    ClientChatExecutionControlState(ChatExecutionControlState {
        server_instance_id: control.server_instance_id.clone(),
        queue: ChatQueueState {
            entries: control
                .entries
                .iter()
                .map(|entry| to_client_queue_entry(entry).into())
                .collect(),
            steering_entry_id: control
                .entries
                .iter()
                .find(|entry| entry.status == StoredQueueEntryStatus::Steering)
                .map(|entry| entry.id.clone()),
            recently_dispatched: control.recently_dispatched[first_retained..].to_vec(),
            pause: control.pause.clone(),
            reorder_revision: control.reorder_revision,
        },
        version: control.version,
        updated_at: control.updated_at.clone(),
    })
}

#[cfg(test)]
mod reply_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn refresh_preserves_origin_and_freezes_visible_members_for_admission() {
        let origin = Rc::new(Cell::new(true));
        let member = Rc::new(Cell::new(true));
        let mut guard = ScriptControlCheck::for_reply(Default::default(), false, Rc::default(), {
            let origin = origin.clone();
            move || origin.get()
        })
        .with_reply_refresh({
            let member = member.clone();
            move || {
                let member = member.clone();
                Some(("current".into(), Rc::new(move || member.get())))
            }
        });
        let mut queued = guard.clone();
        assert_eq!(guard.refresh_reply().unwrap().as_deref(), Some("current"));
        assert!(guard.is_current());
        member.set(false);
        assert!(!guard.is_current());
        origin.set(false);
        member.set(true);
        assert!(!guard.is_current());
        assert!(queued.refresh_reply().is_err());
        assert!(
            ScriptControlCheck::new(|| true)
                .refresh_reply()
                .unwrap()
                .is_none()
        );
    }
}
