use std::{error::Error, rc::Rc};

use futures::future::LocalBoxFuture;

use indexmap::{IndexMap, IndexSet};
use serde::Serialize;

use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentEndpointSelection},
    agent_integration::AgentSettingsEnvelope,
    api_providers::ApiProtocol,
    async_user_questions::AsyncQuestionReply,
    chat_id::ChatId,
    chat_modes::{
        DEFAULT_PERMISSION_MODE, DEFAULT_THINKING_MODE, PermissionMode, ThinkingMode,
        normalize_permission_mode, normalize_thinking_mode,
    },
    ws_requests::AgentCommandImage,
};
use garcon_interface::{
    execution::{AgentExecutionAdmission, AgentExecutionSubmission, WorkflowInputJson},
    transcript::AgentNativeSessionRef,
};
use garcon_js::{Number, OptionalNullable, json::Opaque};
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionInput;
use serde_json::Value;

pub use crate::command_ledger::{
    DeferredForkSourceAffinity, DeferredNativeFork, NativeForkCleanup, StartedAgentSession,
};
use crate::{
    turn_identity::{TurnCommandType, TurnIdentity},
    types::ExecutionOperationResult,
};

#[derive(Debug, Clone, Default)]
pub struct PersistedChatExecutionConfig {
    pub executor_id: OptionalNullable<String>,
    pub project_path: Option<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    pub thinking_mode: Option<String>,
    pub agent_settings_by_id: Option<IndexMap<String, AgentSettingsEnvelope>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequiredChatExecutionConfig {
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub executor_id: OptionalNullable<String>,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub agent_settings_by_id: IndexMap<String, AgentSettingsEnvelope>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MissingChatExecutionConfig {
    #[error("Session not initialized: {0}")]
    Session(String),
    #[error("Chat {0} is missing projectPath")]
    ProjectPath(String),
    #[error("Chat {0} is missing model")]
    Model(String),
}

pub fn require_chat_execution_config(
    chat_id: &str,
    entry: Option<&PersistedChatExecutionConfig>,
) -> Result<RequiredChatExecutionConfig, MissingChatExecutionConfig> {
    let entry = entry.ok_or_else(|| MissingChatExecutionConfig::Session(chat_id.into()))?;
    let project_path = entry
        .project_path
        .as_ref()
        .filter(|path| !path.is_empty())
        .ok_or_else(|| MissingChatExecutionConfig::ProjectPath(chat_id.into()))?;
    let model = entry
        .model
        .as_ref()
        .filter(|model| !model.is_empty())
        .ok_or_else(|| MissingChatExecutionConfig::Model(chat_id.into()))?;
    Ok(RequiredChatExecutionConfig {
        executor_id: entry.executor_id.clone(),
        project_path: project_path.clone(),
        model: model.clone(),
        permission_mode: normalize_permission_mode(
            &mode_value(entry.permission_mode.as_deref()),
            DEFAULT_PERMISSION_MODE,
        ),
        thinking_mode: normalize_thinking_mode(
            &mode_value(entry.thinking_mode.as_deref()),
            DEFAULT_THINKING_MODE,
        ),
        agent_settings_by_id: entry.agent_settings_by_id.clone().unwrap_or_default(),
    })
}

fn mode_value(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |value| Value::String(value.into()))
}

pub fn assert_execution_admission_open(
    admission: Option<&dyn AgentExecutionAdmission>,
    abort_reason: impl FnOnce() -> Box<dyn Error>,
) -> ExecutionOperationResult<()> {
    if let Some(admission) = admission.filter(|admission| admission.signal().is_cancelled()) {
        return Err(admission
            .abort_reason()
            .map_or_else(abort_reason, Into::into));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PreparedAgentPrompt {
    NoDispatch,
    Dispatch {
        prompt: String,
        outbound_prompt: String,
        attachments: Vec<AgentAttachment>,
        excluded_ordinals: IndexSet<u64>,
        view_id: String,
        prompt_start_ordinal: Option<u64>,
        submission: Option<Box<AgentExecutionSubmission>>,
    },
}

#[derive(Debug, Clone)]
pub struct AgentSessionSettingsPatch {
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub agent_settings_patch: Option<IndexMap<String, Opaque>>,
    pub model: Option<String>,
    pub api_provider_id: OptionalNullable<String>,
    pub model_endpoint_id: OptionalNullable<String>,
    pub model_protocol: OptionalNullable<ApiProtocol>,
    pub if_settings_recovery_pending: bool,
}

impl Default for AgentSessionSettingsPatch {
    fn default() -> Self {
        Self {
            permission_mode: None,
            thinking_mode: None,
            agent_settings_patch: None,
            model: None,
            api_provider_id: OptionalNullable::ABSENT,
            model_endpoint_id: OptionalNullable::ABSENT,
            model_protocol: OptionalNullable::ABSENT,
            if_settings_recovery_pending: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkValidationPhase {
    Admission,
    Dispatch,
}

#[derive(Clone)]
pub struct NativeForkTurnPlan {
    deferred: DeferredNativeFork,
    assert_source: Rc<dyn Fn(ForkValidationPhase) -> ExecutionOperationResult<()>>,
    probe_admission: Rc<dyn Fn() -> LocalBoxFuture<'static, ExecutionOperationResult<()>>>,
}

impl std::fmt::Debug for NativeForkTurnPlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NativeForkTurnPlan")
            .field("deferred", &self.deferred)
            .finish_non_exhaustive()
    }
}

impl NativeForkTurnPlan {
    pub fn new(
        deferred: DeferredNativeFork,
        assert_source: Rc<dyn Fn(ForkValidationPhase) -> ExecutionOperationResult<()>>,
    ) -> Self {
        Self {
            deferred,
            assert_source,
            probe_admission: Rc::new(|| Box::pin(async { Ok(()) })),
        }
    }

    pub fn with_admission_probe(
        mut self,
        probe: Rc<dyn Fn() -> LocalBoxFuture<'static, ExecutionOperationResult<()>>>,
    ) -> Self {
        self.probe_admission = probe;
        self
    }

    pub fn deferred(&self) -> &DeferredNativeFork {
        &self.deferred
    }

    pub fn fork(&self) -> &Opaque {
        &self.deferred.fork
    }

    pub async fn check_admission(&self) -> ExecutionOperationResult<()> {
        (self.probe_admission)().await?;
        (self.assert_source)(ForkValidationPhase::Admission)
    }

    pub fn check_runtime(&self) -> ExecutionOperationResult<()> {
        (self.assert_source)(ForkValidationPhase::Dispatch)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ForkedAgentSessionOutcome {
    Materialized {
        session: StartedAgentSession,
        cleanup: Box<NativeForkCleanup>,
    },
    OnStart {
        fork: Opaque,
        scope: garcon_interface::resources::AgentResourceScope,
    },
    Unmaterialized,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrepareProjectPathUpdateRequest {
    pub chat_id: ChatId,
    pub agent_session_id: Option<String>,
    pub previous_project_path: String,
    pub next_project_path: String,
    pub native_session: Option<AgentNativeSessionRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextPreparationPhase {
    CompactingContext,
    StartingAgent,
}

pub(crate) type ContextPreparationListener =
    Rc<dyn Fn(ContextPreparationPhase) -> ExecutionOperationResult<()>>;

#[derive(Clone)]
pub struct StartSessionOptions {
    pub on_context_preparation: Option<ContextPreparationListener>,
    pub images: Option<Vec<AgentCommandImage>>,
    pub model: Option<String>,
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub agent_settings: Option<AgentSettingsEnvelope>,
    pub project_path: Option<String>,
    pub client_request_id: Option<String>,
    pub client_message_id: Option<String>,
    pub turn_id: Option<String>,
    pub command_type: Option<TurnCommandType>,
    pub execution_admission: Option<Rc<dyn AgentExecutionAdmission>>,
    pub api_provider_id: OptionalNullable<String>,
    pub model_endpoint_id: OptionalNullable<String>,
    pub dispatch_deadline: Option<f64>,
    pub workflow_input: Option<WorkflowInputJson>,
    pub approved_endpoint: Option<garcon_contract::agent_execution::AgentCredentialReference>,
    pub managed_script_origin: bool,
    pub script_control_guard: Option<crate::control_state::ScriptControlCheck>,
    pub script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
}

#[derive(Clone, Default)]
pub struct CompactSessionOptions {
    pub instructions: Option<String>,
    pub client_request_id: Option<String>,
    pub turn_id: Option<String>,
    pub execution_admission: Option<Rc<dyn AgentExecutionAdmission>>,
}

#[derive(Clone)]
pub struct RunAgentTurnOptions {
    pub images: Option<Vec<AgentCommandImage>>,
    pub model: Option<String>,
    pub api_provider_id: OptionalNullable<String>,
    pub model_endpoint_id: OptionalNullable<String>,
    pub model_protocol: OptionalNullable<ApiProtocol>,
    pub permission_mode: Option<PermissionMode>,
    pub thinking_mode: Option<ThinkingMode>,
    pub agent_settings: Option<AgentSettingsEnvelope>,
    pub question_reply: Option<AsyncQuestionReply>,
    pub inter_agent_message:
        Option<garcon_contract::chat_message_coercion::InterAgentMessageMetadata>,
    pub client_request_id: Option<String>,
    pub client_message_id: Option<String>,
    pub transcript_view_id: Option<String>,
    pub excluded_resend_ordinals: Option<Vec<Number>>,
    pub turn_id: Option<String>,
    pub command_type: Option<TurnCommandType>,
    pub execution_admission: Option<Rc<dyn AgentExecutionAdmission>>,
    pub integration_endpoint: OptionalNullable<AgentEndpointSelection>,
    pub created_at: Option<String>,
    pub approved_endpoint: Option<garcon_contract::agent_execution::AgentCredentialReference>,
    pub managed_script_origin: bool,
    pub script_control_guard: Option<crate::control_state::ScriptControlCheck>,
    pub workflow_control_guard: Option<crate::workflow_control::WorkflowControlCheck>,
    pub run_dispatch_fence: Option<crate::session_commands::RunDispatchFence>,
    pub fork_dispatch_fence: Option<crate::fork_commands::ForkDispatchFence>,
    pub native_fork: Option<NativeForkTurnPlan>,
    pub cli_authority: Option<garcon_interface::domain_error::AssertAuthority>,
    pub literal_script_reply: bool,
    pub script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
}

impl Default for RunAgentTurnOptions {
    fn default() -> Self {
        Self {
            images: None,
            model: None,
            api_provider_id: OptionalNullable::ABSENT,
            model_endpoint_id: OptionalNullable::ABSENT,
            model_protocol: OptionalNullable::ABSENT,
            permission_mode: None,
            thinking_mode: None,
            agent_settings: None,
            question_reply: None,
            inter_agent_message: None,
            client_request_id: None,
            client_message_id: None,
            transcript_view_id: None,
            excluded_resend_ordinals: None,
            turn_id: None,
            command_type: None,
            execution_admission: None,
            integration_endpoint: OptionalNullable::ABSENT,
            created_at: None,
            approved_endpoint: None,
            managed_script_origin: false,
            script_control_guard: None,
            workflow_control_guard: None,
            run_dispatch_fence: None,
            fork_dispatch_fence: None,
            native_fork: None,
            cli_authority: None,
            literal_script_reply: false,
            script_profile: garcon_contract::script_permissions::ScriptTurnProfile::Unattended,
        }
    }
}

impl RunAgentTurnOptions {
    pub(crate) fn model_selection<'a>(
        &'a self,
        chat: &'a ChatRegistryEntry,
    ) -> ModelSelectionInput<'a> {
        fn selected<'a>(
            option: &'a OptionalNullable<String>,
            stored: Option<&'a str>,
        ) -> Option<&'a str> {
            if option.is_absent() {
                stored
            } else {
                option.as_deref()
            }
        }
        ModelSelectionInput {
            executor_id: chat.executor_id.as_deref(),
            agent_id: Some(&chat.agent_id),
            model: self.model.as_deref().unwrap_or(&chat.model),
            api_provider_id: selected(&self.api_provider_id, chat.api_provider_id.as_deref()),
            model_endpoint_id: selected(&self.model_endpoint_id, chat.model_endpoint_id.as_deref()),
        }
    }

    pub(crate) fn identity(&self) -> TurnIdentity {
        TurnIdentity {
            turn_id: self.turn_id.clone(),
            client_request_id: self.client_request_id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentSteerOptions {
    pub question_reply: Option<AsyncQuestionReply>,
    pub inter_agent_message:
        Option<garcon_contract::chat_message_coercion::InterAgentMessageMetadata>,
    pub client_request_id: String,
    pub client_message_id: String,
    pub transcript_view_id: String,
}
