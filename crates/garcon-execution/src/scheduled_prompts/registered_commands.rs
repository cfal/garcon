//! The scheduled command port over the shared registry-backed commands.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::chat_id::ChatId;
use garcon_interface::resources::ExecutorResult;

use crate::{
    queue_commands::QueueCommands, scheduled_send_commands::ScheduledSendCommands,
    scheduled_start_commands::submit_scheduled_start, session_commands::SessionCommands,
    start_commands::StartCommands,
};

use super::dispatcher::{
    ScheduledChatStartInput, ScheduledExistingChatInput, ScheduledExistingChatOutcome,
    ScheduledPromptCommands,
};

pub struct RegisteredScheduledPromptCommands {
    start: Rc<StartCommands>,
    send: Rc<ScheduledSendCommands>,
}

impl RegisteredScheduledPromptCommands {
    pub fn new(
        start: Rc<StartCommands>,
        queue: Rc<QueueCommands>,
        session: Rc<SessionCommands>,
    ) -> Rc<Self> {
        Rc::new(Self {
            start,
            send: Rc::new(ScheduledSendCommands { queue, session }),
        })
    }
}

#[async_trait(?Send)]
impl ScheduledPromptCommands for RegisteredScheduledPromptCommands {
    async fn submit_scheduled_existing_chat(
        &self,
        input: ScheduledExistingChatInput,
    ) -> ExecutorResult<ScheduledExistingChatOutcome> {
        self.send.submit_scheduled_existing_chat(input).await
    }

    async fn submit_scheduled_start(
        &self,
        input: ScheduledChatStartInput,
    ) -> ExecutorResult<Option<ChatId>> {
        Ok(Some(
            submit_scheduled_start(&self.start, input).await?.chat_id,
        ))
    }
}
