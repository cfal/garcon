use std::rc::Rc;

use garcon_contract::{
    agent_execution::AgentAttachment,
    chat_modes::{PermissionMode, ThinkingMode},
};
use garcon_interface::{execution::AgentExecutionAdmission, resources::ExecutorResult};
use tokio_util::sync::CancellationToken;

use crate::execution::{
    admission::{assert_execution_open, mark_execution_started},
    runtime_events::AgentRuntimeOperation,
};

pub struct CliExecutionRequest {
    pub chat_id: String,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub operation: AgentRuntimeOperation,
    pub admission: Option<Rc<dyn AgentExecutionAdmission>>,
}

impl CliExecutionRequest {
    pub fn assert_open(&self) -> ExecutorResult<()> {
        match &self.admission {
            Some(admission) => assert_execution_open(admission.as_ref()),
            None => Ok(()),
        }
    }

    pub async fn mark_started(&self) -> ExecutorResult<()> {
        match &self.admission {
            Some(admission) => mark_execution_started(admission.as_ref()).await,
            None => Ok(()),
        }
    }

    pub fn signal(&self) -> Option<&CancellationToken> {
        self.admission.as_ref().map(|admission| admission.signal())
    }
}

pub type OnSessionActivated = Rc<dyn Fn(&CliStartedSession) -> ExecutorResult<()>>;

pub struct CliStartRequest {
    pub execution: CliExecutionRequest,
    pub command: String,
    pub attachments: Vec<AgentAttachment>,
    pub on_session_activated: Option<OnSessionActivated>,
}

pub struct CliResumeRequest {
    pub start: CliStartRequest,
    pub agent_session_id: String,
}

#[derive(Clone)]
pub struct CliStartedSession {
    pub agent_session_id: String,
    pub native_path: Option<String>,
}
