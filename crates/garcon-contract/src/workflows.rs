use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;

use crate::chat_modes::{PermissionMode, ThinkingMode};
use crate::request_json::RequestJson;

pub type WorkflowData = BTreeMap<String, Value>;
pub type WorkflowSchema = BTreeMap<String, WorkflowFieldType>;
pub const WORKFLOW_DEFAULT_MAX_OPERATIONS: u32 = 200;

fn read_data<'de, D: Deserializer<'de>>(d: D) -> Result<WorkflowData, D::Error> {
    let record = BTreeMap::<String, RequestJson>::deserialize(d)?;
    if !record.values().all(|v| bounded_depth(v.as_value(), 32)) {
        return Err(D::Error::custom("workflow data exceeds nesting limit"));
    }
    Ok(record
        .into_iter()
        .map(|(k, v)| (k, v.into_value()))
        .collect())
}

fn bounded_depth(value: &Value, remaining: usize) -> bool {
    match value {
        Value::Array(items) => {
            remaining > 0 && items.iter().all(|v| bounded_depth(v, remaining - 1))
        }
        Value::Object(map) => {
            remaining > 0 && map.values().all(|v| bounded_depth(v, remaining - 1))
        }
        _ => true,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowBundle {
    pub entry: String,
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowByteRange {
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSourceRef {
    pub bundle_digest: String,
    pub relative_file: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<WorkflowByteRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDiagnostic {
    pub severity: WorkflowSeverity,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<WorkflowSourceRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowFieldType {
    Text,
    Number,
    Boolean,
    Json,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowChoice {
    pub id: String,
    pub fields: WorkflowSchema,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowActionKind {
    Agent,
    Shell,
    UserDecision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowOperationKind {
    Agent,
    Shell,
    UserDecision,
    Fork,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_mode: Option<ThinkingMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_endpoint_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowAction {
    pub id: String,
    pub kind: WorkflowActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    pub settings: WorkflowSettings,
    pub choices: Vec<WorkflowChoice>,
    pub fork_sources: Vec<String>,
    pub signals: BTreeMap<String, WorkflowSchema>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowProgram {
    pub name: String,
    pub inputs: WorkflowSchema,
    pub actions: Vec<WorkflowAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowValidateRequest {
    pub draft_revision: u32,
    pub bundle: WorkflowBundle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowValidateResponse {
    pub draft_revision: u32,
    pub bundle_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<WorkflowProgram>,
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkflowObservation {
    Agent {
        text: String,
    },
    Shell {
        exit_code: i32,
        output: String,
        complete: bool,
    },
    Decision {
        choice: String,
        #[serde(deserialize_with = "read_data")]
        fields: WorkflowData,
    },
    Signal {
        signal_id: String,
        key: String,
        #[serde(deserialize_with = "read_data")]
        data: WorkflowData,
    },
    Close {
        signal_id: String,
    },
    Failure {
        message: String,
    },
    Unknown {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowFixture {
    pub branch_path: Vec<String>,
    pub action_id: String,
    pub occurrence: u32,
    pub observation: WorkflowObservation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowLimits {
    pub max_operations: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSimulateRequest {
    pub draft_revision: u32,
    pub bundle: WorkflowBundle,
    #[serde(deserialize_with = "read_data")]
    pub inputs: WorkflowData,
    pub scenario: Vec<WorkflowFixture>,
    pub limits: WorkflowLimits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WorkflowCause {
    Entry,
    Completion {
        operation_id: String,
    },
    Choice {
        operation_id: String,
        choice_id: String,
    },
    Signal {
        operation_id: String,
        occurrence_id: String,
        signal_id: String,
        item_key: String,
    },
    Join {
        group_id: String,
        member_refs: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowOperationStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Unknown,
    Stopped,
    BudgetLimited,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowTraceAttempt {
    pub number: u32,
    pub status: WorkflowOperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowTraceOperation {
    pub id: String,
    pub kind: WorkflowOperationKind,
    pub branch_path: Vec<String>,
    pub action_id: String,
    pub occurrence: u32,
    pub status: WorkflowOperationStatus,
    #[serde(deserialize_with = "read_data")]
    pub data: WorkflowData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    pub attempts: Vec<WorkflowTraceAttempt>,
    pub causes: Vec<WorkflowCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<WorkflowSourceRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPendingFixture {
    pub operation_id: String,
    pub branch_path: Vec<String>,
    pub action_id: String,
    pub occurrence: u32,
    pub kind: WorkflowOperationKind,
    pub choices: Vec<WorkflowChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowSimulationKind {
    Simulation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowSimulationStatus {
    AwaitingFixture,
    Completed,
    Failed,
    Unknown,
    BudgetLimited,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowUnusedFixture {
    pub index: u32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSimulateResponse {
    pub kind: WorkflowSimulationKind,
    pub draft_revision: u32,
    pub bundle_digest: String,
    pub scenario_digest: String,
    pub status: WorkflowSimulationStatus,
    pub pending: Vec<WorkflowPendingFixture>,
    pub trace: Vec<WorkflowTraceOperation>,
    pub diagnostics: Vec<WorkflowDiagnostic>,
    pub unused_fixtures: Vec<WorkflowUnusedFixture>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDefinition {
    pub definition_id: String,
    pub name: String,
    pub revision: u32,
    pub bundle_digest: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDefinitionsResponse {
    pub definitions: Vec<WorkflowDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDefinitionResponse {
    pub definition: WorkflowDefinition,
    pub revisions: Vec<WorkflowDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPublishRequest {
    pub request_id: String,
    pub definition_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    pub name: String,
    pub bundle: WorkflowBundle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowBundleResponse {
    pub bundle_digest: String,
    pub bundle: WorkflowBundle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkflowLaunchSource {
    Published {
        definition_id: String,
        revision: u32,
    },
    Draft {
        bundle: WorkflowBundle,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowTarget {
    pub executor_id: String,
    pub project_path: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowBudget {
    pub max_launches: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPreviewRequest {
    pub source: WorkflowLaunchSource,
    pub target: WorkflowTarget,
    #[serde(deserialize_with = "read_data")]
    pub inputs: WorkflowData,
    pub budget: WorkflowBudget,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPreviewAction {
    pub action_id: String,
    pub kind: WorkflowActionKind,
    #[serde(flatten)]
    pub settings: WorkflowSettings,
    pub inherited: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    pub max_activations: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowForkSupport {
    Supported,
    Unverified,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowForkPair {
    pub source_action_id: String,
    pub target_action_id: String,
    pub status: WorkflowForkSupport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPreviewResponse {
    pub preview_digest: String,
    pub bundle_digest: String,
    pub inputs_digest: String,
    pub semantics_version: String,
    pub actions: Vec<WorkflowPreviewAction>,
    pub fork_pairs: Vec<WorkflowForkPair>,
    pub requires_bypass_confirmation: bool,
    pub budget: WorkflowBudget,
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowStartRequest {
    pub source: WorkflowLaunchSource,
    pub target: WorkflowTarget,
    #[serde(deserialize_with = "read_data")]
    pub inputs: WorkflowData,
    pub budget: WorkflowBudget,
    pub request_id: String,
    pub preview_digest: String,
    pub confirm_bypass: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowRunStatus {
    Running,
    AwaitingDecision,
    NeedsAttention,
    Completed,
    Failed,
    Stopped,
    Abandoned,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRun {
    pub run_id: String,
    pub name: String,
    pub status: WorkflowRunStatus,
    pub archived: bool,
    pub bundle_digest: String,
    pub journal_version: crate::js_safe_u64::JsSafeU64,
    pub is_draft_test: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunResponse {
    pub run: WorkflowRun,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunsResponse {
    pub runs: Vec<WorkflowRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunDetail {
    pub run: WorkflowRun,
    #[serde(deserialize_with = "read_data")]
    pub inputs: WorkflowData,
    pub trace: Vec<WorkflowTraceOperation>,
    pub pending: Vec<WorkflowPendingFixture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunCommand {
    pub request_id: String,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDecideRequest {
    pub request_id: String,
    pub run_id: String,
    pub operation_id: String,
    pub choice: String,
    #[serde(deserialize_with = "read_data")]
    pub fields: WorkflowData,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowItemRequest {
    pub request_id: String,
    pub run_id: String,
    pub producer_operation_id: String,
    pub signal_id: String,
    pub key: String,
    #[serde(deserialize_with = "read_data")]
    pub data: WorkflowData,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowAddOperationRequest {
    pub request_id: String,
    pub run_id: String,
    pub cause_operation_id: String,
    pub action_id: String,
    #[serde(deserialize_with = "read_data")]
    pub data: WorkflowData,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRetryRequest {
    pub request_id: String,
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowAbandonRequest {
    pub request_id: String,
    pub run_id: String,
    pub operation_id: String,
    pub attempt: u32,
    pub journal_version: crate::js_safe_u64::JsSafeU64,
    #[serde(deserialize_with = "explicit_confirmation")]
    pub confirm: bool,
}

fn explicit_confirmation<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    bool::deserialize(d)?
        .then_some(true)
        .ok_or_else(|| D::Error::custom("explicit confirmation required"))
}
