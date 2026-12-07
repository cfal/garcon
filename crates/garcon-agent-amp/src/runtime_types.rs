//! Ports `server-agents/amp/src/agents/amp/runtime-types.ts` (TypeScript reference).

use std::rc::Rc;

use garcon_agents_common::execution::{
    admission::{assert_execution_open, mark_execution_started},
    runtime_events::AgentRuntimeOperation,
};
use garcon_contract::{agent_execution::AgentAttachment, chat_modes::PermissionMode};
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};

pub struct AmpExecutionRequest {
    pub chat_id: String,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub attachments: Vec<AgentAttachment>,
    pub operation: AgentRuntimeOperation,
    pub admission: Option<Rc<dyn AgentExecutionAdmission>>,
}

pub type OnSessionActivated = Rc<dyn Fn(&AmpStartedSession) -> ExecutorResult<()>>;

pub struct AmpStartRequest {
    pub execution: AmpExecutionRequest,
    pub command: String,
    pub on_session_activated: Option<OnSessionActivated>,
}

pub struct AmpResumeRequest {
    pub start: AmpStartRequest,
    pub agent_session_id: String,
}

pub struct AmpStartedSession {
    pub agent_session_id: String,
    pub native_path: Option<String>,
}

pub fn assert_amp_execution_open(request: &AmpExecutionRequest) -> ExecutorResult<()> {
    match &request.admission {
        Some(admission) => assert_execution_open(admission.as_ref()),
        None => Ok(()),
    }
}

pub async fn mark_amp_execution_started(request: &AmpExecutionRequest) -> ExecutorResult<()> {
    match &request.admission {
        Some(admission) => mark_execution_started(admission.as_ref()).await,
        None => Ok(()),
    }
}
