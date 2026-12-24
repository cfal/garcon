use std::{cell::RefCell, rc::Rc};

use garcon_base::subscription::Subscription;
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_interface::{
    execution::{AgentExecutionContext, AgentExecutionResumeRequest, AgentExecutionStartRequest},
    integration::AgentIntegration,
    producer::{
        AgentProducerBindRequest, AgentProducerEvent, AgentProducerNotification,
        AgentProducerNotificationEvent, AgentRunOutcome,
    },
    resources::{AgentProducerBinding, AgentProducerBindingKind, ExecutorResult},
};
use tokio::sync::Notify;

pub struct ProducerProbe {
    binding: AgentProducerBinding,
    run_ends: Rc<RefCell<Vec<Option<String>>>>,
    ended: Rc<Notify>,
    _unsubscribe: Subscription,
}

impl ProducerProbe {
    pub async fn bind(integration: &AgentIntegration, chat_id: &str) -> ExecutorResult<Self> {
        let binding = AgentProducerBinding {
            scope: integration.producers.scope()?,
            kind: AgentProducerBindingKind::Producer,
            id: chat_id.to_owned(),
        };
        integration
            .producers
            .bind(
                AgentProducerBindRequest {
                    binding: binding.clone(),
                    chat_id: chat_id.to_owned(),
                },
                None,
            )
            .await?;
        let run_ends = Rc::new(RefCell::new(Vec::new()));
        let ended = Rc::new(Notify::new());
        let unsubscribe = integration.producers.subscribe(Rc::new({
            let (binding, run_ends, ended) = (binding.clone(), run_ends.clone(), ended.clone());
            move |notification: AgentProducerNotification| {
                if notification.binding == binding
                    && let AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                        outcome,
                        ..
                    }) = notification.event
                {
                    run_ends.borrow_mut().push(match outcome {
                        AgentRunOutcome::Failed { error } => error.and_then(|error| error.message),
                        AgentRunOutcome::Finished { .. } | AgentRunOutcome::Interrupted => None,
                    });
                    ended.notify_one();
                }
                Ok(())
            }
        }));
        Ok(Self {
            binding,
            run_ends,
            ended,
            _unsubscribe: unsubscribe,
        })
    }

    pub fn start_request(
        &self,
        integration: &AgentIntegration,
        project_path: &str,
        prompt: &str,
    ) -> ExecutorResult<AgentExecutionStartRequest> {
        Ok(AgentExecutionStartRequest {
            context: self.context(integration, project_path)?,
            prompt: prompt.to_owned(),
            attachments: Vec::new(),
            carried_context: None,
            native_fork: None,
        })
    }

    pub fn resume_request(
        &self,
        integration: &AgentIntegration,
        project_path: &str,
        agent_session_id: &str,
        prompt: &str,
    ) -> ExecutorResult<AgentExecutionResumeRequest> {
        Ok(AgentExecutionResumeRequest {
            context: self.context(integration, project_path)?,
            agent_session_id: agent_session_id.to_owned(),
            native_session: None,
            prompt: prompt.to_owned(),
            attachments: Vec::new(),
        })
    }

    pub fn run_ends(&self) -> Vec<Option<String>> {
        self.run_ends.borrow().clone()
    }

    pub async fn run_ended(&self) {
        self.ended.notified().await;
    }

    fn context(
        &self,
        integration: &AgentIntegration,
        project_path: &str,
    ) -> ExecutorResult<AgentExecutionContext> {
        let descriptor = &integration.descriptor;
        Ok(AgentExecutionContext {
            chat_id: self.binding.id.clone(),
            project_path: project_path.to_owned(),
            model: String::new(),
            permission_mode: descriptor
                .supported_permission_modes
                .first()
                .copied()
                .unwrap_or(PermissionMode::Default),
            thinking_mode: descriptor
                .supported_thinking_modes
                .first()
                .copied()
                .unwrap_or(ThinkingMode::None),
            settings: integration.settings.defaults()?,
            endpoint: None,
            run_id: self.binding.id.clone(),
            producer_binding: self.binding.clone(),
            submission: None,
        })
    }
}
