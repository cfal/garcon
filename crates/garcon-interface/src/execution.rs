use std::rc::Rc;

use async_trait::async_trait;
pub use garcon_contract::workflows::WORKFLOW_INPUT_JSON_MAX_BYTES;
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentEndpointSelection},
    agent_integration::AgentSettingsEnvelope,
    async_user_questions::AsyncQuestionReply,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{UserMessagePresentation, parse_stored_user_message_presentation},
    transcript_seed::CarriedContext,
};
use garcon_js::{OptionalNullable, json::Opaque};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    resources::{
        AgentProducerBinding, AgentProjectPathPreparation, AgentResourceRef, ExecutorCallOptions,
        ExecutorResult,
    },
    transcript::{AgentChatReference, AgentNativeSessionRef},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionConfiguration {
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub settings: AgentSettingsEnvelope,
    pub endpoint: Option<AgentEndpointSelection>,
}

#[derive(Debug, Clone)]
pub struct AgentProjectPathUpdateRequest {
    pub chat: AgentChatReference,
    pub next_project_path: String,
    pub signal: CancellationToken,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPrepareProjectPathUpdateRequest {
    pub chat: AgentChatReference,
    pub next_project_path: String,
}

#[async_trait(?Send)]
pub trait AgentProjectPathUpdatePreparation {
    fn native_session(&self) -> OptionalNullable<&AgentNativeSessionRef>;
    async fn commit(&self) -> ExecutorResult<()>;
    async fn rollback(&self) -> ExecutorResult<()>;
}

#[async_trait(?Send)]
pub trait AgentExecutionAdmission {
    fn signal(&self) -> &CancellationToken;
    fn abort_reason(&self) -> Option<String> {
        None
    }
    async fn mark_started(&self) -> ExecutorResult<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunningSession {
    pub agent_session_id: String,
    pub status: Option<String>,
    pub started_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigurationValidationRequest {
    pub configuration: AgentSessionConfiguration,
    pub agent_session_id: Option<String>,
}

#[async_trait(?Send)]
pub trait AgentConfigurationValidation {
    async fn validate(
        &self,
        configuration: AgentSessionConfiguration,
        agent_session_id: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionConfigurationUpdate {
    #[serde(flatten)]
    pub configuration: AgentSessionConfiguration,
    pub permission_mode_explicit: bool,
}

#[async_trait(?Send)]
pub trait AgentSessionConfigurationUpdates {
    async fn apply(
        &self,
        agent_session_id: &str,
        configuration: AgentSessionConfigurationUpdate,
        previous_configuration: AgentSessionConfiguration,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()>;
}

#[async_trait(?Send)]
pub trait AgentProjectPathUpdates {
    async fn prepare(
        &self,
        request: AgentPrepareProjectPathUpdateRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentPreparedProjectPathUpdate>>;
    async fn commit(
        &self,
        preparation: AgentProjectPathPreparation,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()>;
    async fn rollback(
        &self,
        preparation: AgentProjectPathPreparation,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPreparedProjectPathUpdate {
    pub preparation: AgentProjectPathPreparation,
    #[serde(
        default = "absent_native_session",
        skip_serializing_if = "OptionalNullable::is_absent"
    )]
    pub native_session: OptionalNullable<AgentNativeSessionRef>,
}

fn absent_native_session() -> OptionalNullable<AgentNativeSessionRef> {
    OptionalNullable::ABSENT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentExecutionKind {
    Execution,
}

pub type AgentExecutionHandle = AgentResourceRef<AgentExecutionKind>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutionSubmission {
    pub client_message_id: Option<String>,
    pub timestamp: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_presentation"
    )]
    pub presentation: Option<UserMessagePresentation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question_reply: Option<AsyncQuestionReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_input_json: Option<WorkflowInputJson>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WorkflowInputJson(String);

impl WorkflowInputJson {
    pub fn parse(text: &str) -> Result<Self, WorkflowInputJsonError> {
        validate_workflow_input_json(text)?;
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for WorkflowInputJson {
    type Error = WorkflowInputJsonError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        validate_workflow_input_json(&text)?;
        Ok(Self(text))
    }
}

impl From<WorkflowInputJson> for String {
    fn from(input: WorkflowInputJson) -> Self {
        input.0
    }
}

fn validate_workflow_input_json(text: &str) -> Result<(), WorkflowInputJsonError> {
    if text.len() > WORKFLOW_INPUT_JSON_MAX_BYTES {
        return Err(WorkflowInputJsonError::TooLarge { bytes: text.len() });
    }
    match garcon_js::json::parse_well_formed(text) {
        Ok(Value::Object(_)) => Ok(()),
        Ok(_) => Err(WorkflowInputJsonError::NotObject),
        Err(error) => Err(WorkflowInputJsonError::Malformed(error.to_string())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowInputJsonError {
    TooLarge { bytes: usize },
    NotObject,
    Malformed(String),
}

impl std::fmt::Display for WorkflowInputJsonError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { bytes } => write!(
                formatter,
                "Workflow input JSON is {bytes} bytes; the limit is {WORKFLOW_INPUT_JSON_MAX_BYTES} bytes of UTF-8."
            ),
            Self::NotObject => formatter.write_str("Workflow input JSON must be a JSON object."),
            Self::Malformed(detail) => {
                write!(
                    formatter,
                    "Workflow input JSON is not well-formed: {detail}"
                )
            }
        }
    }
}

impl std::error::Error for WorkflowInputJsonError {}

fn deserialize_presentation<'de, D: Deserializer<'de>>(
    wire: D,
) -> Result<Option<UserMessagePresentation>, D::Error> {
    let raw = Value::deserialize(wire)?;
    parse_stored_user_message_presentation(Some(&raw)).map_err(D::Error::custom)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutionContext {
    pub chat_id: String,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub settings: AgentSettingsEnvelope,
    pub endpoint: Option<AgentEndpointSelection>,
    pub run_id: String,
    pub producer_binding: AgentProducerBinding,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission: Option<AgentExecutionSubmission>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutionStartRequest {
    #[serde(flatten)]
    pub context: AgentExecutionContext,
    pub prompt: String,
    pub attachments: Vec<AgentAttachment>,
    pub carried_context: Option<CarriedContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_fork: Option<Opaque>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutionResumeRequest {
    #[serde(flatten)]
    pub context: AgentExecutionContext,
    pub agent_session_id: String,
    pub native_session: Option<AgentNativeSessionRef>,
    pub prompt: String,
    pub attachments: Vec<AgentAttachment>,
}

#[async_trait(?Send)]
pub trait AgentExecution {
    async fn start(
        &self,
        request: AgentExecutionStartRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle>;
    async fn resume(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle>;
    async fn start_with_admission(
        &self,
        request: AgentExecutionStartRequest,
        options: Option<ExecutorCallOptions>,
        _admission: Option<Rc<dyn AgentExecutionAdmission>>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.start(request, options).await
    }
    async fn resume_with_admission(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
        _admission: Option<Rc<dyn AgentExecutionAdmission>>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.resume(request, options).await
    }
    async fn abort(
        &self,
        handle: AgentExecutionHandle,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool>;
    async fn running_sessions(
        &self,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<AgentRunningSession>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::{chat_id::ChatId, cli_presentation::CliPresentation};

    #[test]
    fn reply_from_execution_submission_round_trips() {
        let submission = AgentExecutionSubmission {
            client_message_id: Some("reply-message".into()),
            timestamp: "2026-08-28T00:00:00.000Z".into(),
            presentation: Some(UserMessagePresentation::ReplyFrom {
                from_chat_id: Some(ChatId::parse_str("1787974832309199").unwrap()),
                presentation: Some(CliPresentation::Notice),
                title: Some("Synthetic reply".into()),
                collapsed: true,
            }),
            question_reply: None,
            workflow_input_json: None,
        };
        let wire = serde_json::to_string(&submission).unwrap();
        let decoded: AgentExecutionSubmission = garcon_js::json::from_str(&wire).unwrap();
        assert_eq!(decoded, submission);
    }
}
