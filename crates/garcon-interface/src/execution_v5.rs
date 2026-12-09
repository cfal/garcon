//! The execution facet: start and resume requests, their context, and the
//! handle of a submitted execution.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentEndpointSelection},
    agent_integration::AgentSettingsEnvelope,
    async_user_questions::AsyncQuestionReply,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::{UserMessagePresentation, parse_user_message_presentation},
    transcript_seed::CarriedContext,
};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;

use crate::{
    execution::{AgentExecutionAdmission, AgentRunningSession},
    resources::{AgentProducerBinding, AgentResourceRef, ExecutorCallOptions, ExecutorResult},
    transcript::AgentNativeSessionRef,
};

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
}

fn deserialize_presentation<'de, D: Deserializer<'de>>(
    wire: D,
) -> Result<Option<UserMessagePresentation>, D::Error> {
    let raw = Value::deserialize(wire)?;
    parse_user_message_presentation(Some(&raw)).map_err(D::Error::custom)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutionContextV5 {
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
pub struct AgentStartRequestV5 {
    #[serde(flatten)]
    pub context: AgentExecutionContextV5,
    pub prompt: String,
    /// Detected before JSON normalization replaces lone surrogates.
    #[serde(skip)]
    pub prompt_had_unpaired_surrogate: bool,
    /// Original JSON string token for a remote launch, when the prompt is ill-formed.
    #[serde(skip)]
    pub raw_prompt: Option<String>,
    pub attachments: Vec<AgentAttachment>,
    pub carried_context: Option<CarriedContext>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentResumeRequestV5 {
    #[serde(flatten)]
    pub context: AgentExecutionContextV5,
    pub agent_session_id: String,
    pub native_session: Option<AgentNativeSessionRef>,
    pub prompt: String,
    /// Detected before JSON normalization replaces lone surrogates.
    #[serde(skip)]
    pub prompt_had_unpaired_surrogate: bool,
    #[serde(skip)]
    pub raw_prompt: Option<String>,
    pub attachments: Vec<AgentAttachment>,
}

#[async_trait(?Send)]
pub trait AgentExecutionV5 {
    async fn start(
        &self,
        request: AgentStartRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle>;
    async fn resume(
        &self,
        request: AgentResumeRequestV5,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle>;
    // Local execution can read the reason alongside the caller's signal.
    // Remote execution forwards cancellation, not its reason.
    async fn start_with_admission(
        &self,
        request: AgentStartRequestV5,
        options: Option<ExecutorCallOptions>,
        _admission: Option<Rc<dyn AgentExecutionAdmission>>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.start(request, options).await
    }
    async fn resume_with_admission(
        &self,
        request: AgentResumeRequestV5,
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
