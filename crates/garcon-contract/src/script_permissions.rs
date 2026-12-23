use std::collections::BTreeMap;

use serde::{Deserialize, Serialize, de::IntoDeserializer as _};

mod cli;
pub use cli::*;

use crate::chat_id::ChatId;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptPermissionKey {
    ChatId,
    Persist,
    ListChildren,
    StartChat,
    ResumeChat,
    StopChat,
    ReplyParent,
    WatchTurns,
    RetireChild,
    CopyHistory,
    DeleteChat,
    SendMessage,
    Schedule,
    ReadTickets,
    WriteTickets,
    ListChats,
    SearchTranscripts,
    ReadChat,
    ReadChatDetails,
    AddRow,
    AddRowOther,
    ChatStatus,
    DiscoverAgents,
    ManageChats,
    ReadSchedules,
    ManageSchedules,
    ExportChat,
    ForkChat,
}

impl ScriptPermissionKey {
    pub const ALL: [Self; 28] = [
        Self::ChatId,
        Self::Persist,
        Self::ListChildren,
        Self::StartChat,
        Self::ResumeChat,
        Self::StopChat,
        Self::ReplyParent,
        Self::WatchTurns,
        Self::RetireChild,
        Self::CopyHistory,
        Self::DeleteChat,
        Self::SendMessage,
        Self::Schedule,
        Self::ReadTickets,
        Self::WriteTickets,
        Self::ListChats,
        Self::SearchTranscripts,
        Self::ReadChat,
        Self::ReadChatDetails,
        Self::AddRow,
        Self::AddRowOther,
        Self::ChatStatus,
        Self::DiscoverAgents,
        Self::ManageChats,
        Self::ReadSchedules,
        Self::ManageSchedules,
        Self::ExportChat,
        Self::ForkChat,
    ];

    pub const fn supports_ask(self) -> bool {
        !matches!(self, Self::ChatId | Self::Persist | Self::ListChildren)
    }

    const fn interactive_only(self) -> bool {
        matches!(
            self,
            Self::ReadChatDetails
                | Self::AddRow
                | Self::AddRowOther
                | Self::ChatStatus
                | Self::DiscoverAgents
                | Self::ManageChats
                | Self::ReadSchedules
                | Self::ManageSchedules
                | Self::ExportChat
                | Self::ForkChat
        )
    }

    pub const fn read_only(self) -> ScriptPermissionValue {
        match self {
            Self::ChatId
            | Self::ListChildren
            | Self::ReadTickets
            | Self::ListChats
            | Self::SearchTranscripts
            | Self::ReadChat
            | Self::ReadChatDetails
            | Self::ChatStatus
            | Self::DiscoverAgents
            | Self::ReadSchedules => ScriptPermissionValue::Allow,
            _ => ScriptPermissionValue::Deny,
        }
    }

    pub const fn default_value(self) -> ScriptPermissionValue {
        match self {
            Self::Persist | Self::AddRow | Self::ReplyParent | Self::SendMessage => {
                ScriptPermissionValue::Allow
            }
            Self::StartChat
            | Self::ResumeChat
            | Self::StopChat
            | Self::WatchTurns
            | Self::Schedule
            | Self::WriteTickets => ScriptPermissionValue::Ask,
            _ => self.read_only(),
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptPermissionMode {
    #[default]
    Executor,
    Custom,
    Off,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ScriptPermissionsInput")]
pub struct ScriptPermissions {
    mode: ScriptPermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules: Option<BTreeMap<ScriptPermissionKey, ScriptPermissionValue>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptPermissionsInput {
    mode: ScriptPermissionMode,
    #[serde(default, deserialize_with = "present_rules")]
    rules: Option<BTreeMap<ScriptPermissionKey, ScriptPermissionValue>>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn present_rules<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<ScriptPermissionKey, ScriptPermissionValue>>, D::Error> {
    read_rules(deserializer).map(Some)
}

fn read_rules<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<ScriptPermissionKey, ScriptPermissionValue>, D::Error> {
    let mut rules = BTreeMap::new();
    for (key, value) in BTreeMap::<String, ScriptPermissionValue>::deserialize(deserializer)? {
        if key != "change_target" {
            rules.insert(
                ScriptPermissionKey::deserialize(key.as_str().into_deserializer())?,
                value,
            );
        }
    }
    Ok(rules)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidScriptPermissions {
    #[error("Rules are only accepted in custom mode")]
    UnexpectedRules,
    #[error("Ask is not supported for this rule")]
    UnsupportedAsk,
}

impl TryFrom<ScriptPermissionsInput> for ScriptPermissions {
    type Error = InvalidScriptPermissions;

    fn try_from(input: ScriptPermissionsInput) -> Result<Self, Self::Error> {
        if input.mode != ScriptPermissionMode::Custom && input.rules.is_some() {
            return Err(InvalidScriptPermissions::UnexpectedRules);
        }
        if input
            .rules
            .iter()
            .flatten()
            .any(|(key, value)| !key.supports_ask() && *value == ScriptPermissionValue::Ask)
        {
            return Err(InvalidScriptPermissions::UnsupportedAsk);
        }
        Ok(Self {
            mode: input.mode,
            rules: input.rules,
        })
    }
}

impl ScriptPermissions {
    pub const OFF: Self = Self {
        mode: ScriptPermissionMode::Off,
        rules: None,
    };

    pub const fn mode(&self) -> ScriptPermissionMode {
        self.mode
    }

    fn ceiling(&self, key: ScriptPermissionKey) -> ScriptPermissionValue {
        if self.mode == ScriptPermissionMode::Off {
            return ScriptPermissionValue::Deny;
        }
        self.rules
            .as_ref()
            .and_then(|rules| rules.get(&key))
            .copied()
            .unwrap_or(ScriptPermissionValue::Allow)
    }

    pub fn covers(&self, request: &Self) -> bool {
        use ScriptPermissionMode::{Custom, Executor, Off};
        match (self.mode, request.mode) {
            (_, Off) | (Executor, _) => true,
            (Off, _) | (_, Executor) => false,
            (Custom, Custom) => ScriptPermissionKey::ALL
                .into_iter()
                .all(|key| self.ceiling(key) >= request.ceiling(key)),
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        if self.mode == ScriptPermissionMode::Off || other.mode == ScriptPermissionMode::Off {
            return Self::OFF;
        }
        if self.mode == ScriptPermissionMode::Executor {
            return other.clone();
        }
        if other.mode == ScriptPermissionMode::Executor {
            return self.clone();
        }
        let rules = ScriptPermissionKey::ALL
            .into_iter()
            .map(|key| (key, self.ceiling(key).min(other.ceiling(key))))
            .collect();
        Self {
            mode: ScriptPermissionMode::Custom,
            rules: Some(rules),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutorScope {
    #[default]
    ThisExecutor,
    Direct,
    AllExecutors,
}

impl ExecutorScope {
    pub fn allows(self, origin: &str, target: &str) -> bool {
        self != Self::ThisExecutor || origin == target
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutorScriptRules {
    pub scope: ExecutorScope,
    #[serde(deserialize_with = "complete_rules")]
    pub rules: BTreeMap<ScriptPermissionKey, ScriptPermissionValue>,
}

fn complete_rules<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<ScriptPermissionKey, ScriptPermissionValue>, D::Error> {
    let rules = read_rules(input)?;
    if rules.len() != ScriptPermissionKey::ALL.len()
        || rules
            .iter()
            .any(|(key, value)| !key.supports_ask() && *value == ScriptPermissionValue::Ask)
    {
        return Err(serde::de::Error::custom(
            "Expected complete supported Script rules",
        ));
    }
    Ok(rules)
}

impl Default for ExecutorScriptRules {
    fn default() -> Self {
        Self::privileged()
    }
}

impl ExecutorScriptRules {
    pub fn read_only() -> Self {
        Self::preset(ScriptPermissionKey::read_only)
    }
    pub fn standard() -> Self {
        Self::preset(ScriptPermissionKey::default_value)
    }
    pub fn privileged() -> Self {
        Self::preset(|_| ScriptPermissionValue::Allow)
    }
    pub fn preset(rule: fn(ScriptPermissionKey) -> ScriptPermissionValue) -> Self {
        Self {
            scope: ExecutorScope::ThisExecutor,
            rules: ScriptPermissionKey::ALL
                .into_iter()
                .map(|key| (key, rule(key)))
                .collect(),
        }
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

pub type EffectiveScriptPolicy = BTreeMap<ScriptPermissionKey, EffectiveScriptRule>;

pub fn resolve_script_policy(
    executor: &ExecutorScriptRules,
    policy: &ScriptPermissions,
    profile: ScriptTurnProfile,
) -> EffectiveScriptPolicy {
    ScriptPermissionKey::ALL
        .into_iter()
        .map(|key| {
            let executor_value = executor
                .rules
                .get(&key)
                .copied()
                .unwrap_or(ScriptPermissionValue::Deny);
            let value = executor_value.min(policy.ceiling(key));
            let constraint = if profile == ScriptTurnProfile::EmitOnly
                || (profile == ScriptTurnProfile::Unattended
                    && (key.interactive_only() || value == ScriptPermissionValue::Ask))
            {
                Some(ScriptRuleConstraint::TurnProfile)
            } else {
                None
            };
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
        .collect()
}

pub fn is_script_policy_narrower(
    parent: &EffectiveScriptPolicy,
    child: &EffectiveScriptPolicy,
) -> bool {
    ScriptPermissionKey::ALL
        .into_iter()
        .all(|key| match (parent.get(&key), child.get(&key)) {
            (Some(parent), Some(child)) => child.value <= parent.value,
            _ => false,
        })
}

pub fn required_script_permission(
    policy: &EffectiveScriptPolicy,
    keys: &[ScriptPermissionKey],
) -> ScriptPermissionValue {
    keys.iter()
        .map(|key| {
            policy
                .get(key)
                .map_or(ScriptPermissionValue::Deny, |rule| rule.value)
        })
        .min()
        .unwrap_or(ScriptPermissionValue::Deny)
}

pub fn script_policy_denial_cause(
    policy: &EffectiveScriptPolicy,
    keys: &[ScriptPermissionKey],
) -> Option<DenialCause> {
    if required_script_permission(policy, keys) != ScriptPermissionValue::Deny {
        return None;
    }
    let cause = ScriptPermissionKey::ALL
        .into_iter()
        .filter(|key| keys.contains(key))
        .find_map(|key| match policy.get(&key) {
            Some(rule) if rule.value == ScriptPermissionValue::Deny => {
                Some(DenialCause::from_constraint(rule.constraint))
            }
            None => Some(DenialCause::Rule),
            _ => None,
        });
    Some(cause.unwrap_or(DenialCause::Rule))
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
pub struct ScriptApprovalPresentation {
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
