//! Ports `server-agents/factory/src/agents/factory/runtime-types.ts` (TypeScript reference).

use std::rc::Rc;

use garcon_agents_common::execution::{
    admission::{assert_execution_open, mark_execution_started},
    runtime_events::AgentRuntimeOperation,
};
use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};

pub struct FactoryExecutionRequest {
    pub chat_id: String,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub operation: AgentRuntimeOperation,
    pub execution_admission: Option<Rc<dyn AgentExecutionAdmission>>,
}

pub type OnSessionActivated = Rc<dyn Fn(&FactoryStartedSession) -> ExecutorResult<()>>;

pub struct FactoryStartRequest {
    pub execution: FactoryExecutionRequest,
    pub command: String,
    pub images: Vec<AgentAttachment>,
    pub on_session_activated: Option<OnSessionActivated>,
}

pub struct FactoryResumeRequest {
    pub start: FactoryStartRequest,
    pub agent_session_id: String,
}

#[derive(Clone)]
pub struct FactoryStartedSession {
    pub agent_session_id: String,
    pub native_path: Option<String>,
}

pub fn assert_factory_execution_open(request: &FactoryExecutionRequest) -> ExecutorResult<()> {
    match &request.execution_admission {
        Some(admission) => assert_execution_open(admission.as_ref()),
        None => Ok(()),
    }
}

pub async fn mark_factory_execution_started(
    request: &FactoryExecutionRequest,
) -> ExecutorResult<()> {
    match &request.execution_admission {
        Some(admission) => mark_execution_started(admission.as_ref()).await,
        None => Ok(()),
    }
}
