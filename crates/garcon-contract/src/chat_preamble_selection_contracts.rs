use std::{collections::HashSet, sync::LazyLock};

use garcon_js::{OptionalNullable, array_index, is_safe_integer, json::as_number, trim};
use regex::Regex;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use serde_json::{Map, Value};

use crate::{
    agents::AgentId,
    chat_id::ChatId,
    command_request_validation::{
        CommandRequestValidationError, request_record, required_chat_id,
        required_command_correlation_id,
    },
    executors::{ExecutorId, LOCAL_EXECUTOR_ID, parse_executor_id},
    preambles::{
        ChatPreambleSelection, PREAMBLE_MAX_COUNT, PreambleId, PreambleSelectionProjection,
        is_preamble_id,
    },
    tags::normalize_tags,
};

pub const CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPreambleSelectionTargetResponse {
    pub success: bool,
    pub chat_id: String,
    pub transcript_view_id: String,
    pub canonical_project_path: String,
    #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
    pub executor_id: OptionalNullable<ExecutorId>,
    pub selection: ChatPreambleSelection,
    pub projection: PreambleSelectionProjection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChatPreambleSelectionRequest {
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub client_request_id: String,
    pub client_message_id: String,
    pub expected_revision: u64,
    pub ordered_preamble_ids: Vec<PreambleId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreambleSelectionCommandType {
    ChatPreamblesUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreambleSelectionUpdateStatus {
    Updated,
    Unchanged,
    Duplicate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChatPreambleSelectionResponse {
    pub success: bool,
    pub command_type: PreambleSelectionCommandType,
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: String,
    pub transcript_view_id: String,
    pub status: PreambleSelectionUpdateStatus,
    pub mutation_revision: u64,
    pub notice_ordinal: Option<u64>,
    pub selection: ChatPreambleSelection,
    pub projection: PreambleSelectionProjection,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreambleSelectionPreviewRequest {
    pub project_path: String,
    pub agent_id: AgentId,
    #[serde(default)]
    pub executor_id: OptionalNullable<ExecutorId>,
    pub tags: Vec<String>,
    pub ordered_preamble_ids: Option<Vec<PreambleId>>,
}

impl Serialize for PreambleSelectionPreviewRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let has_executor = !self.executor_id.is_absent();
        let explicit = self.ordered_preamble_ids.is_some();
        let mut record = serializer.serialize_struct(
            "PreambleSelectionPreviewRequest",
            3 + usize::from(has_executor) + usize::from(explicit),
        )?;
        if has_executor && !explicit {
            record.serialize_field("executorId", &self.executor_id)?;
        }
        record.serialize_field("projectPath", &self.project_path)?;
        record.serialize_field("agentId", &self.agent_id)?;
        if has_executor && explicit {
            record.serialize_field("executorId", &self.executor_id)?;
        }
        record.serialize_field("tags", &self.tags)?;
        if let Some(ids) = &self.ordered_preamble_ids {
            record.serialize_field("orderedPreambleIds", ids)?;
        }
        record.end()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreambleSelectionPreviewResponse {
    pub success: bool,
    pub canonical_project_path: String,
    #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
    pub executor_id: OptionalNullable<ExecutorId>,
    pub ordered_preamble_ids: Vec<PreambleId>,
    pub projection: PreambleSelectionProjection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub enum PreambleSelectionCommittedState {
    Committed,
    Unknown,
}

impl TryFrom<Value> for PreambleSelectionCommittedState {
    type Error = &'static str;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        match value {
            Value::Bool(true) => Ok(Self::Committed),
            Value::String(value) if value == "unknown" => Ok(Self::Unknown),
            _ => Err("selectionCommitted must be true or unknown"),
        }
    }
}

impl From<PreambleSelectionCommittedState> for Value {
    fn from(state: PreambleSelectionCommittedState) -> Self {
        match state {
            PreambleSelectionCommittedState::Committed => Value::Bool(true),
            PreambleSelectionCommittedState::Unknown => Value::String("unknown".to_owned()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreambleSelectionPartialErrorCode {
    #[serde(rename = "PREAMBLE_SELECTION_NOTICE_FAILED")]
    NoticeFailed,
    #[serde(rename = "PREAMBLE_SELECTION_SAVE_UNKNOWN")]
    SaveUnknown,
}

impl PreambleSelectionPartialErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoticeFailed => "PREAMBLE_SELECTION_NOTICE_FAILED",
            Self::SaveUnknown => "PREAMBLE_SELECTION_SAVE_UNKNOWN",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreambleSelectionPartialErrorBody {
    pub success: bool,
    pub error_code: PreambleSelectionPartialErrorCode,
    pub message: String,
    pub retryable: bool,
    pub selection_committed: PreambleSelectionCommittedState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<ChatPreambleSelection>,
}

fn required_ordered_preamble_ids(
    value: &[Value],
) -> Result<Vec<PreambleId>, CommandRequestValidationError> {
    if value.len() > PREAMBLE_MAX_COUNT {
        return Err(CommandRequestValidationError::new(
            "orderedPreambleIds is too long",
        ));
    }
    let mut seen = HashSet::new();
    let mut ids = Vec::with_capacity(value.len());
    for item in value {
        let Some(id) = item.as_str().filter(|_| is_preamble_id(item)) else {
            return Err(CommandRequestValidationError::new(
                "orderedPreambleIds contains an invalid preamble ID",
            ));
        };
        if !seen.insert(id) {
            return Err(CommandRequestValidationError::new(
                "orderedPreambleIds contains a duplicate ID",
            ));
        }
        ids.push(id.to_owned());
    }
    Ok(ids)
}

pub fn parse_update_chat_preamble_selection_request(
    value: &Value,
) -> Result<UpdateChatPreambleSelectionRequest, CommandRequestValidationError> {
    let body = strict_record(
        value,
        &[
            "chatId",
            "transcriptViewId",
            "clientRequestId",
            "clientMessageId",
            "expectedRevision",
            "orderedPreambleIds",
        ],
    )?;
    let ordered_preamble_ids = body
        .get("orderedPreambleIds")
        .and_then(Value::as_array)
        .ok_or_else(|| CommandRequestValidationError::new("orderedPreambleIds is required"))?;
    let expected_revision = body
        .get("expectedRevision")
        .and_then(non_negative_safe_integer)
        .ok_or_else(|| {
            CommandRequestValidationError::new("expectedRevision must be a nonnegative integer")
        })?;
    Ok(UpdateChatPreambleSelectionRequest {
        chat_id: required_chat_id(body, "chatId")?,
        transcript_view_id: required_transcript_view_id(body, "transcriptViewId")?.to_owned(),
        client_request_id: required_command_correlation_id(body, "clientRequestId")?.to_owned(),
        client_message_id: required_command_correlation_id(body, "clientMessageId")?.to_owned(),
        expected_revision,
        ordered_preamble_ids: required_ordered_preamble_ids(ordered_preamble_ids)?,
    })
}

pub fn parse_preamble_selection_preview_request(
    value: &Value,
) -> Result<PreambleSelectionPreviewRequest, CommandRequestValidationError> {
    let body = strict_record(
        value,
        &[
            "executorId",
            "projectPath",
            "agentId",
            "tags",
            "orderedPreambleIds",
        ],
    )?;
    let executor_id = parse_optional_executor_id(body)
        .ok_or_else(|| CommandRequestValidationError::new("executorId is invalid"))?;
    let project_path = body
        .get("projectPath")
        .and_then(Value::as_str)
        .filter(|path| !trim(path).is_empty())
        .ok_or_else(|| CommandRequestValidationError::new("projectPath is required"))?;
    let agent_id = body
        .get("agentId")
        .and_then(AgentId::parse)
        .ok_or_else(|| CommandRequestValidationError::new("agentId is invalid"))?;
    let raw_tags = body
        .get("tags")
        .and_then(Value::as_array)
        .filter(|tags| tags.iter().all(Value::is_string))
        .ok_or_else(|| CommandRequestValidationError::new("tags must be an array of strings"))?;
    let tags = normalize_tags(raw_tags);
    if tags.len() != raw_tags.len()
        || tags
            .iter()
            .zip(raw_tags)
            .any(|(tag, raw)| raw.as_str() != Some(tag))
    {
        return Err(CommandRequestValidationError::new(
            "tags must be normalized, unique, and sorted",
        ));
    }
    let ordered_preamble_ids = match body.get("orderedPreambleIds") {
        None => None,
        Some(value) => {
            let ids = value.as_array().ok_or_else(|| {
                CommandRequestValidationError::new("orderedPreambleIds must be an array")
            })?;
            Some(required_ordered_preamble_ids(ids)?)
        }
    };
    Ok(PreambleSelectionPreviewRequest {
        project_path: project_path.to_owned(),
        agent_id,
        executor_id,
        tags,
        ordered_preamble_ids,
    })
}

fn strict_record<'a>(
    value: &'a Value,
    keys: &[&str],
) -> Result<&'a Map<String, Value>, CommandRequestValidationError> {
    let body = request_record(value)?;
    if let Some(key) = body
        .keys()
        .filter(|key| !keys.contains(&key.as_str()))
        .min_by_key(|key| array_index(key).unwrap_or(u64::MAX))
    {
        return Err(CommandRequestValidationError::new(format!(
            "{key} is not supported"
        )));
    }
    Ok(body)
}

static TRANSCRIPT_VIEW_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("transcript view ID pattern")
});

fn required_transcript_view_id<'a>(
    body: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, CommandRequestValidationError> {
    let value = required_command_correlation_id(body, field)?;
    if !TRANSCRIPT_VIEW_ID.is_match(value) {
        return Err(CommandRequestValidationError::new(format!(
            "{field} must be a transcript view UUID"
        )));
    }
    Ok(value)
}

fn non_negative_safe_integer(value: &Value) -> Option<u64> {
    let number = as_number(value)?;
    (is_safe_integer(number) && number >= 0.0).then_some(number as u64)
}

fn parse_optional_executor_id(raw: &Map<String, Value>) -> Option<OptionalNullable<ExecutorId>> {
    let executor_id = parse_executor_id(raw.get("executorId").unwrap_or(&Value::Null))?;
    Some(if executor_id == LOCAL_EXECUTOR_ID {
        OptionalNullable::ABSENT
    } else {
        OptionalNullable::some(executor_id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_a_strict_update_request_and_rejects_malformed_identities() {
        let good = json!({"chatId":"1783725900000200","transcriptViewId":"12345678-1234-4123-8123-123456789abc","clientRequestId":"req-1","clientMessageId":"msg-1","expectedRevision":3,"orderedPreambleIds":[]});
        assert_eq!(
            json!(parse_update_chat_preamble_selection_request(&good).unwrap()),
            good
        );
        let mut bad = good;
        bad["chatId"] = json!("invalid");
        bad["expectedRevision"] = json!(-1);
        assert_eq!(
            parse_update_chat_preamble_selection_request(&bad)
                .unwrap_err()
                .message,
            "expectedRevision must be a nonnegative integer"
        );
        bad["extra"] = json!(true);
        bad["12"] = json!(true);
        bad["3"] = json!(true);
        assert_eq!(
            parse_update_chat_preamble_selection_request(&bad)
                .unwrap_err()
                .message,
            "3 is not supported"
        );
    }

    #[test]
    fn each_partial_error_code_names_its_wire_code() {
        for code in [
            PreambleSelectionPartialErrorCode::NoticeFailed,
            PreambleSelectionPartialErrorCode::SaveUnknown,
        ] {
            assert_eq!(json!(code), json!(code.as_str()));
        }
    }
}
