use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::present;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliPermissionKey {
    ChatMetadata,
    Transcripts,
    ReadTickets,
    WriteTickets,
    Execution,
    Control,
    ReadSchedules,
    WriteSchedules,
    ProviderPermissions,
    Maintenance,
    WorkspaceRead,
}

impl CliPermissionKey {
    pub const ALL: [Self; 11] = [
        Self::ChatMetadata,
        Self::Transcripts,
        Self::ReadTickets,
        Self::WriteTickets,
        Self::Execution,
        Self::Control,
        Self::ReadSchedules,
        Self::WriteSchedules,
        Self::ProviderPermissions,
        Self::Maintenance,
        Self::WorkspaceRead,
    ];
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CliPermissionValue {
    #[default]
    Deny,
    Allow,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CliTargetScope {
    #[default]
    ThisExecutor,
    AllExecutors,
}

impl CliTargetScope {
    pub fn allows(self, origin: &str, target: &str) -> bool {
        self == Self::AllExecutors || origin == target
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CliPermissionMode {
    Full,
    Custom,
    #[default]
    Off,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CliDefaults {
    #[serde(default)]
    pub rules: BTreeMap<CliPermissionKey, CliPermissionValue>,
    #[serde(default)]
    pub scope: CliTargetScope,
}

impl CliDefaults {
    fn rule(&self, key: CliPermissionKey) -> CliPermissionValue {
        self.rules.get(&key).copied().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "CliPermissionsInput")]
pub struct CliPermissions {
    mode: CliPermissionMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    rules: Option<BTreeMap<CliPermissionKey, CliPermissionValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<CliTargetScope>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CliPermissionsInput {
    mode: CliPermissionMode,
    #[serde(default, deserialize_with = "present")]
    rules: Option<BTreeMap<CliPermissionKey, CliPermissionValue>>,
    #[serde(default, deserialize_with = "present")]
    scope: Option<CliTargetScope>,
}

impl TryFrom<CliPermissionsInput> for CliPermissions {
    type Error = &'static str;

    fn try_from(input: CliPermissionsInput) -> Result<Self, Self::Error> {
        if input.mode != CliPermissionMode::Custom
            && (input.rules.is_some() || input.scope.is_some())
        {
            return Err("Rules and scope are only accepted in custom mode");
        }
        Ok(Self {
            mode: input.mode,
            rules: input.rules,
            scope: input.scope,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveCliPermissions {
    pub rules: BTreeMap<CliPermissionKey, CliPermissionValue>,
    pub scope: CliTargetScope,
    pub allows_management: bool,
}

impl EffectiveCliPermissions {
    pub fn has_actions(&self) -> bool {
        CliPermissionKey::ALL
            .into_iter()
            .any(|key| key != CliPermissionKey::WorkspaceRead && self.allows(key))
    }

    pub fn allows(&self, key: CliPermissionKey) -> bool {
        self.rules.get(&key) == Some(&CliPermissionValue::Allow)
    }
}

impl CliPermissions {
    pub fn from_defaults(defaults: &CliDefaults) -> Self {
        Self {
            mode: CliPermissionMode::Custom,
            scope: Some(defaults.scope),
            rules: Some(
                CliPermissionKey::ALL
                    .into_iter()
                    .map(|key| (key, defaults.rule(key)))
                    .collect(),
            ),
        }
    }

    pub const fn mode(&self) -> CliPermissionMode {
        self.mode
    }

    pub fn is_complete(&self) -> bool {
        self.mode != CliPermissionMode::Custom
            || (self.scope.is_some()
                && self
                    .rules
                    .as_ref()
                    .is_some_and(|rules| rules.len() == CliPermissionKey::ALL.len()))
    }

    pub const fn from_legacy(allow_controller_cli: bool) -> Self {
        let mode = if allow_controller_cli {
            CliPermissionMode::Full
        } else {
            CliPermissionMode::Off
        };
        Self {
            mode,
            rules: None,
            scope: None,
        }
    }

    pub fn resolve(&self, defaults: &CliDefaults, management: bool) -> EffectiveCliPermissions {
        let rules = CliPermissionKey::ALL
            .into_iter()
            .map(|key| {
                let value = match self.mode {
                    CliPermissionMode::Full => CliPermissionValue::Allow,
                    CliPermissionMode::Off => CliPermissionValue::Deny,
                    CliPermissionMode::Custom => self
                        .rules
                        .as_ref()
                        .and_then(|rules| rules.get(&key))
                        .copied()
                        .unwrap_or_else(|| defaults.rule(key)),
                };
                (key, value)
            })
            .collect();
        let scope = match self.mode {
            CliPermissionMode::Full => CliTargetScope::AllExecutors,
            CliPermissionMode::Custom => self.scope.unwrap_or_default(),
            CliPermissionMode::Off => CliTargetScope::ThisExecutor,
        };
        let mut permissions = EffectiveCliPermissions {
            rules,
            scope,
            allows_management: false,
        };
        permissions.allows_management = management && permissions.has_actions();
        permissions
    }
}
