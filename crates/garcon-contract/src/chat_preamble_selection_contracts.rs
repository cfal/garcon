use std::sync::LazyLock;

use garcon_js::{OptionalNullable, array_index, trim};
use regex::Regex;
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use serde_json::Value;

use crate::{
    agents::AgentId,
    chat_id::ChatId,
    command_request_validation::{
        CommandRequestValidationError, request_record, validate_chat_id, validate_content,
        validate_correlation_id,
    },
    executors::{ExecutorId, LOCAL_EXECUTOR_ID, is_executor_id_text},
    preambles::{
        ChatPreambleSelection, PreambleId, PreambleSelectionProjection,
        parse_preamble_selection_ids,
    },
    safe_id::SafeId,
    strict_json,
    tags::normalize_tag_strings,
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

type Refusal = CommandRequestValidationError;

#[derive(Default)]
enum Field<T> {
    #[default]
    Missing,
    Invalid,
    Present(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(T::deserialize(deserializer).map_or(Self::Invalid, Self::Present))
    }
}

impl<T> Field<T> {
    fn required(self, message: &'static str) -> Result<T, Refusal> {
        match self {
            Self::Present(value) => Ok(value),
            _ => Err(Refusal::new(message)),
        }
    }
}

impl Field<String> {
    fn text(&self, key: &str) -> Result<&str, Refusal> {
        let raw = match self {
            Self::Present(text) => Some(text.as_str()),
            _ => None,
        };
        validate_content(raw, key)
    }

    fn correlation_id(&self, key: &str) -> Result<String, Refusal> {
        validate_correlation_id(trim(self.text(key)?), key).map(str::to_owned)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct UpdateInput {
    chat_id: Field<String>,
    transcript_view_id: Field<String>,
    client_request_id: Field<String>,
    client_message_id: Field<String>,
    expected_revision: Field<u64>,
    ordered_preamble_ids: Field<Vec<Field<String>>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PreviewInput {
    executor_id: Field<Option<ExecutorId>>,
    project_path: Field<String>,
    agent_id: Field<SafeId>,
    tags: Field<Vec<String>>,
    ordered_preamble_ids: Field<Vec<Field<String>>>,
}

fn ordered_ids(items: &[Field<String>]) -> Result<Vec<PreambleId>, Refusal> {
    parse_preamble_selection_ids(items.iter().map(|item| match item {
        Field::Present(id) => Some(id.as_str()),
        _ => None,
    }))
    .map_err(|message| Refusal::new(format!("orderedPreambleIds {message}")))
}

impl UpdateChatPreambleSelectionRequest {
    pub fn decode(value: &Value) -> Result<Self, CommandRequestValidationError> {
        let input: UpdateInput = strict_record(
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
        let ids = input
            .ordered_preamble_ids
            .required("orderedPreambleIds is required")?;
        let expected_revision = input
            .expected_revision
            .required("expectedRevision must be a nonnegative integer")?;
        let chat_id = validate_chat_id(trim(input.chat_id.text("chatId")?), "chatId")?;
        let transcript_view_id = input
            .transcript_view_id
            .correlation_id("transcriptViewId")?;
        if !TRANSCRIPT_VIEW_ID.is_match(&transcript_view_id) {
            return Err(Refusal::new(
                "transcriptViewId must be a transcript view UUID",
            ));
        }
        Ok(Self {
            chat_id,
            transcript_view_id,
            client_request_id: input.client_request_id.correlation_id("clientRequestId")?,
            client_message_id: input.client_message_id.correlation_id("clientMessageId")?,
            expected_revision,
            ordered_preamble_ids: ordered_ids(&ids)?,
        })
    }
}

impl PreambleSelectionPreviewRequest {
    pub fn decode(value: &Value) -> Result<Self, CommandRequestValidationError> {
        let input: PreviewInput = strict_record(
            value,
            &[
                "executorId",
                "projectPath",
                "agentId",
                "tags",
                "orderedPreambleIds",
            ],
        )?;
        let executor_id = match input.executor_id {
            Field::Missing | Field::Present(None) => OptionalNullable::ABSENT,
            Field::Present(Some(id)) if id == LOCAL_EXECUTOR_ID => OptionalNullable::ABSENT,
            Field::Present(Some(id)) if is_executor_id_text(&id) => OptionalNullable::some(id),
            _ => return Err(Refusal::new("executorId is invalid")),
        };
        let project_path = input.project_path.text("projectPath")?.to_owned();
        let agent_id = input.agent_id.required("agentId is invalid")?;
        let tags = input.tags.required("tags must be an array of strings")?;
        if normalize_tag_strings(tags.iter().map(String::as_str)) != tags {
            return Err(Refusal::new("tags must be normalized, unique, and sorted"));
        }
        let ordered_preamble_ids = match input.ordered_preamble_ids {
            Field::Missing => None,
            field => Some(ordered_ids(
                &field.required("orderedPreambleIds must be an array")?,
            )?),
        };
        Ok(Self {
            project_path,
            agent_id: AgentId::new(agent_id.into_string()),
            executor_id,
            tags,
            ordered_preamble_ids,
        })
    }
}

fn strict_record<T: serde::de::DeserializeOwned>(
    value: &Value,
    keys: &[&str],
) -> Result<T, Refusal> {
    let body = request_record(value)?;
    if let Some(key) = body
        .keys()
        .filter(|key| !keys.contains(&key.as_str()))
        .min_by_key(|key| array_index(key).unwrap_or(u64::MAX))
    {
        return Err(Refusal::new(format!("{key} is not supported")));
    }
    strict_json::decode(value).map_err(|error| Refusal::new(error.to_string()))
}

static TRANSCRIPT_VIEW_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("transcript view ID pattern")
});

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_a_strict_update_request_and_rejects_malformed_identities() {
        let good = json!({"chatId":"1783725900000200","transcriptViewId":"12345678-1234-4123-8123-123456789abc","clientRequestId":"req-1","clientMessageId":"msg-1","expectedRevision":3,"orderedPreambleIds":[]});
        assert_eq!(
            json!(UpdateChatPreambleSelectionRequest::decode(&good).unwrap()),
            good
        );
        let mut named = good.clone();
        let id = "11111111-1111-4111-8111-111111111111";
        named["orderedPreambleIds"] = json!([format!("{id}:member")]);
        assert_eq!(
            json!(UpdateChatPreambleSelectionRequest::decode(&named).unwrap()),
            named
        );
        named["orderedPreambleIds"] = json!([id, format!("{id}:member")]);
        assert!(UpdateChatPreambleSelectionRequest::decode(&named).is_err());
        let mut bad = good;
        bad["chatId"] = json!("invalid");
        bad["expectedRevision"] = json!(-1);
        assert_eq!(
            UpdateChatPreambleSelectionRequest::decode(&bad)
                .unwrap_err()
                .message,
            "expectedRevision must be a nonnegative integer"
        );
        bad["extra"] = json!(true);
        bad["12"] = json!(true);
        bad["3"] = json!(true);
        assert_eq!(
            UpdateChatPreambleSelectionRequest::decode(&bad)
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

    #[test]
    fn preview_checks_executor_before_tags_and_preserves_explicit_order_errors() {
        let mut raw = json!({"tags":false,"projectPath":" /project ","agentId":"codex","executorId":false,"orderedPreambleIds":null});
        for (field, replacement, message) in [
            ("executorId", Value::Null, "executorId is invalid"),
            ("tags", json!([]), "tags must be an array of strings"),
            (
                "orderedPreambleIds",
                json!([]),
                "orderedPreambleIds must be an array",
            ),
        ] {
            assert_eq!(
                PreambleSelectionPreviewRequest::decode(&raw)
                    .unwrap_err()
                    .message,
                message
            );
            raw[field] = replacement;
        }
        let reply = PreambleSelectionPreviewRequest::decode(&raw).unwrap();
        assert_eq!(reply.project_path, " /project ");
        assert!(reply.executor_id.is_absent());
        assert_eq!(reply.ordered_preamble_ids, Some(Vec::new()));
    }
}
