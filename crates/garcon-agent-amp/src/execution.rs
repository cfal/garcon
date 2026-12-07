//! Ports `server-agents/amp/src/agents/amp/execution.ts` (TypeScript reference).

use std::{cell::RefCell, rc::Rc};

use async_trait::async_trait;
use garcon_agents_common::{
    execution::{
        admission::assert_execution_open,
        control_adapters::RuntimeSteering,
        runtime_events::{
            AgentRuntimeEvent, AgentRuntimeExecution, AgentRuntimeExecutionContext,
            AgentRuntimePublisher, AgentRuntimeResumeRequest, AgentRuntimeStartRequest,
            RuntimeSteerRequest, RuntimeSteerTarget, runtime_operation,
        },
    },
    native_session::path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};
use garcon_contract::{
    agent_execution::AgentAttachment, transcript_seed::receipt_for_carried_context,
};
use garcon_interface::{
    execution::AgentRunningSession, producer::AgentEstablishedSession, resources::ExecutorResult,
    services::AgentSteerResult,
};

use crate::{
    amp_cli::AmpCliRuntime,
    runtime_types::{AmpExecutionRequest, AmpResumeRequest, AmpStartRequest, AmpStartedSession},
};

pub struct AmpExecution {
    pub runtime: Rc<AmpCliRuntime>,
    pub native_sessions: Rc<PathNativeSessionCodec>,
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for AmpExecution {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        assert_execution_open(request.context.admission.as_ref())?;
        let seed = request
            .carried_context
            .as_ref()
            .map_or("", |context| context.prefix.as_str());
        let command = format!("{seed}{}", request.prompt);
        let cached = RefCell::<Option<AgentEstablishedSession>>::new(None);
        let establish = Rc::new({
            let native_sessions = self.native_sessions.clone();
            let publish = publish.clone();
            move |result: &AmpStartedSession| -> ExecutorResult<AgentEstablishedSession> {
                if let Some(session) = &*cached.borrow() {
                    return Ok(session.clone());
                }
                let session = AgentEstablishedSession {
                    agent_session_id: result.agent_session_id.clone(),
                    native_session: native_sessions.encode(PathNativeSessionValue {
                        path: result.native_path.clone(),
                        agent_session_id: Some(result.agent_session_id.clone()),
                        model_endpoint_id: None,
                    }),
                    native_seed_receipt: receipt_for_carried_context(
                        request.carried_context.as_ref(),
                        &result.agent_session_id,
                        None,
                    )?,
                };
                cached.replace(Some(session.clone()));
                publish(AgentRuntimeEvent::Session {
                    session: session.clone(),
                });
                Ok(session)
            }
        });
        let result = self
            .runtime
            .start_session(AmpStartRequest {
                execution: execution_fields(request.context, request.attachments, publish),
                command,
                on_session_activated: Some(Rc::new({
                    let establish = establish.clone();
                    move |result| establish(result).map(|_| ())
                })),
            })
            .await?;
        establish(&result)
    }

    async fn resume(
        &self,
        request: AgentRuntimeResumeRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<()> {
        self.runtime
            .run_turn(AmpResumeRequest {
                agent_session_id: request.agent_session_id,
                start: AmpStartRequest {
                    execution: execution_fields(request.context, request.attachments, publish),
                    command: request.prompt,
                    on_session_activated: None,
                },
            })
            .await
    }

    async fn abort(&self, session_id: &str) -> ExecutorResult<bool> {
        self.runtime.abort(session_id).await
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.runtime.running_sessions()
    }
}

#[async_trait(?Send)]
impl RuntimeSteering for AmpExecution {
    fn capture_target(&self, session_id: &str) -> Option<RuntimeSteerTarget> {
        self.runtime.capture_steer_target(session_id)
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        self.runtime.steer(request).await
    }
}

fn execution_fields(
    context: AgentRuntimeExecutionContext,
    attachments: Vec<AgentAttachment>,
    publish: AgentRuntimePublisher,
) -> AmpExecutionRequest {
    AmpExecutionRequest {
        chat_id: context.chat_id,
        project_path: context.project_path,
        model: context.model,
        permission_mode: context.permission_mode,
        attachments,
        operation: runtime_operation(context.run_id, publish),
        admission: Some(context.admission),
    }
}
