use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::chat_id::ChatId;
use garcon_interface::resources::ExecutorResult;

use crate::{
    scheduled_send_commands::ScheduledSendCommands,
    scheduled_start_commands::submit_scheduled_start, start_commands::StartCommands,
};

use super::dispatcher::{
    ScheduledChatStartInput, ScheduledExistingChatInput, ScheduledExistingChatOutcome,
    ScheduledPromptCommands,
};

pub struct RegisteredScheduledPromptCommands {
    pub start: Rc<StartCommands>,
    pub send: Rc<ScheduledSendCommands>,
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
