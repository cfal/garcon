//! Ports `server-agents/factory/src/agents/factory/execution.ts` (TypeScript reference).

use std::{cell::RefCell, rc::Rc};

use async_trait::async_trait;
use garcon_agents_common::{
    execution::runtime_events::{
        AgentRuntimeEvent, AgentRuntimeExecution, AgentRuntimeExecutionContext,
        AgentRuntimePublisher, AgentRuntimeResumeRequest, AgentRuntimeStartRequest,
        runtime_operation,
    },
    native_session::path_native_session::{PathNativeSessionCodec, PathNativeSessionValue},
};
use garcon_contract::{
    agent_execution::AgentAttachment, transcript_seed::receipt_for_carried_context,
};
use garcon_interface::{
    execution::AgentRunningSession, producer::AgentEstablishedSession, resources::ExecutorResult,
};

use crate::{
    factory_cli::FactoryCliRuntime,
    runtime_types::{
        FactoryExecutionRequest, FactoryResumeRequest, FactoryStartRequest, FactoryStartedSession,
    },
};

pub struct FactoryExecution {
    pub runtime: Rc<FactoryCliRuntime>,
    pub native_sessions: Rc<PathNativeSessionCodec>,
}

#[async_trait(?Send)]
impl AgentRuntimeExecution for FactoryExecution {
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
            move |result: &FactoryStartedSession| -> ExecutorResult<AgentEstablishedSession> {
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
            .start_session(FactoryStartRequest {
                execution: execution_fields(request.context, publish),
                command,
                images: factory_images(request.attachments),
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
            .run_turn(FactoryResumeRequest {
                start: FactoryStartRequest {
                    execution: execution_fields(request.context, publish),
                    command: request.prompt,
                    images: factory_images(request.attachments),
                    on_session_activated: None,
                },
                agent_session_id: request.agent_session_id,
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

fn execution_fields(
    context: AgentRuntimeExecutionContext,
    publish: AgentRuntimePublisher,
) -> FactoryExecutionRequest {
    FactoryExecutionRequest {
        chat_id: context.chat_id,
        project_path: context.project_path,
        model: context.model,
        permission_mode: context.permission_mode,
        thinking_mode: context.thinking_mode,
        execution_admission: Some(context.admission),
        operation: runtime_operation(context.run_id, publish),
    }
}

fn factory_images(mut attachments: Vec<AgentAttachment>) -> Vec<AgentAttachment> {
    for attachment in &mut attachments {
        if attachment.name.as_deref() == Some("") {
            attachment.name = None;
        }
    }
    attachments
}
