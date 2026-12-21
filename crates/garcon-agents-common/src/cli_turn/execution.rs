use std::{cell::RefCell, rc::Rc};

use async_trait::async_trait;
use garcon_contract::transcript_seed::receipt_for_carried_context;
use garcon_interface::{
    execution::AgentRunningSession, producer::AgentEstablishedSession, resources::ExecutorResult,
    services::AgentSteerResult,
};

use super::{
    CliTurnProtocol, CliTurnSteering,
    request::{CliExecutionRequest, CliResumeRequest, CliStartRequest, CliStartedSession},
    runtime::CliTurnRuntime,
};
use crate::{
    execution::{
        control_adapters::RuntimeSteering,
        runtime_events::{
            AgentRuntimeEvent, AgentRuntimeExecution, AgentRuntimeExecutionContext,
            AgentRuntimePublisher, AgentRuntimeResumeRequest, AgentRuntimeStartRequest,
            RuntimeSteerRequest, RuntimeSteerTarget, runtime_operation,
        },
    },
    native_session::path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};

pub struct CliTurnExecution<P: CliTurnProtocol> {
    runtime: CliTurnRuntime<P>,
    native_sessions: Rc<PathNativeSessionCodec>,
}

impl<P: CliTurnProtocol> CliTurnExecution<P> {
    pub fn new(runtime: CliTurnRuntime<P>, native_sessions: Rc<PathNativeSessionCodec>) -> Self {
        Self {
            runtime,
            native_sessions,
        }
    }
}

#[async_trait(?Send)]
impl<P: CliTurnProtocol> AgentRuntimeExecution for CliTurnExecution<P> {
    async fn start(
        &self,
        request: AgentRuntimeStartRequest,
        publish: AgentRuntimePublisher,
    ) -> ExecutorResult<AgentEstablishedSession> {
        let seed = request
            .carried_context
            .as_ref()
            .map_or("", |context| context.prefix.as_str());
        let command = format!("{seed}{}", request.prompt);
        let cached = RefCell::<Option<AgentEstablishedSession>>::new(None);
        let establish = Rc::new({
            let native_sessions = Rc::clone(&self.native_sessions);
            let publish = Rc::clone(&publish);
            move |result: &CliStartedSession| -> ExecutorResult<AgentEstablishedSession> {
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
            .start_session(CliStartRequest {
                execution: execution_fields(request.context, publish),
                command,
                attachments: request.attachments,
                on_session_activated: Some(Rc::new({
                    let establish = Rc::clone(&establish);
                    move |session| establish(session).map(|_| ())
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
            .run_turn(CliResumeRequest {
                agent_session_id: request.agent_session_id,
                start: CliStartRequest {
                    execution: execution_fields(request.context, publish),
                    command: request.prompt,
                    attachments: request.attachments,
                    on_session_activated: None,
                },
            })
            .await
    }

    async fn abort(&self, agent_session_id: &str) -> ExecutorResult<bool> {
        self.runtime.abort(agent_session_id).await
    }

    fn running_sessions(&self) -> Vec<AgentRunningSession> {
        self.runtime.running_sessions()
    }
}

#[async_trait(?Send)]
impl<P: CliTurnSteering> RuntimeSteering for CliTurnExecution<P> {
    fn capture_target(&self, agent_session_id: &str) -> Option<RuntimeSteerTarget> {
        self.runtime.capture_steer_target(agent_session_id)
    }

    async fn steer(&self, request: RuntimeSteerRequest) -> ExecutorResult<AgentSteerResult> {
        self.runtime.steer(request).await
    }
}

fn execution_fields(
    context: AgentRuntimeExecutionContext,
    publish: AgentRuntimePublisher,
) -> CliExecutionRequest {
    CliExecutionRequest {
        chat_id: context.chat_id,
        project_path: context.project_path,
        model: context.model,
        permission_mode: context.permission_mode,
        thinking_mode: context.thinking_mode,
        operation: runtime_operation(context.run_id, publish),
        admission: Some(context.admission),
    }
}
