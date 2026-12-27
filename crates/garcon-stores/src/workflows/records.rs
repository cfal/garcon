use std::collections::{BTreeMap, BTreeSet};

use garcon_contract::workflow_workspace::WorkflowWorkspaceResult;
use garcon_contract::workflows::{
    WorkflowBundle, WorkflowCause, WorkflowData, WorkflowDiagnostic, WorkflowModelSpec,
    WorkflowOperationKind, WorkflowOperationStatus, WorkflowProgram, WorkflowProjectSpec,
    WorkflowRunOrigin, WorkflowSettings, WorkflowSourceRef, WorkflowTarget, WorkflowTurnReceipt,
    WorkflowTurnResult,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

pub type Cursor = u64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SelectionBinding {
    Model {
        spec: WorkflowModelSpec,
        provider_revision: Option<i64>,
    },
    Project {
        spec: WorkflowProjectSpec,
        canonical_path: Option<String>,
    },
}

impl SelectionBinding {
    pub(super) fn executor_id(&self) -> &String {
        match self {
            Self::Model { spec, .. } => &spec.executor_id,
            Self::Project { spec, .. } => &spec.executor_id,
        }
    }
    pub(super) fn provider_id(&self) -> Option<&String> {
        match self {
            Self::Model { spec, .. } => spec.api_provider_id.as_ref(),
            Self::Project { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub actor: String,
    pub operation_id: String,
    pub intent_digest: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReceiptKind {
    Publish,
    DeleteDefinition,
    DeleteRun,
    StartRun,
    StartTriggeredRun,
    ExtendBudget,
    Decide,
    AddItem,
    AddOperation,
    Retry,
    Stop,
    Abandon,
    Archive,
    RenameRun,
}

impl ReceiptKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Publish => "publish",
            Self::DeleteRun => "delete-run",
            Self::DeleteDefinition => "delete-definition",
            Self::StartRun => "start-run",
            Self::StartTriggeredRun => "start-triggered-run",
            Self::ExtendBudget => "extend-budget",
            Self::Decide => "decide",
            Self::AddItem => "add-item",
            Self::AddOperation => "add-operation",
            Self::Retry => "retry",
            Self::Stop => "stop",
            Self::Abandon => "abandon",
            Self::Archive => "archive",
            Self::RenameRun => "rename-run",
        }
    }
}

pub trait Receipted: Serialize + DeserializeOwned {
    const KIND: ReceiptKind;
}

macro_rules! receipted {
    ($($result:ty => $kind:ident),* $(,)?) => {
        $(impl Receipted for $result {
            const KIND: ReceiptKind = ReceiptKind::$kind;
        })*
    };
}

receipted! {
    PublishedRevision => Publish,
    DeletedDefinition => DeleteDefinition,
    StartedRun => StartRun,
    BudgetExtended => ExtendBudget,
    Decided => Decide,
    SignalOutcome => AddItem,
    OperationAdded => AddOperation,
    RetryAdmitted => Retry,
    StoppedRun => Stop,
    AbandonedRun => Abandon,
    ArchivedRun => Archive,
    RenamedRun => RenameRun,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedBundle {
    pub digest: String,
    pub bundle: WorkflowBundle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredBundle {
    pub digest: String,
    pub bundle: WorkflowBundle,
    pub byte_size: u64,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishRequest {
    pub receipt: Receipt,
    pub definition_id: String,
    pub name: String,
    pub expected_head: Option<u32>,
    pub bundle: PinnedBundle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedRevision {
    pub definition_id: String,
    pub revision: u32,
    pub name: String,
    pub bundle_digest: String,
    pub published_at: String,
    pub published_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteDefinitionRequest {
    pub receipt: Receipt,
    pub definition_id: String,
    pub expected_head: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedDefinition {
    pub definition_id: String,
    pub deleted_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefinitionSummary {
    pub id: String,
    pub name: String,
    pub head_revision: u32,
    pub bundle_digest: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RunSource {
    Published {
        definition_id: String,
        revision: u32,
    },
    Unsaved {
        bundle: Box<PinnedBundle>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTargets {
    #[serde(default)]
    pub selections: Vec<SelectionBinding>,
    pub executors: BTreeSet<String>,
    pub api_providers: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBudget {
    pub launches: u32,
    pub per_action: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunConsent {
    pub preview_digest: String,
    pub bypass_confirmed: bool,
    pub confirmed_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_username: Option<String>,
    pub confirmed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowChatRights {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub chat_id: garcon_contract::chat_id::ChatId,
    pub epoch: String,
    pub source: garcon_contract::start_selection::DelegatingChat,
    pub scope: garcon_contract::script_permissions::ExecutorScope,
    pub permissions: garcon_contract::script_permissions::ScriptPermissions,
    pub approved: BTreeSet<garcon_contract::script_permissions::ScriptPermissionKey>,
    pub approved_launches: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_rights: Option<WorkflowChatRights>,
    pub snapshot_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_store_id: Option<String>,
    pub evaluator_version: String,
    pub bundle_digest: String,
    pub target: WorkflowTarget,
    pub name: String,
    pub inputs: WorkflowData,
    pub inputs_digest: String,
    pub program: WorkflowProgram,
    pub consent: RunConsent,
    pub targets: RunTargets,
    pub budget: RunBudget,
}

impl RunSnapshot {
    pub(super) fn executor_targets(&self) -> impl Iterator<Item = &String> {
        self.targets
            .executors
            .iter()
            .chain((!self.target.executor_id.is_empty()).then_some(&self.target.executor_id))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRunRequest {
    pub receipt: Receipt,
    pub run_id: String,
    pub source: RunSource,
    pub snapshot: RunSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedRun {
    pub run_id: String,
    pub bundle_digest: String,
    pub definition_id: Option<String>,
    pub revision: Option<u32>,
    pub journal_version: u64,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunStatus {
    Active,
    Completed,
    #[serde(alias = "blocked")]
    Failed,
    Stopped,
    Abandoned,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAttention {
    pub running: u32,
    pub awaiting_decision: u32,
    pub failed: u32,
    pub unknown: u32,
    pub budget_limited: u32,
}

impl RunSummary {
    pub fn stalled(&self) -> bool {
        let a = &self.attention;
        self.status == RunStatus::Active
            && !self.pending_dispatch
            && a.running == 0
            && (a.failed > 0 || a.unknown > 0 || a.budget_limited > 0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetUsage {
    pub launches_used: u32,
    pub launch_limit: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Acknowledged<T> {
    pub result: T,
    pub run: RunSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub id: String,
    pub name: String,
    pub status: RunStatus,
    pub origin: WorkflowRunOrigin,
    pub definition_id: Option<String>,
    pub revision: Option<u32>,
    pub bundle_digest: String,
    pub journal_version: u64,
    pub attention: RunAttention,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_dispatch: bool,
    pub budget: BudgetUsage,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarSnapshot {
    pub revision: u64,
    pub runs: Vec<SidebarRun>,
    pub has_more_terminal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarRun {
    pub is_archived: bool,
    pub run_id: String,
    pub name: String,
    pub status: RunStatus,
    pub origin: WorkflowRunOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_id: Option<String>,
    pub updated_at: String,
    pub journal_version: u64,
    pub attention: RunAttention,
    pub has_unresolved_attempts: bool,
    pub links: Vec<SidebarLink>,
    pub links_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarLink {
    pub operation_id: String,
    pub attempt: u32,
    pub chat_id: String,
    pub attempt_count: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RunTerminal {
    Completed {
        result: Value,
    },
    #[serde(alias = "blocked")]
    Failed {
        diagnostic: WorkflowDiagnostic,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunMark {
    pub actor: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDetail {
    pub approved_scopes: Vec<WorkflowSettings>,
    pub pending_bypass: std::collections::BTreeMap<String, WorkflowSettings>,
    pub summary: RunSummary,
    pub snapshot: RunSnapshot,
    pub terminal: Option<RunTerminal>,
    pub stopped: Option<RunMark>,
    pub abandoned: Option<RunMark>,
    pub archived: Option<RunMark>,
    pub outstanding: RunOutstanding,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOutstanding {
    pub claimed_attempts: u32,
    pub unknown_attempts: u32,
    pub can_archive: bool,
    pub can_abandon: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFilter {
    Unarchived,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewOperation {
    pub id: String,
    pub branch_path: Vec<String>,
    pub sequence: u32,
    pub action_id: String,
    pub occurrence: u32,
    pub kind: WorkflowOperationKind,
    pub intent_digest: String,
    pub data: WorkflowData,
    pub fork_source: Option<String>,
    pub causes: Vec<WorkflowCause>,
    pub source: Option<WorkflowSourceRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimerIntent {
    pub due_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingTimer {
    pub run_id: String,
    pub operation_id: String,
    pub due_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerPage {
    pub items: Vec<PendingTimer>,
    pub next_cursor: Option<PendingTimer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerFireOutcome {
    Fired { version: u64 },
    NotPending,
    NotDue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSubscription {
    pub producer_operation_id: String,
    pub signal_id: String,
    pub subscription_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDelivery {
    pub producer_operation_id: String,
    pub signal_id: String,
    pub item_key: String,
    pub subscription_id: String,
    pub operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalCommit {
    pub expected_version: u64,
    pub operations: Vec<NewOperation>,
    pub subscriptions: Vec<NewSubscription>,
    pub deliveries: Vec<NewDelivery>,
    pub terminal: Option<RunTerminal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommitOutcome {
    Committed { version: u64, admitted: Vec<String> },
    Mismatch { version: u64, operation_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OperationOrigin {
    Program,
    RunOnly,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRecord {
    pub id: String,
    pub origin: OperationOrigin,
    pub branch_path: Vec<String>,
    pub sequence: u32,
    pub action_id: String,
    pub occurrence: u32,
    pub kind: WorkflowOperationKind,
    pub status: WorkflowOperationStatus,
    pub intent_digest: String,
    pub data: WorkflowData,
    pub fork_source: Option<String>,
    pub causes: Vec<WorkflowCause>,
    pub source: Option<WorkflowSourceRef>,
    pub attempts: u32,
    pub result_sequence: Option<u64>,
    pub created_version: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedOperation {
    pub record: OperationRecord,
    pub attempts: Vec<AttemptRecord>,
    pub result: Option<JournalEvent>,
    pub open_signals: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunPageRecord {
    pub detail: RunDetail,
    pub operations: Vec<LinkedOperation>,
    pub pending_decisions: Vec<PendingDecision>,
    pub pending_truncated: bool,
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingDecision {
    pub prompt: Option<String>,
    pub operation_id: String,
    pub branch_path: Vec<String>,
    pub action_id: String,
    pub occurrence: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttemptStatus {
    Claimed,
    Succeeded,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptReservation {
    pub executor_id: String,
    pub chat_id: Option<String>,
    pub request_id: String,
    pub turn_id: String,
    pub client_message_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptRef {
    pub run_id: String,
    pub operation_id: String,
    pub number: u32,
    pub reservation: AttemptReservation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAttemptRef {
    pub run_id: String,
    pub operation_id: String,
    pub number: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceClaimOutcome {
    Claimed(WorkspaceAttemptRef),
    BudgetLimited,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptRecord {
    pub can_retry: bool,
    pub can_abandon: bool,
    pub outstanding_unknown: bool,
    pub turn: Option<WorkflowTurnResult>,
    pub resolved_settings: Option<WorkflowSettings>,
    pub receipt: Option<WorkflowTurnReceipt>,
    pub operation_id: String,
    pub number: u32,
    pub status: AttemptStatus,
    pub reservation: Option<AttemptReservation>,
    pub chat_confirmed: bool,
    pub claimed_at: String,
    pub settled_at: Option<String>,
    pub reason: Option<String>,
    pub late_outcome: Option<AttemptOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimRequest {
    pub run_id: String,
    pub operation_id: String,
    pub reservation: AttemptReservation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ClaimOutcome {
    Claimed { attempt: AttemptRef },
    BudgetLimited { operation_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BudgetProbe {
    Limited {
        operation_id: String,
    },
    Available {
        operation_id: String,
    },
    Moved {
        operation_id: String,
        status: WorkflowOperationStatus,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmLinkRequest {
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub chat_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointRoute {
    pub agent_id: String,
    pub selection: garcon_contract::start_selection::ResolvedModelSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointCapture {
    pub route: Box<CheckpointRoute>,
    pub executor_id: String,
    pub chat_id: String,
    pub view_id: String,
    pub ordinal: u64,
    pub source_turn_id: String,
    pub anchor_ordinal: u64,
    pub agent_ownership_epoch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    pub id: String,
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub capture: CheckpointCapture,
}

#[derive(Debug)]
pub struct CheckpointSource {
    pub checkpoint: Checkpoint,
    pub attempt: Option<AttemptRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Settlement {
    Succeeded {
        result: Value,
        checkpoint: Option<CheckpointCapture>,
    },
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AttemptOutcome {
    Settled { settlement: Settlement },
    Unknown { reason: String },
}

impl AttemptOutcome {
    pub(super) fn settlement(&self) -> Option<&Settlement> {
        match self {
            Self::Settled { settlement } => Some(settlement),
            Self::Unknown { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettleRequest {
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub outcome: AttemptOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileRequest {
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub settlement: Settlement,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceSettlementRequest {
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub result: WorkflowWorkspaceResult,
    pub checkpoint: Option<CheckpointCapture>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SettleOutcome {
    Recorded {
        version: u64,
        checkpoint_id: Option<String>,
    },
    RecordedLate,
    AlreadySettled {
        status: AttemptStatus,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalRequest {
    pub run_id: String,
    pub producer_operation_id: String,
    pub attempt: u32,
    pub signal_id: String,
    pub item_key: String,
    pub data: WorkflowData,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignalBatchRequest {
    pub run_id: String,
    pub producer_operation_id: String,
    pub attempt: u32,
    pub items: Vec<SignalBatchItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignalBatchItem {
    pub signal_id: String,
    pub item_key: String,
    pub data: WorkflowData,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddItemRequest {
    pub receipt: Receipt,
    pub run_id: String,
    pub producer_operation_id: String,
    pub signal_id: String,
    pub item_key: String,
    pub data: WorkflowData,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SignalOutcome {
    Recorded {
        occurrence_id: String,
        sequence: u64,
        version: u64,
    },
    Duplicate {
        occurrence_id: String,
        sequence: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseIntakeRequest {
    pub run_id: String,
    pub producer_operation_id: String,
    pub attempt: u32,
    pub signal_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeClosed {
    pub sequence: u64,
    pub version: u64,
    pub items: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideRequest {
    pub selections: Vec<SelectionBinding>,
    pub bypass_settings: Option<WorkflowSettings>,
    pub approve_bypass: bool,
    pub receipt: Receipt,
    pub run_id: String,
    pub operation_id: String,
    pub choice_id: String,
    pub fields: WorkflowData,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decided {
    pub sequence: u64,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryRequest {
    pub receipt: Receipt,
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryAdmitted {
    pub operation_id: String,
    pub next_attempt: u32,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddOperationRequest {
    pub receipt: Receipt,
    pub run_id: String,
    pub cause_operation_id: String,
    pub operation: NewOperation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationAdded {
    pub operation_id: String,
    pub sequence: u64,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopRequest {
    pub receipt: Receipt,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedRun {
    pub version: u64,
    pub claimed: Vec<AttemptRef>,
    #[serde(default)]
    pub unknown: Vec<AttemptRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbandonRequest {
    pub receipt: Receipt,
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub expected_version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbandonedRun {
    pub version: u64,
    pub claimed: Vec<AttemptRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveRequest {
    pub receipt: Receipt,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedRun {
    pub pending_archive: Option<(String, Vec<String>)>,
    pub archived_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameRunRequest {
    pub receipt: Receipt,
    pub run_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenamedRun {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtendBudgetRequest {
    pub receipt: Receipt,
    pub run_id: String,
    pub expected_version: u64,
    pub budget: RunBudget,
    pub consent: RunConsent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetExtended {
    pub version: u64,
    pub budget: BudgetUsage,
    pub released: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SignalSource {
    Attempt {
        number: u32,
    },
    Manual {
        actor: String,
        producer_attempt: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum JournalEventKind {
    BypassApproved {
        operation_id: String,
        actor: String,
        settings: WorkflowSettings,
    },
    TurnConfirmed {
        operation_id: String,
        attempt: u32,
        receipt: WorkflowTurnReceipt,
    },
    Succeeded {
        operation_id: String,
        attempt: u32,
        result: Value,
        checkpoint_id: Option<String>,
        reconciled: bool,
    },
    Failed {
        turn: Option<WorkflowTurnResult>,
        operation_id: String,
        attempt: u32,
        reason: String,
        reconciled: bool,
    },
    Unknown {
        turn: Option<WorkflowTurnResult>,
        operation_id: String,
        attempt: u32,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_result: Option<WorkflowWorkspaceResult>,
    },
    Decided {
        approve_bypass: bool,
        operation_id: String,
        choice_id: String,
        fields: WorkflowData,
        actor: String,
    },
    TimerFired {
        operation_id: String,
        due_at_ms: i64,
    },
    Signal {
        occurrence_id: String,
        producer_operation_id: String,
        signal_id: String,
        item_key: String,
        data: WorkflowData,
        digest: String,
        source: SignalSource,
    },
    IntakeClosed {
        producer_operation_id: String,
        attempt: u32,
        signal_id: String,
        items: u32,
    },
    RetryAdmitted {
        operation_id: String,
        actor: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approved_command_attempt: Option<u32>,
    },
    OperationAdded {
        operation_id: String,
        cause_operation_id: String,
        actor: String,
    },
    BudgetExtended {
        budget: RunBudget,
        consent: RunConsent,
    },
    Stopped {
        actor: String,
    },
    Abandoned {
        operation_id: String,
        attempt: u32,
        actor: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEvent {
    pub sequence: u64,
    pub version: u64,
    pub at: String,
    pub event: JournalEventKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JournalPage {
    pub version: u64,
    pub events: Vec<JournalEvent>,
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunReferences {
    pub executors: BTreeSet<String>,
    pub api_providers: BTreeSet<String>,
    pub chats: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedJournal {
    pub highest_run_id: u64,
    pub revision: u64,
    pub recovered: Vec<AttemptRef>,
    pub active_run_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDeletion {
    pub receipt: Receipt,
    #[serde(rename = "deletionRunId")]
    pub run_id: String,
    pub children: Option<Vec<String>>,
    #[serde(rename = "pendingArchive", skip_serializing_if = "Option::is_none")]
    pub pending_archive: Option<(String, Vec<String>)>,
    pub completed: bool,
}

impl Receipted for RunDeletion {
    const KIND: ReceiptKind = ReceiptKind::DeleteRun;
}
