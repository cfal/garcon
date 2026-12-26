use std::rc::Rc;

use garcon_agents_common::execution::{
    admission::assert_execution_open, runtime_events::AgentRuntimeOperation,
};
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{ClaudeThinkingMode, PermissionMode, ThinkingMode},
};
use garcon_interface::{
    execution::AgentExecutionAdmission, resources::ExecutorResult,
    transcript::AgentNativeSessionRef,
};
use indexmap::IndexMap;

use crate::{native_fork::ClaudeNativeForkPlan, session_options::ClaudeSessionOptions};

pub(crate) struct ClaudeExecutionRequest {
    pub proxy: crate::execution::ClaudeLaunchProxy,
    pub chat_id: String,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub claude_thinking_mode: Option<ClaudeThinkingMode>,
    pub execution_admission: Option<Rc<dyn AgentExecutionAdmission>>,
    pub command: String,
    pub images: Vec<AgentAttachment>,
    pub env_overrides: Option<IndexMap<String, String>>,
    pub native_session: Option<AgentNativeSessionRef>,
    pub operation: AgentRuntimeOperation,
}

impl ClaudeExecutionRequest {
    pub(crate) fn session_options(&self, agent_session_id: &str) -> ClaudeSessionOptions {
        ClaudeSessionOptions {
            agent_session_id: agent_session_id.to_owned(),
            chat_id: self.chat_id.clone(),
            project_path: self.project_path.clone(),
            model: self.model.clone(),
            permission_mode: self.permission_mode,
            thinking_mode: self.thinking_mode,
            claude_thinking_mode: self.claude_thinking_mode,
            env_overrides: self.env_overrides.clone(),
        }
    }
}

pub(crate) struct ClaudeStartRequest {
    pub execution: ClaudeExecutionRequest,
    pub agent_session_id: String,
    pub on_session_activated: Option<Rc<dyn Fn()>>,
    pub native_fork: Option<ClaudeNativeForkPlan>,
}

pub(crate) struct ClaudeResumeRequest {
    pub execution: ClaudeExecutionRequest,
    pub agent_session_id: String,
}

pub(crate) struct ClaudeProjectPathUpdate {
    pub chat_id: String,
    pub agent_session_id: Option<String>,
}

pub(crate) fn assert_claude_execution_open(
    admission: Option<&dyn AgentExecutionAdmission>,
) -> ExecutorResult<()> {
    admission.map_or(Ok(()), assert_execution_open)
}
