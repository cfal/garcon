use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

mod cli;
pub use cli::*;

use crate::chat_id::ChatId;
use crate::request_json::RequestJson;

#[cfg(test)]
mod tests;

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn raw_json<'de, D: Deserializer<'de>>(deserializer: D) -> Result<serde_json::Value, D::Error> {
    Ok(RequestJson::deserialize(deserializer)?.into_value())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptPermissionKey {
    RunChildChats,
    ArchiveChildChat,
    DeleteChildChat,
    RunChats,
    ReadChats,
    SendMessage,
    ManageChats,
    ArchiveChat,
    ForkChat,
    AnswerRequests,
    ReplyParent,
    Schedules,
    Workflows,
    ReadTickets,
    WriteTickets,
    PreambleData,
}

impl ScriptPermissionKey {
    pub const ALL: [Self; 16] = [
        Self::RunChildChats,
        Self::ArchiveChildChat,
        Self::DeleteChildChat,
        Self::RunChats,
        Self::ReadChats,
        Self::SendMessage,
        Self::ManageChats,
        Self::ArchiveChat,
        Self::ForkChat,
        Self::AnswerRequests,
        Self::ReplyParent,
        Self::Schedules,
        Self::Workflows,
        Self::ReadTickets,
        Self::WriteTickets,
        Self::PreambleData,
    ];

    pub const fn read_only(self) -> ScriptPermissionValue {
        match self {
            Self::ReadChats | Self::ReadTickets => ScriptPermissionValue::Allow,
            _ => ScriptPermissionValue::Deny,
        }
    }

    pub const fn standard(self) -> ScriptPermissionValue {
        match self {
            Self::AnswerRequests => ScriptPermissionValue::Deny,
            Self::RunChildChats
            | Self::RunChats
            | Self::DeleteChildChat
            | Self::ManageChats
            | Self::ArchiveChat
            | Self::ForkChat
            | Self::Schedules
            | Self::Workflows
            | Self::PreambleData
            | Self::WriteTickets => ScriptPermissionValue::Ask,
            Self::ArchiveChildChat
            | Self::ReadChats
            | Self::SendMessage
            | Self::ReplyParent
            | Self::ReadTickets => ScriptPermissionValue::Allow,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptPermissionValue {
    Deny,
    Ask,
    Allow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptPreset {
    Off,
    ReadOnly,
    Standard,
    Privileged,
}

const EARLIER_RULES: [&str; 28] = [
    "chat_id",
    "chat_data",
    "list_children",
    "start_chat",
    "resume_chat",
    "stop_chat",
    "reply_parent",
    "watch_turns",
    "retire_child",
    "copy_history",
    "delete_chat",
    "send_message",
    "schedule",
    "read_tickets",
    "write_tickets",
    "list_chats",
    "search_transcripts",
    "read_chat",
    "read_chat_details",
    "add_row",
    "add_row_other",
    "chat_status",
    "discover_agents",
    "manage_chats",
    "read_schedules",
    "manage_schedules",
    "export_chat",
    "fork_chat",
];

impl ScriptPreset {
    pub fn from_earlier_rules(rules: &serde_json::Map<String, serde_json::Value>) -> Self {
        let value = |key: &str| rules.get(key).and_then(serde_json::Value::as_str);
        let readable = rules.iter().all(|(key, value)| {
            let known = key == "change_target" || EARLIER_RULES.contains(&key.as_str());
            known
                && match value.as_str() {
                    Some("ask") => {
                        !matches!(key.as_str(), "chat_id" | "chat_data" | "list_children")
                    }
                    value => matches!(value, Some("global" | "deny" | "allow")),
                }
        });
        if !readable || EARLIER_RULES.iter().all(|key| value(key) == Some("deny")) {
            return Self::Off;
        }
        match value("start_chat") {
            Some("deny") => Self::ReadOnly,
            Some("ask") => Self::Standard,
            _ => Self::Privileged,
        }
    }

    pub fn from_complete_earlier_rules(rules: &serde_json::Value) -> Option<Self> {
        rules
            .as_object()
            .filter(|rules| EARLIER_RULES.iter().all(|key| rules.contains_key(*key)))
            .map(Self::from_earlier_rules)
    }

    pub fn from_earlier_setting(setting: &serde_json::Value) -> Self {
        match (setting["mode"].as_str(), setting.get("rules")) {
            (Some("executor" | "global" | "bypass" | "custom"), None) => Self::Privileged,
            (Some("custom"), Some(serde_json::Value::Object(rules))) => {
                Self::from_earlier_rules(rules)
            }
            _ => Self::Off,
        }
    }

    pub const fn value(self, key: ScriptPermissionKey) -> ScriptPermissionValue {
        match self {
            Self::Off => ScriptPermissionValue::Deny,
            Self::ReadOnly => key.read_only(),
            Self::Standard => key.standard(),
            Self::Privileged if matches!(key, ScriptPermissionKey::AnswerRequests) => {
                ScriptPermissionValue::Ask
            }
            Self::Privileged => ScriptPermissionValue::Allow,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptRules {
    pub rules: BTreeMap<ScriptPermissionKey, ScriptPermissionValue>,
}

impl ScriptRules {
    pub fn value(&self, key: ScriptPermissionKey) -> ScriptPermissionValue {
        self.rules
            .get(&key)
            .copied()
            .unwrap_or(ScriptPermissionValue::Deny)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ScriptLimit {
    Preset(ScriptPreset),
    Custom(ScriptRules),
}

impl<'de> Deserialize<'de> for ScriptLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Preset(ScriptPreset),
            Custom(ScriptRules),
        }
        Ok(
            match Input::deserialize(raw_json(deserializer)?).map_err(serde::de::Error::custom)? {
                Input::Preset(preset) => Self::Preset(preset),
                Input::Custom(rules) => Self::Custom(rules),
            },
        )
    }
}

impl ScriptLimit {
    pub fn value(&self, key: ScriptPermissionKey) -> ScriptPermissionValue {
        match self {
            Self::Preset(preset) => preset.value(key),
            Self::Custom(rules) => rules.value(key),
        }
    }

    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Preset(ScriptPreset::Off))
    }

    pub fn covers(&self, request: &Self) -> bool {
        (!self.is_off() || request.is_off())
            && ScriptPermissionKey::ALL
                .into_iter()
                .all(|key| request.value(key) <= self.value(key))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ScriptPermissions {
    #[default]
    Executor,
    Preset(ScriptPreset),
    Custom(ScriptRules),
}

impl Serialize for ScriptPermissions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Executor => serializer.serialize_str("executor"),
            Self::Preset(preset) => preset.serialize(serializer),
            Self::Custom(rules) => rules.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ScriptPermissions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = raw_json(deserializer)?;
        if value == serde_json::Value::String("executor".into()) {
            return Ok(Self::Executor);
        }
        Ok(Self::from(
            ScriptLimit::deserialize(value).map_err(serde::de::Error::custom)?,
        ))
    }
}

impl ScriptPermissions {
    pub const EXECUTOR: Self = Self::Executor;
    pub const OFF: Self = Self::Preset(ScriptPreset::Off);

    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Preset(ScriptPreset::Off))
    }

    pub fn narrowing(&self, key: ScriptPermissionKey) -> ScriptPermissionValue {
        match self {
            Self::Executor => ScriptPermissionValue::Allow,
            Self::Preset(preset) => preset.value(key),
            Self::Custom(rules) => rules.value(key),
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Executor, setting) | (setting, Self::Executor) => setting.clone(),
            (Self::Preset(left), Self::Preset(right)) => Self::Preset(*left.min(right)),
            _ if self.is_off() || other.is_off() => Self::OFF,
            _ => Self::from_values(|key| self.narrowing(key).min(other.narrowing(key))),
        }
    }

    pub fn from_values(values: impl FnMut(ScriptPermissionKey) -> ScriptPermissionValue) -> Self {
        let mut values = values;
        let rules: BTreeMap<ScriptPermissionKey, ScriptPermissionValue> = ScriptPermissionKey::ALL
            .into_iter()
            .map(|key| (key, values(key)))
            .collect();
        Self::Custom(ScriptRules { rules })
    }
}

impl From<ScriptLimit> for ScriptPermissions {
    fn from(limit: ScriptLimit) -> Self {
        match limit {
            ScriptLimit::Preset(preset) => Self::Preset(preset),
            ScriptLimit::Custom(rules) => Self::Custom(rules),
        }
    }
}

impl From<ScriptPreset> for ScriptPermissions {
    fn from(preset: ScriptPreset) -> Self {
        Self::Preset(preset)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestedScriptPermissions(pub ScriptLimit);

impl Serialize for RequestedScriptPermissions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            ScriptLimit::Preset(preset) => preset.serialize(serializer),
            ScriptLimit::Custom(rules) => rules.rules.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for RequestedScriptPermissions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Preset(ScriptPreset),
            Rules(BTreeMap<ScriptPermissionKey, ScriptPermissionValue>),
        }
        Ok(Self(
            match Input::deserialize(raw_json(deserializer)?).map_err(serde::de::Error::custom)? {
                Input::Preset(preset) => ScriptLimit::Preset(preset),
                Input::Rules(rules) => ScriptLimit::Custom(ScriptRules { rules }),
            },
        ))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutorScope {
    #[default]
    ThisExecutor,
    Direct,
    AllExecutors,
}

impl ExecutorScope {
    pub fn list_executor(self, origin: &str) -> Option<String> {
        (self != Self::AllExecutors).then(|| origin.to_owned())
    }

    pub fn allows(self, origin: &str, target: &str) -> bool {
        self != Self::ThisExecutor || origin == target
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorScriptRules {
    pub scope: ExecutorScope,
    pub limit: ScriptLimit,
}

impl Default for ExecutorScriptRules {
    fn default() -> Self {
        Self::preset(ScriptPreset::Privileged)
    }
}

impl ExecutorScriptRules {
    pub fn preset(preset: ScriptPreset) -> Self {
        Self {
            scope: ExecutorScope::ThisExecutor,
            limit: ScriptLimit::Preset(preset),
        }
    }

    pub fn chat_limits(&self, settings: &ScriptPermissions) -> ScriptPermissions {
        ScriptPermissions::from(self.limit.clone()).intersect(settings)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScriptTurnProfile {
    Interactive,
    #[default]
    Unattended,
    EmitOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptRuleConstraint {
    TurnProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DenialCause {
    ExecutorLimit,
    TurnProfile,
    Rule,
}

impl DenialCause {
    pub fn from_constraint(constraint: Option<ScriptRuleConstraint>) -> Self {
        match constraint {
            Some(ScriptRuleConstraint::TurnProfile) => Self::TurnProfile,
            None => Self::Rule,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExecutorLimit => "executor-limit",
            Self::TurnProfile => "turn-profile",
            Self::Rule => "rule",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "executor-limit" => Some(Self::ExecutorLimit),
            "turn-profile" => Some(Self::TurnProfile),
            "rule" => Some(Self::Rule),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptActivityPhase {
    Queued,
    Running,
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptActivity {
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub tool_id: String,
    pub phase: ScriptActivityPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveScriptRule {
    pub value: ScriptPermissionValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraint: Option<ScriptRuleConstraint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveScriptPolicy {
    pub enabled: bool,
    pub rules: BTreeMap<ScriptPermissionKey, EffectiveScriptRule>,
}

pub fn resolve_script_policy(
    executor: &ExecutorScriptRules,
    settings: &ScriptPermissions,
    profile: ScriptTurnProfile,
) -> EffectiveScriptPolicy {
    EffectiveScriptPolicy {
        enabled: !executor.limit.is_off() && !settings.is_off(),
        rules: ScriptPermissionKey::ALL
            .into_iter()
            .map(|key| {
                let value = executor.limit.value(key).min(settings.narrowing(key));
                let constraint = (profile == ScriptTurnProfile::EmitOnly
                    || (profile == ScriptTurnProfile::Unattended
                        && value == ScriptPermissionValue::Ask))
                    .then_some(ScriptRuleConstraint::TurnProfile);
                (
                    key,
                    EffectiveScriptRule {
                        value: if constraint.is_some() {
                            ScriptPermissionValue::Deny
                        } else {
                            value
                        },
                        constraint,
                    },
                )
            })
            .collect(),
    }
}

pub fn script_policy_permission(
    policy: &EffectiveScriptPolicy,
    rules: &[ScriptPermissionKey],
) -> Result<ScriptPermissionValue, DenialCause> {
    if !policy.enabled {
        return Err(DenialCause::Rule);
    }
    let mut permission = ScriptPermissionValue::Allow;
    for rule in rules {
        let Some(effective) = policy.rules.get(rule) else {
            return Err(DenialCause::Rule);
        };
        if effective.value == ScriptPermissionValue::Deny {
            return Err(DenialCause::from_constraint(effective.constraint));
        }
        permission = permission.min(effective.value);
    }
    Ok(permission)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecideScriptApprovalRequest {
    pub chat_id: ChatId,
    pub approval_id: String,
    pub decision: ScriptApprovalDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevokeScriptGrantRequest {
    pub chat_id: ChatId,
    pub grant_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowApprovalStep {
    pub adds_data: bool,
    pub resume: bool,
    pub alternatives: Vec<String>,
    pub route: Option<String>,
    pub scripts: Option<String>,
    pub location: String,
    pub command: bool,
    pub text: String,
    pub executor: Option<String>,
    pub folder: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub mode: Option<crate::chat_modes::PermissionMode>,
    pub outside: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowApprovalVersion {
    pub revision: u32,
    pub saved_at: String,
    pub saved_by_chat_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowApproval {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<WorkflowApprovalVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_source: Option<String>,
    pub inputs: String,
    pub steps: Vec<WorkflowApprovalStep>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptApprovalPresentation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowApproval>,
    pub summary: String,
    pub details: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingScriptApproval {
    pub approval_id: String,
    pub allows_session: bool,
    pub expires_at: String,
    pub operation: ScriptApprovalPresentation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSessionGrant {
    pub grant_id: String,
    pub operation: ScriptApprovalPresentation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatScriptPermissionsRequest {
    pub chat_id: ChatId,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub transcript_view_id: Option<String>,
    pub agent_ownership_epoch: String,
    pub policy_revision: String,
    pub chat_script_permissions: ScriptPermissions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatScriptPolicySnapshot {
    pub chat_id: ChatId,
    pub transcript_view_id: Option<String>,
    pub agent_ownership_epoch: String,
    pub policy_revision: String,
    pub chat_script_permissions: ScriptPermissions,
    pub ceiling: EffectiveScriptPolicy,
    pub effective: EffectiveScriptPolicy,
    pub approval: Option<PendingScriptApproval>,
    pub session_grants: Vec<ScriptSessionGrant>,
    pub activities: Vec<ScriptActivity>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceScriptPermissions {
    pub local_script: ExecutorScriptRules,
    pub initial_script: ExecutorScriptRules,
    pub initial_cli: CliDefaults,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceScriptPolicySnapshot {
    pub policy_revision: String,
    pub local_script: ExecutorScriptRules,
    pub initial_script: ExecutorScriptRules,
    pub initial_cli: CliDefaults,
}

pub type SetWorkspaceScriptPermissionsRequest = WorkspaceScriptPolicySnapshot;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceScriptPolicyEditor {
    #[serde(flatten)]
    pub policy: WorkspaceScriptPolicySnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetExecutorScriptPermissionsRequest {
    pub policy_revision: String,
    pub script: ExecutorScriptRules,
    pub cli_permissions: CliPermissions,
    pub allow_executor_management: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorScriptPolicySnapshot {
    pub executor_id: String,
    pub script: ExecutorScriptRules,
    pub cli_permissions: CliPermissions,
    pub effective_cli_permissions: EffectiveCliPermissions,
    pub allow_executor_management: bool,
    pub policy_revision: String,
}
