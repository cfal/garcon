use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::chat_command_contracts::{AgentRunCommandRequest, CommandRoutingOverrides};
use garcon_js::OptionalNullable;

use crate::{
    queue_commands::QueueCommands, registered_execution_commands::chat_execution_policy,
    session_commands::SessionCommands,
};

use super::*;

pub struct ScheduledSendCommands {
    pub queue: Rc<QueueCommands>,
    pub session: Rc<SessionCommands>,
}

impl ScheduledSendCommands {
    pub async fn submit_scheduled_existing_chat(
        self: &Rc<Self>,
        input: ScheduledExistingChatInput,
    ) -> ExecutionOperationResult<ScheduledExistingChatOutcome> {
        submit(&self.queue.support, self.clone(), input).await
    }
}

#[async_trait(?Send)]
impl LockedScheduledSend for ScheduledSendCommands {
    fn selection(&self, chat: &str) -> Option<ScheduledPromptExecutionSelection> {
        let current = self.queue.support.chats.get_chat(chat)?;
        Some(ScheduledPromptExecutionSelection {
            agent_id: current.agent_id,
            agent_ownership_epoch: Some(current.agent_ownership_epoch),
            model: Some(current.model),
        })
    }

    fn execution_policy(&self, chat: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        chat_execution_policy(&self.queue.support.chats, &self.queue.directory, chat)
    }

    async fn current_view(&self, chat: &str) -> ExecutionOperationResult<String> {
        Ok(self
            .queue
            .support
            .adoption
            .ensure(chat, None)
            .await?
            .view_id
            .as_str()
            .to_owned())
    }

    async fn assert_current_view(&self, chat: &str, view: &str) -> ExecutionOperationResult<()> {
        self.queue
            .support
            .assert_current_transcript_view(chat, view)
            .await
    }

    fn owns_execution(&self, chat: &str) -> bool {
        self.queue.queue.owns_execution(chat)
    }

    async fn read_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.queue.queue.read_chat_execution_control(chat).await
    }

    async fn enqueue(
        &self,
        input: QueueEntryCreateCommandRequest,
        raw_command: Option<String>,
        deadline: f64,
    ) -> ExecutionOperationResult<String> {
        Ok(self
            .queue
            .create_locked(input, raw_command, deadline)
            .await?
            .entry_id)
    }

    async fn run(&self, input: ScheduledRun, deadline: f64) -> ExecutionOperationResult<()> {
        self.session
            .submit_http_run_locked(
                &AgentRunCommandRequest {
                    client_request_id: input.client_request_id,
                    client_message_id: input.client_message_id,
                    chat_id: input.chat_id,
                    transcript_view_id: input.transcript_view_id,
                    command: input.command,
                    excluded_resend_ordinals: None,
                    images: None,
                    permission_mode: None,
                    thinking_mode: None,
                    agent_settings: None,
                    model: None,
                    routing: CommandRoutingOverrides {
                        api_provider_id: OptionalNullable::ABSENT,
                        model_endpoint_id: OptionalNullable::ABSENT,
                        model_protocol: OptionalNullable::ABSENT,
                    },
                    expected_agent_id: None,
                    expected_agent_ownership_epoch: None,
                    tags_to_add: None,
                    permission_fallback_policy: None,
                    handoff: None,
                    user_message_presentation: None,
                    question_reply: None,
                },
                input.raw_command,
                Some(deadline),
            )
            .await?;
        Ok(())
    }
}
