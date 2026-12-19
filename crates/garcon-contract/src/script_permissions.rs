use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

mod cli;
mod profile;
mod profile_request;
pub use cli::*;
pub use profile::*;
pub use profile_request::*;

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
    ChangeTarget,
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
    pub const ALL: [Self; 29] = [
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
        Self::ChangeTarget,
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

    pub const fn is_workspace_read(self) -> bool {
        matches!(
            self,
            Self::ListChats | Self::SearchTranscripts | Self::ReadChat
        ) || (self.interactive_only() && !matches!(self, Self::AddRow))
    }

    pub const fn default_value(self) -> ScriptPermissionValue {
        match self {
            Self::ChangeTarget | Self::RetireChild | Self::DeleteChat | Self::Schedule => {
                ScriptPermissionValue::Ask
            }
            key if key.interactive_only() || key.is_workspace_read() => ScriptPermissionValue::Deny,
            _ => ScriptPermissionValue::Allow,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptRuleOverride {
    Global,
    Deny,
    Ask,
    Allow,
}

impl From<ScriptPermissionValue> for ScriptRuleOverride {
    fn from(value: ScriptPermissionValue) -> Self {
        match value {
            ScriptPermissionValue::Deny => Self::Deny,
            ScriptPermissionValue::Ask => Self::Ask,
            ScriptPermissionValue::Allow => Self::Allow,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptPermissionMode {
    #[default]
    Global,
    Bypass,
    Custom,
    Off,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ScriptPermissionsInput")]
pub struct ScriptPermissions {
    mode: ScriptPermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules: Option<BTreeMap<ScriptPermissionKey, ScriptRuleOverride>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptPermissionsInput {
    mode: ScriptPermissionMode,
    #[serde(default, deserialize_with = "present")]
    rules: Option<BTreeMap<ScriptPermissionKey, ScriptRuleOverride>>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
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
            .any(|(key, value)| !key.supports_ask() && *value == ScriptRuleOverride::Ask)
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

    pub fn custom(
        rules: BTreeMap<ScriptPermissionKey, ScriptRuleOverride>,
    ) -> Result<Self, InvalidScriptPermissions> {
        Self::try_from(ScriptPermissionsInput {
            mode: ScriptPermissionMode::Custom,
            rules: Some(rules),
        })
    }

    pub fn workflow_child(mut specified: Self) -> Self {
        if specified.mode == ScriptPermissionMode::Custom {
            let rules = specified.rules.get_or_insert_with(BTreeMap::new);
            for key in ScriptPermissionKey::ALL {
                rules.entry(key).or_insert(ScriptRuleOverride::Deny);
            }
        }
        specified
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "BTreeMap<ScriptPermissionKey, ScriptPermissionValue>")]
pub struct ScriptDefaults(BTreeMap<ScriptPermissionKey, ScriptPermissionValue>);

impl TryFrom<BTreeMap<ScriptPermissionKey, ScriptPermissionValue>> for ScriptDefaults {
    type Error = InvalidScriptPermissions;

    fn try_from(
        rules: BTreeMap<ScriptPermissionKey, ScriptPermissionValue>,
    ) -> Result<Self, Self::Error> {
        if rules
            .iter()
            .any(|(key, value)| !key.supports_ask() && *value == ScriptPermissionValue::Ask)
        {
            return Err(InvalidScriptPermissions::UnsupportedAsk);
        }
        Ok(Self(rules))
    }
}

impl ScriptDefaults {
    pub fn get(&self, key: ScriptPermissionKey) -> ScriptPermissionValue {
        self.0
            .get(&key)
            .copied()
            .unwrap_or_else(|| key.default_value())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutorScriptLimits {
    pub allow_workspace_reads: bool,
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
    WorkspaceDisabled,
    ExecutorLimit,
    TurnProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DenialCause {
    WorkspaceDisabled,
    ExecutorLimit,
    TurnProfile,
    Rule,
}

impl DenialCause {
    pub fn from_constraint(constraint: Option<ScriptRuleConstraint>) -> Self {
        match constraint {
            Some(ScriptRuleConstraint::WorkspaceDisabled) => Self::WorkspaceDisabled,
            Some(ScriptRuleConstraint::ExecutorLimit) => Self::ExecutorLimit,
            Some(ScriptRuleConstraint::TurnProfile) => Self::TurnProfile,
            None => Self::Rule,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceDisabled => "workspace-disabled",
            Self::ExecutorLimit => "executor-limit",
            Self::TurnProfile => "turn-profile",
            Self::Rule => "rule",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "workspace-disabled" => Some(Self::WorkspaceDisabled),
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
    pub global_value: ScriptPermissionValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraint: Option<ScriptRuleConstraint>,
}

pub type EffectiveScriptPolicy = BTreeMap<ScriptPermissionKey, EffectiveScriptRule>;

pub fn resolve_script_policy(
    enabled: bool,
    defaults: &ScriptDefaults,
    policy: &ScriptPermissions,
    limits: ExecutorScriptLimits,
    profile: ScriptTurnProfile,
) -> EffectiveScriptPolicy {
    ScriptPermissionKey::ALL
        .into_iter()
        .map(|key| {
            let global_value = defaults.get(key);
            let value = match policy.mode {
                ScriptPermissionMode::Off => ScriptPermissionValue::Deny,
                ScriptPermissionMode::Global => global_value,
                ScriptPermissionMode::Bypass if global_value == ScriptPermissionValue::Ask => {
                    ScriptPermissionValue::Allow
                }
                ScriptPermissionMode::Bypass => global_value,
                ScriptPermissionMode::Custom => {
                    match policy.rules.as_ref().and_then(|rules| rules.get(&key)) {
                        None | Some(ScriptRuleOverride::Global) => global_value,
                        Some(ScriptRuleOverride::Deny) => ScriptPermissionValue::Deny,
                        Some(ScriptRuleOverride::Ask) => ScriptPermissionValue::Ask,
                        Some(ScriptRuleOverride::Allow) => ScriptPermissionValue::Allow,
                    }
                }
            };
            let constraint = if !enabled {
                Some(ScriptRuleConstraint::WorkspaceDisabled)
            } else if key.is_workspace_read() && !limits.allow_workspace_reads {
                Some(ScriptRuleConstraint::ExecutorLimit)
            } else if profile == ScriptTurnProfile::EmitOnly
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
                    global_value,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetChatScriptPermissionsRequest {
    pub chat_id: ChatId,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub transcript_view_id: Option<String>,
    pub agent_ownership_epoch: String,
    pub policy_revision: String,
    pub script_permissions: ScriptPermissions,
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
#[serde(rename_all = "camelCase")]
pub struct ChatScriptPolicySnapshot {
    pub chat_id: ChatId,
    pub transcript_view_id: Option<String>,
    pub agent_ownership_epoch: String,
    pub policy_revision: String,
    pub script_permissions: ScriptPermissions,
    pub effective: EffectiveScriptPolicy,
    pub approval: Option<PendingScriptApproval>,
    pub session_grants: Vec<ScriptSessionGrant>,
    pub activities: Vec<ScriptActivity>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceScriptPermissions {
    pub scripts_enabled: bool,
    pub script_defaults: ScriptDefaults,
    pub local_script_limits: ExecutorScriptLimits,
    pub cli_defaults: CliDefaults,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetWorkspaceScriptPermissionsRequest {
    pub policy_revision: String,
    #[serde(default)]
    pub configure_script_policy: bool,
    pub scripts_enabled: bool,
    pub script_defaults: ScriptDefaults,
    pub local_script_limits: ExecutorScriptLimits,
    pub cli_defaults: CliDefaults,
}

impl SetWorkspaceScriptPermissionsRequest {
    pub fn into_policy(self) -> WorkspaceScriptPermissions {
        WorkspaceScriptPermissions {
            scripts_enabled: self.scripts_enabled,
            script_defaults: self.script_defaults,
            local_script_limits: self.local_script_limits,
            cli_defaults: self.cli_defaults,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptPolicySnapshot {
    pub master_enabled: bool,
    pub script_policy_configured: bool,
    pub scripts_enabled: bool,
    pub script_defaults: ScriptDefaults,
    pub local_script_limits: ExecutorScriptLimits,
    pub cli_defaults: CliDefaults,
    pub policy_revision: String,
}

impl WorkspaceScriptPolicySnapshot {
    pub fn uses_legacy_categories(&self) -> bool {
        !self.script_policy_configured && !self.scripts_enabled
    }

    pub fn uses_legacy_categories_for(&self, mode: ScriptPermissionMode) -> bool {
        self.uses_legacy_categories() && mode == ScriptPermissionMode::Global
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetExecutorScriptPermissionsRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed_cli_defaults: Option<CliDefaults>,
    pub policy_revision: String,
    pub script_limits: ExecutorScriptLimits,
    pub cli_permissions: CliPermissions,
    pub allow_executor_management: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutorScriptPolicySnapshot {
    pub executor_id: String,
    pub script_limits: ExecutorScriptLimits,
    pub cli_permissions: CliPermissions,
    pub effective_cli_permissions: EffectiveCliPermissions,
    pub allow_executor_management: bool,
    pub policy_revision: String,
}
