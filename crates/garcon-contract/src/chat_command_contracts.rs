mod control_requests;
mod fork_requests;
mod project_path_request;
mod queue_entry_requests;
mod request_fields;
mod responses;
mod run_requests;
mod start_request;
pub use responses::*;
pub use start_request::StartChatBody;

use garcon_js::{OptionalNullable, json::Opaque};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::{Map, Value};

use crate::{
    agent_integration::AgentSettingsEnvelope,
    api_providers::ApiProtocol,
    async_user_questions::AsyncQuestionReply,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_transient_feed::ChatTransientControlAction,
    executors::ExecutorId,
    preambles::{PreambleId, parse_preamble_selection_ids},
    user_message_presentation::UserMessagePresentation,
    ws_requests::AgentCommandImage,
};

pub use crate::ask_user_question_response::{
    ASK_USER_QUESTION_MAX_ANSWERS, ASK_USER_QUESTION_MAX_SELECTED_OPTIONS,
    AskUserQuestionAnswerPayload, AskUserQuestionDecisionResponse,
    normalize_ask_user_question_decision_response,
};
pub use crate::command_request_validation::{
    COMMAND_CORRELATION_ID_MAX_BYTES, CommandRequestValidationError, QUEUE_ENTRY_ID_MAX_BYTES,
    is_command_correlation_id_within_limit, is_queue_entry_id_within_limit,
};

type ValidationError = CommandRequestValidationError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatStartOrigin {
    AgentCommand,
    Interactive,
    Cli,
    Scheduled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientChatStartOrigin {
    Interactive,
    Cli,
}

pub fn records_startup_preferences(origin: ChatStartOrigin) -> bool {
    origin == ChatStartOrigin::Interactive
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "fork_requests::ForkChatBody")]
pub struct ForkChatCommandRequest {
    pub source_chat_id: ChatId,
    pub chat_id: ChatId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub up_to_ordinal: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_handoff_fork: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_view_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "fork_requests::DeleteChatBody")]
pub struct DeleteChatCommandRequest {
    pub chat_id: ChatId,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartChatCommandRequest {
    pub origin: ClientChatStartOrigin,
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: ChatId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_chat_id: Option<ChatId>,
    pub agent_id: String,
    pub project_path: String,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub executor_id: OptionalNullable<ExecutorId>,
    pub model: String,
    #[serde(flatten)]
    pub routing: CommandRoutingOverrides,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub agent_settings: AgentSettingsEnvelope,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<AgentCommandImage>>,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_message_presentation: Option<UserMessagePresentation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ordered_preamble_ids: Option<Vec<PreambleId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRoutingOverrides {
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub api_provider_id: OptionalNullable<String>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub model_endpoint_id: OptionalNullable<String>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub model_protocol: OptionalNullable<ApiProtocol>,
}

impl CommandRoutingOverrides {
    fn is_absent(&self) -> bool {
        self.api_provider_id.is_absent()
            && self.model_endpoint_id.is_absent()
            && self.model_protocol.is_absent()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionFallbackPolicy {
    RequireExplicitBypass,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "run_requests::AgentRunBody")]
pub struct AgentRunCommandRequest {
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excluded_resend_ordinals: Option<Vec<u64>>,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<AgentCommandImage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_mode: Option<ThinkingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_settings: Option<AgentSettingsEnvelope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(flatten)]
    pub routing: CommandRoutingOverrides,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_agent_ownership_epoch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags_to_add: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_fallback_policy: Option<PermissionFallbackPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff: Option<AgentHandoffRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_message_presentation: Option<UserMessagePresentation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question_reply: Option<AsyncQuestionReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_preamble_ids: Option<Vec<PreambleId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentHandoffTarget {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    pub agent_id: String,
    pub model: String,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub api_provider_id: OptionalNullable<String>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub model_endpoint_id: OptionalNullable<String>,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub model_protocol: OptionalNullable<ApiProtocol>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_mode: Option<ThinkingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_settings: Option<AgentSettingsEnvelope>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "crate::request_json::RequestJson"
)]
pub struct AgentHandoffRequest {
    pub target: AgentHandoffTarget,
    pub expected_agent_ownership_epoch: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "fork_requests::AgentHandoffBody")]
pub struct AgentHandoffCommandRequest {
    pub chat_id: ChatId,
    pub client_request_id: String,
    pub handoff: AgentHandoffRequest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "crate::request_json::RequestJson"
)]
pub struct ForkSourceExpectation {
    pub agent_id: String,
    pub agent_ownership_epoch: String,
    pub transcript_view_id: String,
    pub executor_id: String,
    pub project_path: String,
    pub permission_mode: PermissionMode,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub model_protocol: Option<ApiProtocol>,
    pub provider_revision: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "fork_requests::ForkRunBody")]
pub struct ForkRunCommandRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_source: Option<ForkSourceExpectation>,
    pub client_request_id: String,
    pub client_message_id: String,
    pub source_chat_id: ChatId,
    pub chat_id: ChatId,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_handoff_fork: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<AgentCommandImage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_mode: Option<ThinkingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_settings: Option<AgentSettingsEnvelope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(flatten)]
    pub routing: CommandRoutingOverrides,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueDestination {
    pub agent_id: String,
    pub executor_id: String,
    pub project_path: String,
    pub tail_entry_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "queue_entry_requests::QueueEntryCreateBody"
)]
pub struct QueueEntryCreateCommandRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_queue_destination: Option<QueueDestination>,
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excluded_resend_ordinals: Option<Vec<u64>>,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<AgentCommandImage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_agent_ownership_epoch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff: Option<AgentHandoffRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_preamble_ids: Option<Vec<PreambleId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    from = "queue_entry_requests::QueueEntryReplaceBody"
)]
pub struct QueueEntryReplaceCommandRequest {
    pub client_request_id: String,
    pub chat_id: ChatId,
    pub entry_id: String,
    pub content: String,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    from = "queue_entry_requests::QueueEntryDeleteBody"
)]
pub struct QueueEntryDeleteCommandRequest {
    pub client_request_id: String,
    pub chat_id: ChatId,
    pub entry_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueEntryPlacement {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "queue_entry_requests::QueueEntryMoveBody"
)]
pub struct QueueEntryMoveCommandRequest {
    pub client_request_id: String,
    pub chat_id: ChatId,
    pub entry_id: String,
    pub target_entry_id: String,
    pub placement: QueueEntryPlacement,
    pub expected_reorder_revision: u64,
    pub expected_source_revision: u64,
    pub expected_target_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SteerUnavailableTurnPolicy {
    Reject,
    Queue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "run_requests::SteerBody")]
pub struct SteerCommandRequest {
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question_reply: Option<AsyncQuestionReply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_agent_ownership_epoch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_message_presentation: Option<UserMessagePresentation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_turn_unavailable: Option<SteerUnavailableTurnPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_preamble_ids: Option<Vec<PreambleId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    from = "queue_entry_requests::QueueEntrySteerBody"
)]
pub struct QueueEntrySteerCommandRequest {
    pub client_request_id: String,
    pub chat_id: ChatId,
    pub transcript_view_id: String,
    pub entry_id: String,
    pub expected_revision: u64,
    pub expected_reorder_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PermissionDecisionResponse {
    Structured(AskUserQuestionDecisionResponse),
    Provider(Opaque),
}

impl<'de> Deserialize<'de> for PermissionDecisionResponse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let response = Opaque::deserialize(deserializer)?;
        if !response.is_object() {
            return Err(D::Error::custom("response must be an object"));
        }
        Ok(Self::Provider(response))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionDecisionPayload {
    pub allow: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub always_allow: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<PermissionDecisionResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "control_requests::PermissionDecisionBody"
)]
pub struct PermissionDecisionCommandRequest {
    pub client_request_id: String,
    pub chat_id: ChatId,
    pub permission_occurrence_id: String,
    pub allow: bool,
    pub always_allow: bool,
    pub control: ChatTransientControlAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<PermissionDecisionResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "control_requests::AgentStopBody")]
pub struct AgentStopCommandRequest {
    pub client_request_id: String,
    pub chat_id: ChatId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

pub type AgentInterruptAndSendCommandRequest = AgentStopCommandRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactCommandRequest {
    pub client_request_id: String,
    pub chat_id: ChatId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    try_from = "project_path_request::ProjectPathPatchBody"
)]
pub struct ProjectPathPatchRequest {
    pub chat_id: ChatId,
    pub project_path: String,
    pub expected_executor_id: ExecutorId,
    pub expected_agent_ownership_epoch: String,
    pub expected_project_path: String,
}

fn optional_preamble_ids(
    field: &str,
    value: Option<crate::request_json::RequestJson>,
) -> Result<Option<Vec<PreambleId>>, ValidationError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let ids = value
        .as_value()
        .as_array()
        .ok_or_else(|| ValidationError::new(format!("{field} must be an array")))?;
    let values = ids.iter().map(Value::as_str);
    if field == "orderedPreambleIds" {
        crate::preambles::parse_preamble_references(values)
    } else {
        parse_preamble_selection_ids(values)
    }
    .map(Some)
    .map_err(|message| ValidationError::new(format!("{field} {message}")))
}

fn property<'a>(body: &'a Map<String, Value>, name: &str) -> &'a Value {
    body.get(name).unwrap_or(&Value::Null)
}

fn optional_images(
    value: Option<&Value>,
) -> Result<Option<Vec<AgentCommandImage>>, ValidationError> {
    let entries = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(entries)) => entries,
        _ => return Err(ValidationError::new("images must be an array")),
    };
    entries
        .iter()
        .map(|entry| {
            let image = entry
                .as_object()
                .ok_or_else(|| ValidationError::new("images must contain attachment objects"))?;
            let data = property(image, "data")
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| ValidationError::new("attachment data is required"))?
                .to_owned();
            let field = |name| {
                image
                    .get(name)
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            ValidationError::new(format!("attachment {name} must be a string"))
                        })
                    })
                    .transpose()
            };
            Ok(AgentCommandImage {
                data,
                name: field("name")?,
                mime_type: field("mimeType")?,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_modes::{DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE};
    use serde_json::json;

    fn wire(value: &impl Serialize) -> Value {
        garcon_js::json::parse(&serde_json::to_string(value).unwrap()).unwrap()
    }

    #[test]
    fn ordinary_requests_apply_requested_targets_modes_and_project_fields() {
        let chat = "1783725900000000";
        let handoff = json!({
            "target":{"agentId":"codex","model":"fixture","permissionMode":"bypassPermissions"},
            "expectedAgentOwnershipEpoch":"epoch"
        });
        let switch = crate::strict_json::decode::<AgentHandoffCommandRequest>(&json!({
            "chatId":chat,"clientRequestId":"request","handoff":handoff
        }))
        .unwrap();
        assert_eq!(switch.client_request_id, "request");
        assert_eq!(
            switch.handoff.target.permission_mode,
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(switch.handoff.expected_agent_ownership_epoch, "epoch");
        assert_eq!(wire(&switch)["handoff"], handoff);

        let run = crate::strict_json::decode::<AgentRunCommandRequest>(&json!({
            "chatId":chat,"clientRequestId":"run-request","clientMessageId":"message",
            "transcriptViewId":"view","command":"go","permissionMode":"bypassPermissions",
            "model":"fixture-next"
        }))
        .unwrap();
        assert_eq!(run.permission_mode, Some(PermissionMode::BypassPermissions));
        assert_eq!(run.model.as_deref(), Some("fixture-next"));
        assert_eq!(run.handoff, None);

        let run_handoff = crate::strict_json::decode::<AgentRunCommandRequest>(&json!({
            "chatId":chat,"clientRequestId":"run-handoff","clientMessageId":"message-2",
            "transcriptViewId":"view","command":"go","handoff":handoff
        }))
        .unwrap();
        assert_eq!(wire(&run_handoff)["handoff"], handoff);

        let queue = crate::strict_json::decode::<QueueEntryCreateCommandRequest>(&json!({
            "chatId":chat,"clientRequestId":"queue-request","clientMessageId":"message-3",
            "transcriptViewId":"view","content":"later","handoff":handoff,
            "expectedQueueDestination":{
                "agentId":"codex","executorId":"local","projectPath":"/next","tailEntryId":null
            }
        }))
        .unwrap();
        let destination = queue.expected_queue_destination.as_ref().unwrap();
        assert_eq!(destination.project_path, "/next");
        assert_eq!(destination.tail_entry_id, None);

        let project = crate::strict_json::decode::<ProjectPathPatchRequest>(&json!({
            "chatId":chat,"projectPath":"/next","expectedProjectPath":"/old",
            "expectedExecutorId":"local","expectedAgentOwnershipEpoch":"epoch"
        }))
        .unwrap();
        assert_eq!(project.project_path, "/next");
        assert_eq!(project.expected_project_path, "/old");
        assert_eq!(project.expected_executor_id, "local");

        assert_eq!(
            crate::strict_json::decode::<AgentHandoffCommandRequest>(&wire(&switch)).unwrap(),
            switch
        );
        assert_eq!(
            crate::strict_json::decode::<AgentRunCommandRequest>(&wire(&run)).unwrap(),
            run
        );
        assert_eq!(
            crate::strict_json::decode::<AgentRunCommandRequest>(&wire(&run_handoff)).unwrap(),
            run_handoff
        );
        assert_eq!(
            crate::strict_json::decode::<QueueEntryCreateCommandRequest>(&wire(&queue)).unwrap(),
            queue
        );
        assert_eq!(
            crate::strict_json::decode::<ProjectPathPatchRequest>(&wire(&project)).unwrap(),
            project
        );
    }

    #[test]
    fn normalizes_start_modes_and_tags_without_rewriting_the_prompt_or_path() {
        let request = crate::strict_json::decode::<StartChatCommandRequest>(&json!({
            "origin":"interactive","clientRequestId":" request ","clientMessageId":" message ",
            "chatId":"1783725900000000","agentId":"codex","projectPath":" /work ",
            "model":" fixture-model ","agentSettings":{"ownerId":"codex","schemaVersion":1,"values":{}},
            "permissionMode":"invalid","thinkingMode":"invalid","command":" hello ",
            "tags":["Review Needed"," review-needed ","QA"],"orderedPreambleIds":[],
        })).unwrap();
        assert_eq!(request.client_request_id, "request");
        assert_eq!(request.project_path, " /work ");
        assert_eq!(request.command, " hello ");
        assert_eq!(request.tags, ["qa", "review-needed"]);
        assert_eq!(request.permission_mode, DEFAULT_PERMISSION_MODE);
        assert_eq!(request.thinking_mode, DEFAULT_THINKING_MODE);
        assert_eq!(wire(&request)["orderedPreambleIds"], json!([]));
        assert!(wire(&request).get("executorId").is_none());
        let mut named = wire(&request);
        named["orderedPreambleIds"] = json!(["11111111-1111-4111-8111-111111111111:member"]);
        let decoded = crate::strict_json::decode::<StartChatCommandRequest>(&named).unwrap();
        assert_eq!(
            wire(&decoded)["orderedPreambleIds"],
            named["orderedPreambleIds"]
        );
    }

    #[test]
    fn requires_the_model_and_preserves_explicit_null_routing_overrides() {
        let mut input = json!({
            "clientRequestId":"request","clientMessageId":"message","chatId":"1783725900000000",
            "transcriptViewId":"view","command":"fixture","modelEndpointId":null,
        });
        let read = |input: &Value| serde_json::from_value::<AgentRunCommandRequest>(input.clone());
        assert!(
            read(&input)
                .unwrap_err()
                .to_string()
                .contains("model is required with routing overrides")
        );
        input["model"] = json!("fixture");
        assert!(
            read(&input)
                .unwrap_err()
                .to_string()
                .contains("apiProviderId is required with modelEndpointId")
        );
        input["apiProviderId"] = Value::Null;
        let request = wire(&read(&input).unwrap());
        assert_eq!(
            read(&serde_json::to_value(&request).unwrap()).unwrap(),
            read(&input).unwrap()
        );
        assert!(request["apiProviderId"].is_null());
        assert!(request["modelEndpointId"].is_null());
        assert!(request.get("modelProtocol").is_none());
    }
}
