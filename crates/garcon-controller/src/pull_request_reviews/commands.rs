//! The two chat commands the review runner asks of `ChatCommandService`, on the
//! workspace's start and session commands.

use std::rc::Rc;

use async_trait::async_trait;
use garcon_chats::{chat_id_allocator::ChatIdAllocator, store::ChatRegistry};
use garcon_contract::{
    agent_integration::parse_agent_settings_by_id,
    chat_command_contracts::{AgentStopCommandRequest, ChatStartOrigin, CommandRoutingOverrides},
    chat_id::ChatId,
    chat_stop::ChatStopOutcome,
    preambles::PreambleSelectionChoice,
    scheduled_prompts::NewChatScheduledPromptTarget,
};
use garcon_execution::{
    session_commands::SessionCommands,
    start_commands::{ChatStartInput, StartCommands},
};
use garcon_interface::resources::ExecutorResult;
use garcon_stores::settings::SettingsStore;

pub struct ScheduledReviewStart {
    pub chat_id: String,
    pub client_request_id: String,
    pub client_message_id: String,
    pub command: String,
    pub target: NewChatScheduledPromptTarget,
}

#[async_trait(?Send)]
pub trait ReviewCommands {
    fn allocate_chat_id(&self) -> ExecutorResult<String>;
    async fn submit_start(&self, input: ScheduledReviewStart) -> ExecutorResult<Option<String>>;
    async fn submit_stop(
        &self,
        chat_id: &str,
        client_request_id: &str,
    ) -> ExecutorResult<ChatStopOutcome>;
    async fn set_chat_name(&self, chat_id: &str, name: &str) -> ExecutorResult<()>;
}

pub struct WorkspaceReviewCommands {
    pub start: Rc<StartCommands>,
    pub session: Rc<SessionCommands>,
    pub chat_ids: Rc<ChatIdAllocator>,
    pub chats: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub cancel_handoff: Rc<dyn Fn(&str)>,
}

#[async_trait(?Send)]
impl ReviewCommands for WorkspaceReviewCommands {
    fn allocate_chat_id(&self) -> ExecutorResult<String> {
        Ok(self
            .chat_ids
            .allocate(|id| self.chats.has_chat(id))?
            .to_string())
    }

    async fn submit_start(&self, input: ScheduledReviewStart) -> ExecutorResult<Option<String>> {
        Ok(Some(
            self.start
                .submit_start(scheduled_start(input)?)
                .await?
                .turn_id,
        ))
    }

    async fn submit_stop(
        &self,
        chat_id: &str,
        client_request_id: &str,
    ) -> ExecutorResult<ChatStopOutcome> {
        Ok(self
            .session
            .submit_stop(
                AgentStopCommandRequest {
                    client_request_id: client_request_id.to_owned(),
                    chat_id: ChatId::parse_str(chat_id)?,
                    agent_id: None,
                },
                self.cancel_handoff.as_ref(),
            )
            .await?
            .outcome)
    }

    async fn set_chat_name(&self, chat_id: &str, name: &str) -> ExecutorResult<()> {
        self.settings
            .set_session_name_detached(chat_id.to_owned(), name.to_owned())
            .await?;
        Ok(())
    }
}

// The original spreads the scheduled input into a start with an empty image
// list and the agent's own settings envelope; a missing envelope is left for
// the start command to refuse.
fn scheduled_start(input: ScheduledReviewStart) -> ExecutorResult<ChatStartInput> {
    let ScheduledReviewStart {
        chat_id,
        client_request_id,
        client_message_id,
        command,
        target,
    } = input;
    // INFALLIBLE: the runner passes back the ID the allocator produced.
    let chat_id = ChatId::parse_str(&chat_id).expect("an allocated chat ID is canonical");
    let agent_settings = parse_agent_settings_by_id(target.agent_settings_by_id.as_value())
        .and_then(|mut settings| settings.shift_remove(&target.agent_id));
    let ordered_preamble_ids = match target.preamble_choice {
        PreambleSelectionChoice::Explicit {
            ordered_preamble_ids,
        } => Some(ordered_preamble_ids),
        PreambleSelectionChoice::Defaults => None,
    };
    Ok(ChatStartInput {
        origin: ChatStartOrigin::Scheduled,
        title: None,
        client_request_id,
        client_message_id,
        chat_id,
        parent_chat_id: None,
        agent_id: target.agent_id,
        project_path: target.project_path,
        executor_id: target.executor_id.as_option().cloned(),
        model: target.model,
        routing: CommandRoutingOverrides {
            api_provider_id: target.api_provider_id.into(),
            model_endpoint_id: target.model_endpoint_id.into(),
            model_protocol: target.model_protocol.into(),
        },
        permission_mode: target.permission_mode,
        thinking_mode: target.thinking_mode,
        agent_settings,
        command,
        raw_command: None,
        images: Some(Vec::new()),
        tags: target.tags,
        user_message_presentation: None,
        ordered_preamble_ids,
    })
}

#[cfg(test)]
mod tests;
