use std::rc::Rc;

use garcon_contract::{
    agent_integration::parse_agent_settings_envelope,
    chat_command_contracts::{ChatStartOrigin, CommandRoutingOverrides},
};

use crate::{
    scheduled_prompts::dispatcher::ScheduledChatStartInput,
    start_commands::{ChatStartInput, StartChatResponse, StartCommands},
    types::ExecutionOperationResult,
};

pub(crate) async fn submit_scheduled_start(
    commands: &Rc<StartCommands>,
    input: ScheduledChatStartInput,
) -> ExecutionOperationResult<StartChatResponse> {
    commands.submit_start(scheduled_start_input(input)).await
}

fn scheduled_start_input(input: ScheduledChatStartInput) -> ChatStartInput {
    let agent_settings = input
        .agent_settings_by_id
        .as_value()
        .get(&input.agent_id)
        .and_then(parse_agent_settings_envelope);
    ChatStartInput {
        origin: ChatStartOrigin::Scheduled,
        title: input.title,
        client_request_id: input.client_request_id,
        client_message_id: input.client_message_id,
        chat_id: input.chat_id,
        parent_chat_id: None,
        agent_id: input.agent_id,
        project_path: input.project_path,
        executor_id: input.executor_id.as_option().cloned(),
        model: input.model,
        routing: CommandRoutingOverrides {
            api_provider_id: input.api_provider_id.into(),
            model_endpoint_id: input.model_endpoint_id.into(),
            model_protocol: input.model_protocol.into(),
        },
        permission_mode: input.permission_mode,
        thinking_mode: input.thinking_mode,
        agent_settings,
        command: input.command,
        images: Some(Vec::new()),
        tags: input.tags,
        user_message_presentation: None,
        inter_agent_message: None,
        ordered_preamble_ids: input.ordered_preamble_ids,
    }
}

#[cfg(test)]
mod tests;
