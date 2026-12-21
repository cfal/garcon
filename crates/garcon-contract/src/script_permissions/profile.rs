use std::collections::{BTreeMap, BTreeSet};

use garcon_js::trim;
use serde::{Deserialize, Deserializer, Serialize, de::Error};

use super::{ScriptPermissionKey, ScriptPermissionValue, WorkspaceScriptPolicySnapshot};

pub const MAX_SCRIPT_PERMISSION_PROFILES: usize = 32;
const MAX_PROFILE_NAME_BYTES: usize = 64;
const BUILT_IN_PROFILE_IDS: [&str; 4] = ["read-only", "user", "delegator", "admin"];
const BUILT_IN_PROFILE_NAMES: [&str; 4] = ["Read-only", "User", "Delegator", "Admin"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ScriptProfileRules(BTreeMap<ScriptPermissionKey, ScriptPermissionValue>);

impl<'de> Deserialize<'de> for ScriptProfileRules {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rules =
            BTreeMap::<ScriptPermissionKey, ScriptPermissionValue>::deserialize(deserializer)?;
        Self::try_from(rules).map_err(D::Error::custom)
    }
}

impl TryFrom<BTreeMap<ScriptPermissionKey, ScriptPermissionValue>> for ScriptProfileRules {
    type Error = &'static str;

    fn try_from(
        rules: BTreeMap<ScriptPermissionKey, ScriptPermissionValue>,
    ) -> Result<Self, Self::Error> {
        if rules.len() != ScriptPermissionKey::ALL.len()
            || ScriptPermissionKey::ALL
                .into_iter()
                .any(|key| !rules.contains_key(&key))
        {
            return Err("expected every script permission rule");
        }
        if rules
            .iter()
            .any(|(key, value)| !key.supports_ask() && *value == ScriptPermissionValue::Ask)
        {
            return Err("Ask is not supported for this rule");
        }
        Ok(Self(rules))
    }
}

impl ScriptProfileRules {
    pub fn get(&self, key: ScriptPermissionKey) -> ScriptPermissionValue {
        self.0
            .get(&key)
            .copied()
            .unwrap_or(ScriptPermissionValue::Deny)
    }

    pub fn rules(&self) -> &BTreeMap<ScriptPermissionKey, ScriptPermissionValue> {
        &self.0
    }

    fn from_complete(rules: BTreeMap<ScriptPermissionKey, ScriptPermissionValue>) -> Self {
        Self(rules)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ScriptPermissionProfileInput")]
pub struct ScriptPermissionProfile {
    pub id: String,
    pub name: String,
    pub rules: ScriptProfileRules,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScriptPermissionProfileInput {
    id: String,
    name: String,
    rules: ScriptProfileRules,
}

impl TryFrom<ScriptPermissionProfileInput> for ScriptPermissionProfile {
    type Error = &'static str;

    fn try_from(input: ScriptPermissionProfileInput) -> Result<Self, Self::Error> {
        if !is_custom_profile_id(&input.id) {
            return Err("expected a custom profile UUID");
        }
        let name = trim(&input.name);
        if !valid_profile_name(name) {
            return Err("expected a valid profile name");
        }
        Ok(Self {
            id: input.id,
            name: name.to_owned(),
            rules: input.rules,
        })
    }
}

pub fn is_built_in_profile_id(id: &str) -> bool {
    BUILT_IN_PROFILE_IDS.contains(&id)
}

pub fn is_reserved_profile_name(name: &str) -> bool {
    let normalized = trim(name).to_lowercase();
    BUILT_IN_PROFILE_NAMES
        .iter()
        .any(|label| label.to_lowercase() == normalized)
}

pub fn validate_script_profiles(profiles: &[ScriptPermissionProfile]) -> bool {
    if profiles.len() > MAX_SCRIPT_PERMISSION_PROFILES {
        return false;
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    profiles.iter().all(|profile| {
        is_custom_profile_id(&profile.id)
            && canonical_profile_name(&profile.name)
            && ids.insert(profile.id.as_str())
            && names.insert(normalize_profile_name(&profile.name))
    })
}

pub fn built_in_profiles() -> Vec<ScriptPermissionProfile> {
    BUILT_IN_PROFILE_IDS
        .iter()
        .zip(BUILT_IN_PROFILE_NAMES.iter())
        .enumerate()
        .map(|(index, (id, name))| ScriptPermissionProfile {
            id: (*id).to_owned(),
            name: (*name).to_owned(),
            rules: built_in_rules(index),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptPolicyEditor {
    #[serde(flatten)]
    pub policy: WorkspaceScriptPolicySnapshot,
    pub built_in_profiles: Vec<ScriptPermissionProfile>,
    pub profiles: Vec<ScriptPermissionProfile>,
    pub resolved_script_defaults: ScriptProfileRules,
}

impl WorkspaceScriptPolicyEditor {
    pub fn new(
        policy: WorkspaceScriptPolicySnapshot,
        profiles: Vec<ScriptPermissionProfile>,
    ) -> Self {
        let resolved_script_defaults = ScriptProfileRules::from_complete(
            ScriptPermissionKey::ALL
                .into_iter()
                .map(|key| (key, policy.script_defaults.get(key)))
                .collect(),
        );
        Self {
            policy,
            built_in_profiles: built_in_profiles(),
            profiles,
            resolved_script_defaults,
        }
    }
}

pub(super) fn is_custom_profile_id(id: &str) -> bool {
    is_profile_uuid(id) && !is_built_in_profile_id(id)
}

fn is_profile_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PROFILE_NAME_BYTES
        && !name.chars().any(char::is_control)
        && !is_reserved_profile_name(name)
}

fn canonical_profile_name(name: &str) -> bool {
    trim(name) == name && valid_profile_name(name)
}

fn normalize_profile_name(name: &str) -> String {
    trim(name).to_lowercase()
}

fn built_in_rules(profile: usize) -> ScriptProfileRules {
    let rules = ScriptPermissionKey::ALL
        .into_iter()
        .map(|key| (key, built_in_rule_values(key)[profile]))
        .collect();
    ScriptProfileRules::from_complete(rules)
}

fn built_in_rule_values(key: ScriptPermissionKey) -> [ScriptPermissionValue; 4] {
    use ScriptPermissionKey as Key;
    use ScriptPermissionValue::{Allow, Ask, Deny};
    match key {
        Key::ChatId => [Allow, Allow, Allow, Allow],
        Key::Persist => [Deny, Allow, Allow, Allow],
        Key::ListChildren => [Allow, Allow, Allow, Allow],
        Key::StartChat => [Deny, Ask, Allow, Allow],
        Key::ResumeChat => [Deny, Ask, Allow, Allow],
        Key::StopChat => [Deny, Ask, Allow, Allow],
        Key::ReplyParent => [Deny, Allow, Allow, Allow],
        Key::WatchTurns => [Deny, Ask, Allow, Allow],
        Key::RetireChild => [Deny, Deny, Ask, Allow],
        Key::CopyHistory => [Deny, Deny, Ask, Allow],
        Key::ChangeTarget => [Deny, Deny, Ask, Allow],
        Key::DeleteChat => [Deny, Deny, Ask, Allow],
        Key::SendMessage => [Deny, Allow, Allow, Allow],
        Key::Schedule => [Deny, Ask, Ask, Allow],
        Key::ReadTickets => [Allow, Allow, Allow, Allow],
        Key::WriteTickets => [Deny, Ask, Ask, Allow],
        Key::ListChats => [Ask, Ask, Ask, Allow],
        Key::SearchTranscripts => [Ask, Ask, Ask, Allow],
        Key::ReadChat => [Ask, Ask, Ask, Allow],
        Key::ReadChatDetails => [Deny, Ask, Ask, Allow],
        Key::AddRow => [Deny, Allow, Allow, Allow],
        Key::AddRowOther => [Deny, Deny, Ask, Allow],
        Key::ChatStatus => [Ask, Ask, Ask, Allow],
        Key::DiscoverAgents => [Ask, Ask, Ask, Allow],
        Key::ManageChats => [Deny, Deny, Ask, Allow],
        Key::ReadSchedules => [Ask, Ask, Ask, Allow],
        Key::ManageSchedules => [Deny, Deny, Ask, Allow],
        Key::ExportChat => [Deny, Deny, Ask, Allow],
        Key::ForkChat => [Deny, Deny, Ask, Allow],
    }
}
