use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    api_providers::ApiProtocol,
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    executors::ExecutorId,
    preambles::{PreambleId, PreambleSelectionChoice},
    scheduled_prompts::{
        ScheduledPrompt, ScheduledPromptBusyBehavior, ScheduledPromptExecutionSelection,
        ScheduledPromptRunOutcome, ScheduledPromptTarget, render_scheduled_chat_title,
        render_scheduled_prompt, scheduled_prompt_fits_rendered_limit,
    },
    template_tokens::{RuntimeTemplateValues, runtime_template_values},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{Clock, InvalidTimeValue, OptionalNullable, json::Opaque};
use garcon_stores::scheduled_prompts::store::WorkflowPromptGrant;
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledChatStartInput {
    pub chat_id: ChatId,
    pub client_request_id: String,
    pub client_message_id: String,
    pub agent_id: String,
    #[serde(skip_serializing_if = "OptionalNullable::is_absent")]
    pub executor_id: OptionalNullable<ExecutorId>,
    pub project_path: String,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub model_protocol: Option<ApiProtocol>,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub agent_settings_by_id: Opaque,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ordered_preamble_ids: Option<Vec<PreambleId>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledExistingChatInput {
    pub chat_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_view_id: Option<String>,
    pub command: String,
    pub busy_behavior: ScheduledPromptBusyBehavior,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_selection: Option<ScheduledPromptExecutionSelection>,
    pub client_request_id: String,
    pub client_message_id: String,
    #[serde(skip)]
    pub workflow_grant: Option<WorkflowPromptGrant>,
}

#[derive(Debug, Serialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ScheduledExistingChatOutcome {
    Sent { chat_id: String },
    Queued { chat_id: String, entry_id: String },
    SkippedBusy { chat_id: String },
}

#[async_trait(?Send)]
pub trait ScheduledPromptCommands {
    async fn submit_scheduled_existing_chat(
        &self,
        input: ScheduledExistingChatInput,
    ) -> ExecutorResult<ScheduledExistingChatOutcome>;

    async fn submit_scheduled_start(
        &self,
        input: ScheduledChatStartInput,
    ) -> ExecutorResult<Option<ChatId>>;
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledPromptDispatchOutcome {
    pub outcome: ScheduledPromptRunOutcome,
    pub chat_id: String,
    pub message: String,
}

pub struct ScheduledPromptDispatcher {
    commands: Rc<dyn ScheduledPromptCommands>,
    allocate_chat_id: Rc<dyn Fn() -> ExecutorResult<ChatId>>,
    clock: Rc<dyn Clock>,
    template_values: ScheduledTemplateValues,
}

pub(crate) type ScheduledTemplateValues =
    Rc<dyn Fn(&str, i64) -> Result<RuntimeTemplateValues, InvalidTimeValue>>;

fn render_command(
    prompt: &ScheduledPrompt,
    values: &RuntimeTemplateValues,
) -> ExecutorResult<String> {
    Ok(render_scheduled_prompt(&prompt.prompt, values)?)
}

impl ScheduledPromptDispatcher {
    pub fn new(
        commands: Rc<dyn ScheduledPromptCommands>,
        allocate_chat_id: Rc<dyn Fn() -> ExecutorResult<ChatId>>,
        clock: Rc<dyn Clock>,
    ) -> Self {
        Self::with_template_values(
            commands,
            allocate_chat_id,
            clock,
            Rc::new(runtime_template_values),
        )
    }

    pub fn with_template_values(
        commands: Rc<dyn ScheduledPromptCommands>,
        allocate_chat_id: Rc<dyn Fn() -> ExecutorResult<ChatId>>,
        clock: Rc<dyn Clock>,
        template_values: ScheduledTemplateValues,
    ) -> Self {
        Self {
            commands,
            allocate_chat_id,
            clock,
            template_values,
        }
    }

    pub async fn dispatch(
        &self,
        prompt: &ScheduledPrompt,
        scheduled_for: &str,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        self.dispatch_with_grant(prompt, scheduled_for, None).await
    }

    pub(super) async fn dispatch_with_grant(
        &self,
        prompt: &ScheduledPrompt,
        scheduled_for: &str,
        workflow_grant: Option<WorkflowPromptGrant>,
    ) -> ExecutorResult<ScheduledPromptDispatchOutcome> {
        let at = self.clock.now_ms();
        let client_request_id = format!("scheduled:{}:{scheduled_for}", prompt.id);
        let client_message_id = format!("scheduled-message:{}:{scheduled_for}", prompt.id);
        let chat_id = match &prompt.target {
            ScheduledPromptTarget::ExistingChat(target) => Some(target.chat_id.as_str()),
            ScheduledPromptTarget::NewChat(_) => None,
            ScheduledPromptTarget::PublishedWorkflow(_) => {
                return Err("A workflow schedule cannot dispatch a chat prompt.".into());
            }
        };
        if !scheduled_prompt_fits_rendered_limit(&prompt.prompt, chat_id)? {
            return Err(
                "Scheduled prompt exceeds the maximum length after variable expansion".into(),
            );
        }
        match &prompt.target {
            ScheduledPromptTarget::PublishedWorkflow(_) => {
                Err("A workflow schedule cannot dispatch a chat prompt.".into())
            }
            ScheduledPromptTarget::ExistingChat(target) => {
                let command =
                    render_command(prompt, &(self.template_values)(&target.chat_id, at)?)?;
                let outcome = self
                    .commands
                    .submit_scheduled_existing_chat(ScheduledExistingChatInput {
                        chat_id: target.chat_id.clone(),
                        transcript_view_id: workflow_grant
                            .as_ref()
                            .map(|grant| grant.view_id.clone()),
                        command,
                        busy_behavior: target.busy_behavior,
                        expected_selection: target.expected_selection.clone(),
                        client_request_id,
                        client_message_id,
                        workflow_grant,
                    })
                    .await?;
                let (outcome, chat_id, message) = match outcome {
                    ScheduledExistingChatOutcome::Sent { chat_id } => {
                        let message = format!("Prompt sent to chat {chat_id}.");
                        (ScheduledPromptRunOutcome::Sent, chat_id, message)
                    }
                    ScheduledExistingChatOutcome::Queued { chat_id, .. } => {
                        let message = format!("Prompt queued for busy chat {chat_id}.");
                        (ScheduledPromptRunOutcome::Queued, chat_id, message)
                    }
                    ScheduledExistingChatOutcome::SkippedBusy { chat_id } => {
                        let message = format!("Prompt skipped because chat {chat_id} was busy.");
                        (ScheduledPromptRunOutcome::SkippedBusy, chat_id, message)
                    }
                };
                Ok(ScheduledPromptDispatchOutcome {
                    outcome,
                    chat_id,
                    message,
                })
            }
            ScheduledPromptTarget::NewChat(target) => {
                let chat_id = (self.allocate_chat_id)()?;
                let values = (self.template_values)(&chat_id, at)?;
                let command = render_command(prompt, &values)?;
                let input = ScheduledChatStartInput {
                    chat_id: chat_id.clone(),
                    client_request_id,
                    client_message_id,
                    agent_id: target.agent_id.clone(),
                    executor_id: target.executor_id.clone(),
                    project_path: target.project_path.clone(),
                    command,
                    title: target
                        .chat_title_template
                        .as_ref()
                        .map(|title| render_scheduled_chat_title(title, &values))
                        .transpose()?,
                    model: target.model.clone(),
                    api_provider_id: target.api_provider_id.clone(),
                    model_endpoint_id: target.model_endpoint_id.clone(),
                    model_protocol: target.model_protocol,
                    permission_mode: target.permission_mode,
                    thinking_mode: target.thinking_mode,
                    agent_settings_by_id: target.agent_settings_by_id.clone(),
                    tags: target.tags.clone(),
                    ordered_preamble_ids: match &target.preamble_choice {
                        PreambleSelectionChoice::Defaults => None,
                        PreambleSelectionChoice::Explicit {
                            ordered_preamble_ids,
                        } => Some(ordered_preamble_ids.clone()),
                    },
                };
                if self.commands.submit_scheduled_start(input).await?.as_ref() != Some(&chat_id) {
                    return Err("Scheduled chat start did not return the allocated chat ID".into());
                }
                Ok(ScheduledPromptDispatchOutcome {
                    outcome: ScheduledPromptRunOutcome::CreatedChat,
                    message: format!("Prompt executed successfully; created chat {chat_id}."),
                    chat_id: chat_id.to_string(),
                })
            }
        }
    }
}
