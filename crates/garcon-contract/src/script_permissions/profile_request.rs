use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

use super::present;
use super::profile::{ScriptPermissionProfile, is_custom_profile_id};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetScriptPermissionProfileRequest {
    pub policy_revision: String,
    pub change: ScriptPermissionProfileChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptPermissionProfileChange {
    Create(ScriptPermissionProfile),
    Update(ScriptPermissionProfile),
    Delete(String),
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ScriptPermissionProfileChangeKind {
    Create,
    Update,
    Delete,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScriptPermissionProfileChangeInput {
    kind: ScriptPermissionProfileChangeKind,
    #[serde(default, deserialize_with = "present")]
    profile: Option<ScriptPermissionProfile>,
    #[serde(default, deserialize_with = "present")]
    id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScriptPermissionProfileChangeOutput<'a> {
    kind: ScriptPermissionProfileChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<&'a ScriptPermissionProfile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
}

impl<'de> Deserialize<'de> for ScriptPermissionProfileChange {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ScriptPermissionProfileChangeInput::deserialize(deserializer)?
            .try_into()
            .map_err(D::Error::custom)
    }
}

impl TryFrom<ScriptPermissionProfileChangeInput> for ScriptPermissionProfileChange {
    type Error = &'static str;

    fn try_from(input: ScriptPermissionProfileChangeInput) -> Result<Self, Self::Error> {
        match input.kind {
            ScriptPermissionProfileChangeKind::Create => {
                let profile = input.profile.ok_or("expected a profile")?;
                if input.id.is_some() {
                    return Err("unexpected profile id");
                }
                Ok(Self::Create(profile))
            }
            ScriptPermissionProfileChangeKind::Update => {
                let profile = input.profile.ok_or("expected a profile")?;
                if input.id.is_some() {
                    return Err("unexpected profile id");
                }
                Ok(Self::Update(profile))
            }
            ScriptPermissionProfileChangeKind::Delete => {
                let id = input.id.ok_or("expected a profile id")?;
                if input.profile.is_some() {
                    return Err("unexpected profile");
                }
                if !is_custom_profile_id(&id) {
                    return Err("expected a custom profile UUID");
                }
                Ok(Self::Delete(id))
            }
        }
    }
}

impl Serialize for ScriptPermissionProfileChange {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (kind, profile, id) = match self {
            Self::Create(profile) => (
                ScriptPermissionProfileChangeKind::Create,
                Some(profile),
                None,
            ),
            Self::Update(profile) => (
                ScriptPermissionProfileChangeKind::Update,
                Some(profile),
                None,
            ),
            Self::Delete(id) => (
                ScriptPermissionProfileChangeKind::Delete,
                None,
                Some(id.as_str()),
            ),
        };
        ScriptPermissionProfileChangeOutput { kind, profile, id }.serialize(serializer)
    }
}
