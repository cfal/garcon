use std::collections::{BTreeMap, HashSet};
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::chat_id::ChatId;
use crate::chat_modes::{PermissionMode, ThinkingMode};
use crate::request_json::RequestJson;
use crate::script_permissions::ScriptLimit;
use crate::workflow_workspace::{WorkflowChatAddress, WorkflowWorkspaceResult};

pub mod calls;
pub mod identity;
mod record_validation;
mod records;
mod sidebar;

pub use record_validation::{
    WORKFLOW_DATA_MAX_DEPTH, WorkflowFieldError, WorkflowFieldProblem, check_workflow_record,
    field_type_name, validate_workflow_decision, workflow_decision_choice, workflow_record_errors,
};
pub use records::{
    WorkflowDelivery, WorkflowFieldType, WorkflowModelSpec, WorkflowProjectSpec,
    WorkflowTurnDisposition, WorkflowTurnKind, WorkflowTurnReceipt, WorkflowTurnResult,
    WorkflowTurnStatus,
};
pub use sidebar::{
    SidebarAttemptLink, WorkflowSidebarAttention, WorkflowSidebarRun,
    validate_workflow_sidebar_runs,
};

pub type WorkflowData = BTreeMap<String, Value>;
pub type WorkflowSchema = BTreeMap<String, WorkflowFieldType>;
pub const WORKFLOW_FIELDS_CHOICE_ID: &str = "";
pub const WORKFLOW_MAX_BUNDLE_FILES: usize = 64;
pub const WORKFLOW_MAX_BUNDLE_PATH_BYTES: usize = 512;
pub const WORKFLOW_MAX_NAME_BYTES: usize = 512;
pub const WORKFLOW_MAX_BUNDLE_BYTES: usize = 1024 * 1024;
pub const WORKFLOW_BRANCH_MEMBER_MAX_BYTES: usize = 64;
pub const WORKFLOW_INPUT_JSON_MAX_BYTES: usize = 16 * 1024;
pub const WORKFLOW_SHELL_OUTPUT_MAX_BYTES: usize = 64 * 1024;
pub const WORKFLOW_SHELL_OUTPUT_JSON_MAX_BYTES: usize = 192 * 1024;
pub const WORKFLOW_MAX_PENDING_BYTES: usize = 2 << 20;
pub const WORKFLOW_PENDING_ENTRY_BYTES: usize = 256;
pub const WORKFLOW_TIMER_ACTION_ID: &str = "wf:sleep_until";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowBrowserActor<'a> {
    Local,
    Account(&'a str),
}

impl<'a> WorkflowBrowserActor<'a> {
    const LOCAL: &'static str = "browser:local";
    const ACCOUNT_PREFIX: &'static str = "account:";

    pub fn parse(value: &'a str) -> Option<Self> {
        if value == Self::LOCAL {
            Some(Self::Local)
        } else {
            value.strip_prefix(Self::ACCOUNT_PREFIX).map(Self::Account)
        }
    }
}

impl fmt::Display for WorkflowBrowserActor<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str(Self::LOCAL),
            Self::Account(key) => write!(f, "{}{key}", Self::ACCOUNT_PREFIX),
        }
    }
}

pub fn is_workflow_run_id(value: &str) -> bool {
    crate::chat_id::ChatId::parse_str(value).is_ok()
}

pub fn workflow_due_at_ms(instant: &str) -> Option<i64> {
    if instant.len() > 40
        || instant
            .split_once('.')
            .is_some_and(|(_, tail)| tail.bytes().take_while(u8::is_ascii_digit).count() > 3)
    {
        return None;
    }
    garcon_js::clock::parse_iso_timestamp(instant)
}

pub fn workflow_json_digest(mut value: Value) -> String {
    value.sort_all_objects();
    format!("sha256:{:x}", Sha256::digest(value.to_string().as_bytes()))
}

pub fn workflow_data_json(data: &WorkflowData) -> String {
    let mut value = Value::Object(data.clone().into_iter().collect());
    value.sort_all_objects();
    value.to_string()
}

pub fn workflow_data_digest(data: &WorkflowData) -> String {
    format!(
        "sha256:{:x}",
        Sha256::digest(workflow_data_json(data).as_bytes())
    )
}

pub(crate) fn read_data<'de, D: Deserializer<'de>>(d: D) -> Result<WorkflowData, D::Error> {
    let record = BTreeMap::<String, RequestJson>::deserialize(d)?;
    if !record
        .values()
        .all(|v| bounded_depth(v.as_value(), WORKFLOW_DATA_MAX_DEPTH))
    {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkflowSemanticsVersion {
    #[serde(rename = "garcon-workflows/5 monty-1.7.0")]
    Monty,
}

impl WorkflowSemanticsVersion {
    pub fn from_tag(tag: &str) -> Option<Self> {
        (tag == Self::Monty.as_str()).then_some(Self::Monty)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Monty => "garcon-workflows/5 monty-1.7.0",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_spec: Option<WorkflowModelSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_spec: Option<WorkflowProjectSpec>,
    #[serde(
        default,
        deserialize_with = "read_data",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub input_defaults: WorkflowData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_permissions: Option<ScriptLimit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowBundle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_defaults: Option<WorkflowRunDefaults>,
    pub entry: String,
    pub files: BTreeMap<String, String>,
    pub semantics_version: WorkflowSemanticsVersion,
}

impl WorkflowBundle {
    pub fn byte_len(&self) -> usize {
        self.files
            .iter()
            .map(|(path, text)| path.len() + text.len())
            .sum::<usize>()
            + self
                .run_defaults
                .as_ref()
                .map_or(0, |defaults| serde_json::json!(defaults).to_string().len())
    }

    pub fn digest(&self) -> String {
        let files: BTreeMap<_, _> = self
            .files
            .iter()
            .map(|(path, source)| {
                (
                    path,
                    format!("sha256:{:x}", Sha256::digest(source.as_bytes())),
                )
            })
            .collect();
        let mut manifest = serde_json::json!({
            "entry": self.entry,
            "files": files,
            "semanticsVersion": self.semantics_version,
        });
        if let Some(defaults) = &self.run_defaults {
            manifest["runDefaults"] = serde_json::json!(defaults);
        }
        format!(
            "sha256:{:x}",
            Sha256::digest(manifest.to_string().as_bytes())
        )
    }
}

pub fn validate_workflow_relative_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() || path.len() > WORKFLOW_MAX_BUNDLE_PATH_BYTES {
        return Err("must be nonempty and within the workflow path byte limit");
    }
    if path
        .chars()
        .any(|c| c.is_control() || matches!(c, '\\' | ':'))
    {
        return Err("contains a backslash, colon or control character");
    }
    if path
        .split('/')
        .any(|s| s.is_empty() || matches!(s, "." | ".."))
    {
        return Err("must be relative with no empty, . or .. segments");
    }
    Ok(())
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowChoice {
    pub id: String,
    #[serde(default)]
    pub fields: WorkflowSchema,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowActionKind {
    Agent,
    Shell,
    UserDecision,
    GetTurn,
    ResumeAgent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowOperationKind {
    Agent,
    #[serde(rename = "start-agent")]
    StartAgent,
    Shell,
    UserDecision,
    GetTurn,
    ResumeAgent,
    Fork,
    Timer,
    Workspace,
}

impl WorkflowOperationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::StartAgent => "start-agent",
            Self::Shell => "shell",
            Self::GetTurn => "get_turn",
            Self::ResumeAgent => "resume_agent",
            Self::UserDecision => "user_decision",
            Self::Fork => "fork",
            Self::Timer => "timer",
            Self::Workspace => "workspace",
        }
    }

    pub fn launches(self) -> bool {
        matches!(
            self,
            Self::Agent | Self::StartAgent | Self::Shell | Self::Fork | Self::ResumeAgent
        )
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSettings {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherits_model: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherits_project: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dynamic_model: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dynamic_project: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_revision: Option<i64>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_permissions: Option<ScriptLimit>,
}

impl WorkflowSettings {
    pub fn same_destination_within_permissions(&self, current: &Self) -> bool {
        let mut ceiling = self.clone();
        if let Some(limit) = &self.script_permissions
            && !current
                .script_permissions
                .as_ref()
                .is_some_and(|request| limit.covers(request))
        {
            return false;
        }
        ceiling
            .script_permissions
            .clone_from(&current.script_permissions);
        &ceiling == current
    }

    pub fn covers_bypass(&self, current: &Self) -> bool {
        current
            .permission_mode
            .is_some_and(PermissionMode::is_bypass)
            && !current.dynamic_model
            && !current.dynamic_project
            && current.executor_id.is_some()
            && current.project_path.is_some()
            && current.agent_id.is_some()
            && current.model.is_some()
            && (current.api_provider_id.is_none() || current.provider_revision.is_some())
            && self.same_destination_within_permissions(current)
    }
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
    pub signals: BTreeMap<String, WorkflowSchema>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<WorkflowSourceRef>,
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
    Receipt {
        receipt: WorkflowTurnReceipt,
    },
    Turn {
        result: WorkflowTurnResult,
    },
    Refused {
        message: String,
    },
    Agent {
        text: String,
    },
    AgentStarted {},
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
    TimerFired {
        due_at_ms: i64,
    },
    Workspace {
        result: WorkflowWorkspaceResult<WorkflowChatAddress>,
    },
    Failure {
        message: String,
    },
    Unknown {
        message: String,
    },
    Stopped {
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

impl WorkflowOperationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Stopped => "stopped",
            Self::BudgetLimited => "budget-limited",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowTraceAttempt {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_retry: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_abandon: bool,
    pub number: u32,
    pub status: WorkflowOperationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outstanding_unknown: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowTraceOperation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_settings: Option<WorkflowSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<WorkflowTurnReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<WorkflowTurnResult>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_bypass: Option<WorkflowSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub operation_id: String,
    pub branch_path: Vec<String>,
    pub action_id: String,
    pub occurrence: u32,
    pub kind: WorkflowOperationKind,
    pub choices: Vec<WorkflowChoice>,
    pub accepts: Vec<WorkflowObservationKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowObservationKind {
    Receipt,
    Turn,
    Refused,
    Agent,
    AgentStarted,
    Shell,
    Decision,
    Signal,
    Close,
    TimerFired,
    Workspace,
    Failure,
    Unknown,
    Stopped,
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
    Error,
    Cancelled,
    Stopped,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_by_chat_id: Option<String>,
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
}

pub(crate) fn browser_target<'de, D: Deserializer<'de>>(d: D) -> Result<WorkflowTarget, D::Error> {
    let target = WorkflowTarget::deserialize(d)?;
    if target.permission_mode.is_some() || target.script_permissions.is_some() {
        return Err(D::Error::custom(
            "Only a chat workflow can set permission defaults.",
        ));
    }
    Ok(target)
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowTarget {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::command_request_validation::present"
    )]
    pub permission_mode: Option<PermissionMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::command_request_validation::present"
    )]
    pub script_permissions: Option<ScriptLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_spec: Option<WorkflowModelSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_spec: Option<WorkflowProjectSpec>,
    pub executor_id: String,
    pub project_path: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowBudget {
    #[serde(
        default = "unlimited_launches",
        deserialize_with = "read_launch_limit",
        skip_serializing_if = "is_unlimited"
    )]
    pub max_launches: u32,
}

fn read_launch_limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    std::num::NonZeroU32::deserialize(deserializer).map(std::num::NonZeroU32::get)
}

fn unlimited_launches() -> u32 {
    u32::MAX
}

fn is_unlimited(value: &u32) -> bool {
    *value == u32::MAX
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPreviewRequest {
    pub source: WorkflowLaunchSource,
    #[serde(deserialize_with = "crate::workflows::browser_target")]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_point_fork: Option<bool>,
}

fn read_semantics_tag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(WorkflowSemanticsVersion::deserialize(deserializer)?
        .as_str()
        .to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowControllerScope {
    Workspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowControllerCapability {
    ListChats,
    CaptureCheckpoint,
    SearchTranscripts,
    ReadChat,
    ResumeAgent,
    StopAgent,
    TicketRead,
    TicketWrite,
    SchedulePrompt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowControllerActions {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<WorkflowControllerCapability>,
    pub scope: WorkflowControllerScope,
    pub capabilities: Vec<WorkflowControllerCapability>,
}

impl WorkflowControllerActions {
    pub fn workspace() -> Self {
        use WorkflowControllerCapability as Capability;
        Self {
            used: Vec::new(),
            scope: WorkflowControllerScope::Workspace,
            capabilities: vec![
                Capability::ListChats,
                Capability::CaptureCheckpoint,
                Capability::SearchTranscripts,
                Capability::ReadChat,
                Capability::ResumeAgent,
                Capability::StopAgent,
                Capability::TicketRead,
                Capability::TicketWrite,
                Capability::SchedulePrompt,
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPreviewResponse {
    pub controller_actions: WorkflowControllerActions,
    pub preview_digest: String,
    pub bundle_digest: String,
    pub inputs_digest: String,
    #[serde(deserialize_with = "read_semantics_tag")]
    pub semantics_version: String,
    pub actions: Vec<WorkflowPreviewAction>,
    pub requires_bypass_confirmation: bool,
    pub budget: WorkflowBudget,
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowStartRequest {
    pub source: WorkflowLaunchSource,
    #[serde(deserialize_with = "crate::workflows::browser_target")]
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

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WorkflowRunOrigin {
    #[default]
    Manual,
    Chat {
        chat_id: ChatId,
    },
    Schedule {
        schedule_id: String,
        slot_utc: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkflowRunOriginFields {
    kind: String,
    #[serde(default, deserialize_with = "present_string")]
    chat_id: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    schedule_id: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    slot_utc: Option<String>,
}

fn present_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

impl<'de> Deserialize<'de> for WorkflowRunOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OriginObject;

        impl<'de> serde::de::Visitor<'de> for OriginObject {
            type Value = WorkflowRunOrigin;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a workflow run origin object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                let fields = WorkflowRunOriginFields::deserialize(
                    serde::de::value::MapAccessDeserializer::new(map),
                )?;
                WorkflowRunOrigin::try_from(fields).map_err(A::Error::custom)
            }
        }

        deserializer.deserialize_struct(
            "WorkflowRunOrigin",
            &["kind", "chatId", "scheduleId", "slotUtc"],
            OriginObject,
        )
    }
}

impl TryFrom<WorkflowRunOriginFields> for WorkflowRunOrigin {
    type Error = &'static str;

    fn try_from(fields: WorkflowRunOriginFields) -> Result<Self, Self::Error> {
        let WorkflowRunOriginFields {
            kind,
            chat_id,
            schedule_id,
            slot_utc,
        } = fields;
        let has_schedule = schedule_id.is_some() || slot_utc.is_some();
        match kind.as_str() {
            "manual" if !has_schedule && chat_id.is_none() => Ok(Self::Manual),
            "chat" if !has_schedule => Ok(Self::Chat {
                chat_id: ChatId::parse_str(&chat_id.ok_or("chat origin requires chatId")?)
                    .map_err(|_| "invalid origin chatId")?,
            }),
            "schedule" if chat_id.is_none() => Ok(Self::Schedule {
                schedule_id: schedule_id.ok_or("schedule origin requires scheduleId")?,
                slot_utc: slot_utc.ok_or("schedule origin requires slotUtc")?,
            }),
            "manual" | "chat" | "schedule" => Err("unexpected workflow run origin field"),
            _ => Err("unknown workflow run origin kind"),
        }
    }
}

impl WorkflowRunOrigin {
    pub const fn kind(&self) -> WorkflowRunOriginKind {
        match self {
            Self::Manual => WorkflowRunOriginKind::Manual,
            Self::Chat { .. } => WorkflowRunOriginKind::Chat,
            Self::Schedule { .. } => WorkflowRunOriginKind::Schedule,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowRunOriginKind {
    Manual,
    Chat,
    Schedule,
}

impl WorkflowRunOriginKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Chat => "chat",
            Self::Schedule => "schedule",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPublishedIdentity {
    pub definition_id: String,
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRun {
    pub run_id: String,
    pub name: String,
    pub status: WorkflowRunStatus,
    pub origin: WorkflowRunOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<WorkflowPublishedIdentity>,
    pub archived: bool,
    pub bundle_digest: String,
    pub journal_version: crate::js_safe_u64::JsSafeU64,
    pub is_unsaved: bool,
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
    pub launch_target: WorkflowTarget,
    pub launch_budget: WorkflowBudget,
    pub budget: WorkflowBudgetUsage,
    pub outstanding: WorkflowRunOutstanding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<WorkflowDiagnostic>,
    #[serde(deserialize_with = "read_data")]
    pub inputs: WorkflowData,
    pub trace: Vec<WorkflowTraceOperation>,
    pub pending: Vec<WorkflowPendingFixture>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<WorkflowRunAdditions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunOutstanding {
    pub claimed_attempts: u32,
    pub unknown_attempts: u32,
    pub can_archive: bool,
    pub can_abandon: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunAdditions {
    pub action_ids: Vec<String>,
    pub open_signals: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowBudgetUsage {
    pub launches_used: u32,
    pub max_launches: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowBudgetPreviewRequest {
    pub run_id: String,
    pub journal_version: crate::js_safe_u64::JsSafeU64,
    pub budget: WorkflowBudget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowExtendBudgetRequest {
    pub request_id: String,
    pub run_id: String,
    pub journal_version: crate::js_safe_u64::JsSafeU64,
    pub budget: WorkflowBudget,
    pub preview_digest: String,
    pub confirm_bypass: bool,
}

fn unique_chat_ids(ids: &[ChatId]) -> Result<HashSet<&ChatId>, &'static str> {
    let mut seen = HashSet::with_capacity(ids.len());
    for id in ids {
        if !seen.insert(id) {
            return Err("duplicate chat ID");
        }
    }
    Ok(seen)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDeleteRunRequest {
    pub request_id: String,
    pub run_id: String,
    #[serde(
        serialize_with = "serialize_unique_chat_ids",
        deserialize_with = "deserialize_unique_chat_ids"
    )]
    pub expected_child_chat_ids: Vec<ChatId>,
}

fn serialize_unique_chat_ids<S: Serializer>(
    ids: &[ChatId],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    unique_chat_ids(ids).map_err(serde::ser::Error::custom)?;
    ids.serialize(serializer)
}

fn deserialize_unique_chat_ids<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ChatId>, D::Error> {
    let ids = Vec::<ChatId>::deserialize(deserializer)?;
    unique_chat_ids(&ids).map_err(D::Error::custom)?;
    Ok(ids)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDeleteDefinitionRequest {
    pub request_id: String,
    pub expected_head: u32,
    pub definition_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRunCommand {
    pub request_id: String,
    pub run_id: String,
}

pub fn validate_workflow_run_name(name: &str) -> Result<(), &'static str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > WORKFLOW_MAX_NAME_BYTES {
        return Err("name must be 1 to 512 bytes.");
    }
    Ok(())
}

fn read_workflow_run_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let name = String::deserialize(deserializer)?;
    validate_workflow_run_name(&name).map_err(D::Error::custom)?;
    Ok(name)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowRenameRunRequest {
    pub request_id: String,
    pub run_id: String,
    #[serde(deserialize_with = "read_workflow_run_name")]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowDecideRequest {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approve_bypass: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass_settings: Option<WorkflowSettings>,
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn turn_disposition_covers_every_status_and_check_mode() {
        use WorkflowTurnDisposition::{Failed, Return, Unknown};
        use WorkflowTurnStatus as Status;

        for (status, unchecked, checked) in [
            (Status::Running, Return, Return),
            (Status::Completed, Return, Return),
            (Status::Failed, Return, Failed),
            (Status::Interrupted, Return, Failed),
            (Status::Unknown, Return, Unknown),
        ] {
            assert_eq!(status.disposition(false), unchecked, "unchecked {status:?}");
            assert_eq!(status.disposition(true), checked, "checked {status:?}");
        }
    }

    #[test]
    fn permission_defaults_are_only_accepted_for_internal_targets() {
        use crate::scheduled_prompts::WorkflowScheduleConfig;
        let target = json!({"executorId":"local","agentId":"a","projectPath":"/p"});
        let mut preview = json!({"source":{"published":{"definitionId":"example","revision":1}},"target":target,"inputs":{},"budget":{}});
        let mut schedule = json!({"definitionId":"example","revision":1,"target":target,"inputs":{},"budget":{},"schedule":{"type":"once","runAtUtc":"2030-01-01T00:00:00Z"},"maxFirings":1});
        serde_json::from_value::<WorkflowScheduleConfig>(schedule.clone()).unwrap();
        serde_json::from_value::<WorkflowPreviewRequest>(preview.clone()).unwrap();
        let mut start = preview.clone();
        start["requestId"] = json!("start");
        start["previewDigest"] = json!("digest");
        start["confirmBypass"] = json!(false);
        serde_json::from_value::<WorkflowStartRequest>(start.clone()).unwrap();
        for (name, value) in [
            ("permissionMode", json!("bypassPermissions")),
            (
                "scriptPermissions",
                json!(ScriptLimit::Preset(
                    crate::script_permissions::ScriptPreset::Standard
                )),
            ),
        ] {
            let mut internal = target.clone();
            internal[name] = value;
            assert!(serde_json::from_value::<WorkflowTarget>(internal.clone()).is_ok());
            schedule["target"] = internal.clone();
            start["target"] = internal.clone();
            assert!(serde_json::from_value::<WorkflowStartRequest>(start.clone()).is_err());
            preview["target"] = internal;
            assert!(serde_json::from_value::<WorkflowScheduleConfig>(schedule.clone()).is_err());
            assert!(serde_json::from_value::<WorkflowPreviewRequest>(preview.clone()).is_err());
        }
    }

    #[test]
    fn workflow_target_accepts_model_spec_and_rejects_legacy_selection() {
        let mut target = json!({"executorId":"remote","agentId":"chosen","projectPath":"/project"});
        let selection = json!({"model":"m","apiProviderId":"provider","modelEndpointId":"endpoint","thinkingMode":"high"});
        for with_spec in [false, true] {
            if with_spec {
                target["modelSpec"] = selection.clone();
                target["modelSpec"]["kind"] = json!("model");
                target["modelSpec"]["executorId"] = json!("remote");
                target["modelSpec"]["agentId"] = json!("chosen");
            }
            assert_eq!(
                json!(serde_json::from_value::<WorkflowTarget>(target.clone()).unwrap()),
                target
            );
            for legacy in [selection.clone(), json!(null)] {
                let mut invalid = target.clone();
                invalid["modelSelection"] = legacy;
                let error = serde_json::from_value::<WorkflowTarget>(invalid).unwrap_err();
                assert!(error.to_string().contains("unknown field `modelSelection`"));
            }
        }
        for forbidden in ["permissionMode", "scriptPermissions"] {
            let mut invalid = target.clone();
            invalid["modelSpec"][forbidden] = json!("bypassPermissions");
            assert!(serde_json::from_value::<WorkflowTarget>(invalid).is_err());
        }
    }

    #[test]
    fn workflow_launch_limits_are_optional_and_positive() {
        let unlimited: WorkflowBudget = serde_json::from_value(json!({})).unwrap();
        assert_eq!(unlimited.max_launches, u32::MAX);
        assert_eq!(json!(unlimited), json!({}));
        for value in [
            json!(0),
            json!(-1),
            json!(1.5),
            Value::Null,
            json!(4294967296u64),
        ] {
            assert!(
                serde_json::from_value::<WorkflowBudget>(json!({"maxLaunches":value})).is_err()
            );
        }
        let explicit: WorkflowBudget =
            serde_json::from_value(json!({"maxLaunches": 10_001})).unwrap();
        assert_eq!(explicit.max_launches, 10_001);
    }

    #[test]
    fn workflow_browser_actor_round_trips_the_spelling_without_validating_the_key() {
        for (text, actor) in [
            ("browser:local", WorkflowBrowserActor::Local),
            ("account:owner", WorkflowBrowserActor::Account("owner")),
            ("account:", WorkflowBrowserActor::Account("")),
            ("account: \t", WorkflowBrowserActor::Account(" \t")),
        ] {
            assert_eq!(WorkflowBrowserActor::parse(text), Some(actor));
            assert_eq!(actor.to_string(), text);
        }
        for text in [
            "browser:local ",
            "browser:remote",
            "executor:local",
            "Account:owner",
        ] {
            assert_eq!(WorkflowBrowserActor::parse(text), None);
        }
    }

    #[test]
    fn workflow_operation_codes_match_serde_and_keep_their_spellings() {
        use WorkflowOperationKind as Kind;
        use WorkflowOperationStatus as Status;

        for (kind, code) in [
            (Kind::Agent, "agent"),
            (Kind::StartAgent, "start-agent"),
            (Kind::Shell, "shell"),
            (Kind::UserDecision, "user_decision"),
            (Kind::Fork, "fork"),
            (Kind::Timer, "timer"),
            (Kind::Workspace, "workspace"),
        ] {
            assert_eq!(kind.as_str(), code);
            assert_eq!(serde_json::to_value(kind).unwrap(), json!(code));
            assert_eq!(serde_json::from_value::<Kind>(json!(code)).unwrap(), kind);
        }
        for (status, code) in [
            (Status::Pending, "pending"),
            (Status::Running, "running"),
            (Status::Completed, "completed"),
            (Status::Failed, "failed"),
            (Status::Unknown, "unknown"),
            (Status::Stopped, "stopped"),
            (Status::BudgetLimited, "budget-limited"),
        ] {
            assert_eq!(status.as_str(), code);
            assert_eq!(serde_json::to_value(status).unwrap(), json!(code));
            assert_eq!(
                serde_json::from_value::<Status>(json!(code)).unwrap(),
                status
            );
        }
    }

    #[test]
    fn deleting_a_run_requires_its_unique_confirmed_owned_chats() {
        let mut body =
            json!({"requestId":"delete", "runId":"1783725900001111", "expectedChildChatIds":[]});
        let request: WorkflowDeleteRunRequest = crate::strict_json::decode(&body).unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), body);
        for field in ["requestId", "runId", "expectedChildChatIds"] {
            let mut missing = body.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(
                crate::strict_json::decode::<WorkflowDeleteRunRequest>(&missing).is_err(),
                "{field}"
            );
        }
        for (field, value) in [
            ("expectedChildChatIds", Value::Null),
            ("expectedChildChatIds", json!("1783725900000123")),
            ("expectedChildChatIds", json!(["invalid"])),
            (
                "expectedChildChatIds",
                json!(["1783725900000123", "1783725900000123"]),
            ),
            ("deleteChildChats", json!(true)),
            ("deleteChildChats", json!(false)),
            ("deleteChildren", json!(true)),
        ] {
            let mut invalid = body.clone();
            invalid[field] = value;
            assert!(
                crate::strict_json::decode::<WorkflowDeleteRunRequest>(&invalid).is_err(),
                "{field}"
            );
        }
        body["expectedChildChatIds"] = json!(["1783725900000123", "1783725900000456"]);
        let mut request: WorkflowDeleteRunRequest = crate::strict_json::decode(&body).unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), body);
        request
            .expected_child_chat_ids
            .push(request.expected_child_chat_ids[0].clone());
        assert!(serde_json::to_value(request).is_err());
    }

    #[test]
    fn run_rename_requires_bounded_name_and_exact_fields() {
        let mut body =
            json!({"requestId":"rename","runId":"1783725900001111","name":"Review pass"});
        let request: WorkflowRenameRunRequest = crate::strict_json::decode(&body).unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), body);
        for field in ["requestId", "runId", "name"] {
            let mut missing = body.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(crate::strict_json::decode::<WorkflowRenameRunRequest>(&missing).is_err());
        }
        for (field, value) in [
            ("name", Value::Null),
            ("name", json!(7)),
            ("name", json!("")),
            ("name", json!(" \t\n\u{00a0}")),
            ("name", json!("é".repeat(257))),
            ("name", json!("x".repeat(513))),
            ("requestId", Value::Null),
            ("runId", json!(42)),
            ("title", json!("other")),
            ("expectedChildChatIds", json!([])),
        ] {
            let mut invalid = body.clone();
            invalid[field] = value;
            assert!(crate::strict_json::decode::<WorkflowRenameRunRequest>(&invalid).is_err());
        }
        for valid in ["é".repeat(256), "x".repeat(512), "  padded  ".to_owned()] {
            body["name"] = json!(valid);
            let decoded: WorkflowRenameRunRequest = crate::strict_json::decode(&body).unwrap();
            assert_eq!(decoded.name, valid);
        }
        let rejected = serde_json::from_value::<WorkflowRenameRunRequest>(
            json!({"requestId":"r","runId":"id","name":"é".repeat(257)}),
        )
        .unwrap_err();
        assert!(!rejected.to_string().contains('é'));
    }

    #[test]
    fn workflow_run_ids_use_epoch_microseconds() {
        assert!(is_workflow_run_id("1783725900000001"));
        assert!(!is_workflow_run_id("run-0123456789abcdef0123456789abcdef"));
        assert!(!is_workflow_run_id("00000000-0000-0000-0000-000000000000"));
        assert!(!is_workflow_run_id("run-synthetic"));
    }

    #[test]
    fn signal_identity_ignores_nested_object_order_but_not_array_order() {
        let payload = |item| WorkflowData::from([("item".to_owned(), item)]);
        let original = workflow_data_digest(&payload(json!({"b":2,"a":[{"y":1,"x":0},3]})));
        assert_eq!(
            original,
            workflow_data_digest(&payload(json!({"a":[{"x":0,"y":1},3],"b":2})))
        );
        assert_ne!(
            original,
            workflow_data_digest(&payload(json!({"a":[3,{"x":0,"y":1}],"b":2})))
        );
    }

    #[test]
    fn bundle_identity_pins_entry_path_and_original_source_bytes() {
        let mut bundle = WorkflowBundle {
            run_defaults: None,
            entry: "draft.py".into(),
            semantics_version: WorkflowSemanticsVersion::Monty,
            files: BTreeMap::from([
                ("input.txt".into(), "topic".into()),
                ("draft.py".into(), "x = 2\r\n".into()),
            ]),
        };
        let pinned = bundle.digest();
        assert_eq!(
            pinned,
            "sha256:bf102ba68473db9a6e5335135546594067b29e3448028d88e8b7210b11cc88c4"
        );
        bundle.files.insert("draft.py".into(), "x = 2\n".into());
        assert_ne!(pinned, bundle.digest());
        for invalid in [
            "",
            "/a.py",
            "x/../a.py",
            "./a.py",
            "a//b",
            "C:/a.py",
            "a\\b",
            "a\0b",
        ] {
            assert!(validate_workflow_relative_path(invalid).is_err());
        }
        assert!(validate_workflow_relative_path("lib/review.py").is_ok());
    }

    #[test]
    fn preview_requires_the_exact_bundle_semantics() {
        let mut response = json!({
            "controllerActions": WorkflowControllerActions::workspace(),
            "previewDigest": "preview", "bundleDigest": "bundle", "inputsDigest": "inputs",
            "actions": [], "requiresBypassConfirmation": false,
            "budget": {"maxLaunches": 1}, "diagnostics": []
        });
        assert!(serde_json::from_value::<WorkflowPreviewResponse>(response.clone()).is_err());
        response["semanticsVersion"] = json!("unknown");
        assert!(serde_json::from_value::<WorkflowPreviewResponse>(response.clone()).is_err());
        response["semanticsVersion"] = json!(WorkflowSemanticsVersion::Monty);
        let preview: WorkflowPreviewResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(serde_json::to_value(preview).unwrap(), response);
        response
            .as_object_mut()
            .unwrap()
            .remove("controllerActions");
        assert!(serde_json::from_value::<WorkflowPreviewResponse>(response).is_err());
    }

    #[test]
    fn bundle_semantics_require_exact_tag() {
        let original = json!({"entry": "main.py", "files": {"main.py": "x = 1"}});
        assert!(serde_json::from_value::<WorkflowBundle>(original.clone()).is_err());

        let mut explicit = original.clone();
        explicit["semanticsVersion"] = json!(WorkflowSemanticsVersion::Monty.as_str());
        let versioned: WorkflowBundle = serde_json::from_value(explicit.clone()).unwrap();
        assert_eq!(versioned.semantics_version, WorkflowSemanticsVersion::Monty);
        assert_eq!(serde_json::to_value(&versioned).unwrap(), explicit);

        explicit["semanticsVersion"] = json!("unknown");
        assert!(serde_json::from_value::<WorkflowBundle>(explicit).is_err());
    }

    #[test]
    fn fixtures_name_one_observation_without_live_identity_fields() {
        let valid = json!({
            "draftRevision": 9, "bundle": {"semanticsVersion":"garcon-workflows/5 monty-1.7.0","entry": "main.py", "files": {"main.py": "x = 1"}},
            "inputs": {}, "limits": {"maxOperations": 5}, "scenario": [{
                "actionId": "check", "occurrence": 1, "branchPath": ["docs"],
                "observation": {"decision": {"choice":"accept","fields":{"labels":["a","b"]}}}
            }]
        });
        let typed: WorkflowSimulateRequest = serde_json::from_value(valid.clone()).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), valid);
        for invalid in [
            json!({"agent": {"text": "done", "checkpoint": "live-checkpoint"}}),
            json!({"agent": {"text": "ok"}, "close": {"signalId": "done"}}),
            json!({"decision": {"choice": "x", "fields": [true]}}),
            json!({"shell": {"exitCode": "0", "output": "", "complete": true}}),
        ] {
            let mut request = valid.clone();
            request["scenario"][0]["observation"] = invalid;
            assert!(serde_json::from_value::<WorkflowSimulateRequest>(request).is_err());
        }
    }

    #[test]
    fn nested_workflow_inputs_are_bounded_before_leaving_the_request_boundary() {
        let mut input = json!("leaf");
        for _ in 0..40 {
            input = json!([input]);
        }
        let body = json!({
            "source": {"published": {"definitionId": "doc", "revision": 1}},
            "inputs": {"deep": input}, "target": {"executorId":"remote","projectPath":"/work","agentId":"claude"},
            "budget": {"maxLaunches": 3}
        });
        assert!(serde_json::from_value::<WorkflowPreviewRequest>(body).is_err());
    }

    #[test]
    fn run_additions_are_optional_on_run_detail() {
        let detail = json!({
            "run": {"runId": "run", "name": "Synthetic", "status": "running", "archived": false,
                "origin": {"kind": "manual"},
                "bundleDigest": "sha256:synthetic", "journalVersion": 3, "isUnsaved": true,
                "createdAt": "2026-12-11T00:00:00.000Z", "updatedAt": "2026-12-11T00:00:00.000Z"},
            "launchTarget": {"executorId":"remote","projectPath":"/repo","agentId":"agent"},
            "launchBudget": {},
            "budget": {"launchesUsed": 1, "maxLaunches": 3},
            "outstanding": {"claimedAttempts": 1, "unknownAttempts": 0, "canArchive": false, "canAbandon": false},
            "inputs": {}, "trace": [], "pending": [],
            "additions": {"actionIds": ["write", "check"], "openSignals": {"run/run/0": ["finding"]}}
        });
        let typed: WorkflowRunDetail = serde_json::from_value(detail.clone()).unwrap();
        assert_eq!(
            typed
                .additions
                .as_ref()
                .map(|additions| additions.action_ids.clone()),
            Some(vec!["write".to_owned(), "check".to_owned()])
        );
        assert_eq!(serde_json::to_value(&typed).unwrap(), detail);
        let mut without = detail.clone();
        without.as_object_mut().unwrap().remove("additions");
        let typed: WorkflowRunDetail = serde_json::from_value(without.clone()).unwrap();
        assert_eq!(typed.additions, None);
        assert_eq!(serde_json::to_value(&typed).unwrap(), without);
        let mut unknown = detail.clone();
        unknown["additions"]["targets"] = json!([]);
        assert!(serde_json::from_value::<WorkflowRunDetail>(unknown).is_err());
        assert!(!typed.pending_truncated);
        for required in ["launchTarget", "launchBudget", "outstanding"] {
            let mut missing = detail.clone();
            missing.as_object_mut().unwrap().remove(required);
            assert!(serde_json::from_value::<WorkflowRunDetail>(missing).is_err());
        }
        let mut truncated = detail;
        truncated["pendingTruncated"] = json!(true);
        let typed: WorkflowRunDetail = serde_json::from_value(truncated.clone()).unwrap();
        assert!(typed.pending_truncated);
        assert_eq!(serde_json::to_value(&typed).unwrap(), truncated);
    }

    #[test]
    fn abandonment_requires_positive_confirmation_and_a_safe_journal_version() {
        let body = json!({"runId":"run", "requestId":"request", "operationId":"op",
            "journalVersion":11, "attempt":1,"confirm":true});
        assert!(serde_json::from_value::<WorkflowAbandonRequest>(body.clone()).is_ok());
        for (field, value) in [
            ("confirm", json!(false)),
            ("confirm", json!("true")),
            ("journalVersion", json!(9_007_199_254_740_992_u64)),
        ] {
            let mut body = body.clone();
            body[field] = value;
            assert!(serde_json::from_value::<WorkflowAbandonRequest>(body).is_err());
        }
    }
}
