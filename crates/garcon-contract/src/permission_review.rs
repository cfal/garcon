use serde::{Deserialize, Deserializer, Serialize, de::Error};

use crate::{api_providers::ApiProtocol, chat_modes::PermissionMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionOperation {
    Switch,
    Run,
    Queue,
    Settings,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionDestination {
    #[serde(deserialize_with = "nonempty")]
    pub agent_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub executor_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub project_path: String,
    pub model: String,
    #[serde(deserialize_with = "nullable_id")]
    pub api_provider_id: Option<String>,
    #[serde(deserialize_with = "nullable_id")]
    pub model_endpoint_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub model_protocol: Option<ApiProtocol>,
    #[serde(deserialize_with = "revision")]
    pub provider_revision: Option<i64>,
    pub permission_mode: PermissionMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionConfirmation {
    pub operation: PermissionOperation,
    #[serde(deserialize_with = "nonempty")]
    pub chat_id: String,
    #[serde(deserialize_with = "nullable_id")]
    pub request_id: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub agent_ownership_epoch: String,
    pub source: PermissionDestination,
    pub target: PermissionDestination,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionReview {
    pub confirmation: PermissionConfirmation,
    pub supported_modes: Vec<PermissionMode>,
}

fn checked<E: Error>(value: String) -> Result<String, E> {
    if garcon_js::trim(&value).is_empty() {
        return Err(E::custom("expected a nonempty string"));
    }
    Ok(value)
}

fn nonempty<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    checked(String::deserialize(input)?)
}

fn nullable_id<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(input)?
        .map(checked)
        .transpose()
}

fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(input)
}

fn revision<'de, D: Deserializer<'de>>(input: D) -> Result<Option<i64>, D::Error> {
    let value = Option::<i64>::deserialize(input)?;
    if value.is_some_and(|number| !garcon_js::is_safe_integer(number as f64)) {
        return Err(D::Error::custom("expected a safe integer revision"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn review_requires_closed_objects_and_explicit_nulls() -> serde_json::Result<()> {
        let destination = json!({
            "agentId":"agent", "executorId":"local", "projectPath":"/project", "model":"model",
            "apiProviderId":null, "modelEndpointId":null, "modelProtocol":null,
            "providerRevision":null, "permissionMode":"manualBypass"
        });
        let mut wire = json!({
            "confirmation":{
                "operation":"queue", "chatId":"chat", "requestId":null,
                "agentOwnershipEpoch":"epoch", "source":destination, "target":destination
            },
            "supportedModes":["manualBypass"]
        });
        let review: PermissionReview = serde_json::from_value(wire.clone())?;
        assert_eq!(serde_json::to_value(review)?, wire);
        for (key, value) in [
            ("permissionMode", json!("unknown")),
            ("projectPath", json!(" ")),
            ("apiProviderId", json!("")),
            ("extra", json!(true)),
            ("providerRevision", json!(i64::MAX)),
        ] {
            let mut invalid = wire.clone();
            invalid["confirmation"]["source"][key] = value;
            assert!(serde_json::from_value::<PermissionReview>(invalid).is_err());
        }
        if let Some(target) = wire["confirmation"]["target"].as_object_mut() {
            target.remove("providerRevision");
        }
        assert!(serde_json::from_value::<PermissionReview>(wire).is_err());
        Ok(())
    }
}
