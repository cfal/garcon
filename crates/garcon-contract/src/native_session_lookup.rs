use garcon_js::trim;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::agents::AgentId;
use crate::chat_id::ChatId;
use crate::executors::{ExecutorId, LOCAL_EXECUTOR_ID, is_executor_id_text};
use crate::{safe_id::SafeId, strict_json};

pub(crate) const NATIVE_SESSION_ID_MAX_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionLookupRequest {
    pub native_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionLookupResponse {
    pub chat_id: ChatId,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum NativeSessionLookupValidationError {
    #[error("{0}")]
    Field(String),
}

impl NativeSessionLookupValidationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Field(message.into())
    }
}

pub fn parse_native_session_id(value: &Value) -> Result<&str, NativeSessionLookupValidationError> {
    validate_session_id(value.as_str())
}

fn validate_session_id(value: Option<&str>) -> Result<&str, NativeSessionLookupValidationError> {
    use NativeSessionLookupValidationError as Error;
    let id = value
        .filter(|id| !trim(id).is_empty())
        .ok_or_else(|| Error::new("nativeSessionId is required"))?;
    if id.len() > NATIVE_SESSION_ID_MAX_BYTES {
        return Err(Error::new(format!(
            "nativeSessionId must be at most {NATIVE_SESSION_ID_MAX_BYTES} bytes"
        )));
    }
    if id
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
    {
        return Err(Error::new(
            "nativeSessionId must not contain control characters",
        ));
    }
    Ok(id)
}

#[derive(Default)]
enum LookupField<T> {
    #[default]
    Missing,
    Invalid,
    Valid(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for LookupField<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(T::deserialize(deserializer).map_or(Self::Invalid, Self::Valid))
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LookupInput {
    native_session_id: LookupField<String>,
    executor_id: LookupField<Option<ExecutorId>>,
    agent: LookupField<SafeId>,
}

impl NativeSessionLookupRequest {
    pub fn decode(value: &Value) -> Result<Self, NativeSessionLookupValidationError> {
        use NativeSessionLookupValidationError as Error;
        let input = strict_json::decode::<LookupInput>(value)
            .map_err(|_| Error::new("request body must be an object"))?;
        let native_session_id = validate_session_id(match &input.native_session_id {
            LookupField::Valid(id) => Some(id.as_str()),
            _ => None,
        })?
        .to_owned();
        let executor_id = match input.executor_id {
            LookupField::Missing => None,
            LookupField::Valid(None) => Some(LOCAL_EXECUTOR_ID.to_owned()),
            LookupField::Valid(Some(id)) if is_executor_id_text(&id) => Some(id),
            _ => return Err(Error::new("executorId must be a valid executor ID")),
        };
        let agent = match input.agent {
            LookupField::Missing => None,
            LookupField::Valid(id) => Some(AgentId::new(id.into_string())),
            LookupField::Invalid => return Err(Error::new("agent must be a valid agent ID")),
        };
        Ok(Self {
            native_session_id,
            executor_id,
            agent,
        })
    }
}
