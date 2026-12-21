mod registered;
#[cfg(test)]
mod tests;
pub(crate) use registered::ScheduledSendCommands;

use std::rc::Rc;

use async_trait::async_trait;
use garcon_contract::{
    agents::AgentExecutionPolicy,
    chat_command_contracts::QueueEntryCreateCommandRequest,
    chat_id::ChatId,
    error_codes::ErrorCode,
    scheduled_prompts::{
        ScheduledPromptBusyBehavior, ScheduledPromptExecutionSelection, has_leading_slash_command,
        scheduled_prompt_selection_matches,
    },
};
use garcon_js::trim;
use garcon_stores::scheduled_prompts::store::WorkflowPromptGrant;

use crate::{
    command_support::{CommandSupport, assert_content, validation},
    command_validation_error::CommandValidationError,
    control_state::{StoredChatExecutionControlState, has_pending_turn_input},
    scheduled_prompts::dispatcher::{ScheduledExistingChatInput, ScheduledExistingChatOutcome},
    types::ExecutionOperationResult,
    workflow_control::WorkflowControlCheck,
};

struct ScheduledRun {
    chat_id: ChatId,
    transcript_view_id: String,
    client_request_id: String,
    client_message_id: String,
    command: String,
    workflow_guard: Option<WorkflowControlCheck>,
}

#[async_trait(?Send)]
trait LockedScheduledSend {
    fn workflow_guard(
        &self,
        _: WorkflowPromptGrant,
    ) -> ExecutionOperationResult<WorkflowControlCheck> {
        Err("Scheduled workflow prompt authority is unavailable".into())
    }
    fn selection(&self, chat: &str) -> Option<ScheduledPromptExecutionSelection>;
    fn execution_policy(&self, chat: &str) -> ExecutionOperationResult<AgentExecutionPolicy>;
    async fn current_view(&self, chat: &str) -> ExecutionOperationResult<String>;
    async fn assert_current_view(&self, chat: &str, view: &str) -> ExecutionOperationResult<()>;
    fn owns_execution(&self, chat: &str) -> bool;
    async fn read_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    async fn enqueue(
        &self,
        input: QueueEntryCreateCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<String>;
    async fn run(&self, input: ScheduledRun, deadline: f64) -> ExecutionOperationResult<()>;
}

async fn submit(
    support: &CommandSupport,
    ports: Rc<dyn LockedScheduledSend>,
    input: ScheduledExistingChatInput,
) -> ExecutionOperationResult<ScheduledExistingChatOutcome> {
    assert_content(&input.command, None)?;
    let chat_id = ChatId::parse_str(trim(&input.chat_id))
        .map_err(|_| validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404))?;
    support
        .with_chat_mutation_lock(chat_id.clone(), move |deadline| async move {
            submit_locked(ports.as_ref(), chat_id, input, deadline).await
        })
        .await
}

async fn submit_locked(
    ports: &dyn LockedScheduledSend,
    chat_id: ChatId,
    input: ScheduledExistingChatInput,
    deadline: f64,
) -> ExecutionOperationResult<ScheduledExistingChatOutcome> {
    let workflow_guard = input
        .workflow_grant
        .map(|grant| {
            if grant.chat_id != chat_id.as_str()
                || input.transcript_view_id.as_deref() != Some(grant.view_id.as_str())
                || input.busy_behavior != ScheduledPromptBusyBehavior::Skip
            {
                return Err("Scheduled workflow prompt target changed".into());
            }
            ports.workflow_guard(grant)
        })
        .transpose()?;
    let selection = ports
        .selection(&chat_id)
        .ok_or_else(|| validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404))?;
    let expected = input.expected_selection.as_ref();
    assert_scheduled_selection(expected, &selection)?;
    let policy = ports.execution_policy(&chat_id)?;
    let command = scheduled_command(&input.command, policy, expected.is_some())?;
    let view = match input.transcript_view_id {
        Some(view) => view,
        None => ports.current_view(&chat_id).await?,
    };
    ports.assert_current_view(&chat_id, &view).await?;
    let busy = ports.owns_execution(&chat_id);
    let control = ports.read_control(&chat_id).await?;
    if let Some(guard) = &workflow_guard {
        guard.check()?;
    }
    let result_chat_id = chat_id.to_string();
    match scheduled_delivery(busy, &control, input.busy_behavior) {
        Delivery::SkipBusy => Ok(ScheduledExistingChatOutcome::SkippedBusy {
            chat_id: result_chat_id,
        }),
        Delivery::Queue => {
            let entry_id = ports
                .enqueue(
                    QueueEntryCreateCommandRequest {
                        permission_confirmation: None,
                        expected_queue_destination: None,
                        handoff: None,
                        client_request_id: input.client_request_id,
                        client_message_id: input.client_message_id,
                        chat_id,
                        transcript_view_id: view,
                        excluded_resend_ordinals: None,
                        content: command.into(),
                        images: None,
                        expected_model: None,
                        expected_agent_id: None,
                        expected_agent_ownership_epoch: None,
                    },
                    deadline,
                )
                .await?;
            Ok(ScheduledExistingChatOutcome::Queued {
                chat_id: result_chat_id,
                entry_id,
            })
        }
        Delivery::Direct => {
            ports
                .run(
                    ScheduledRun {
                        chat_id,
                        transcript_view_id: view,
                        client_request_id: input.client_request_id,
                        client_message_id: input.client_message_id,
                        command: command.into(),
                        workflow_guard,
                    },
                    deadline,
                )
                .await?;
            Ok(ScheduledExistingChatOutcome::Sent {
                chat_id: result_chat_id,
            })
        }
    }
}

fn assert_scheduled_selection(
    expected: Option<&ScheduledPromptExecutionSelection>,
    current: &ScheduledPromptExecutionSelection,
) -> Result<(), CommandValidationError> {
    if expected.is_some_and(|expected| !scheduled_prompt_selection_matches(expected, current)) {
        return Err(validation(
            ErrorCode::VALIDATION_FAILED,
            "Scheduled input was not sent because the chat execution mode or owner changed. Recreate the schedule for the intended mode.",
            409,
        ));
    }
    Ok(())
}

fn scheduled_command(
    command: &str,
    policy: AgentExecutionPolicy,
    has_captured_selection: bool,
) -> Result<&str, CommandValidationError> {
    match policy {
        AgentExecutionPolicy::Literal if !has_captured_selection => Err(validation(
            ErrorCode::VALIDATION_FAILED,
            "Scheduled input has no captured execution mode. Recreate the schedule before sending it to a literal agent.",
            409,
        )),
        AgentExecutionPolicy::Literal => Ok(command),
        AgentExecutionPolicy::Conversation => {
            let command = trim(command);
            if has_leading_slash_command(command) {
                return Err(validation(
                    ErrorCode::VALIDATION_FAILED,
                    "Scheduled prompts cannot start with a slash command",
                    400,
                ));
            }
            Ok(command)
        }
    }
}

enum Delivery {
    Direct,
    Queue,
    SkipBusy,
}

fn scheduled_delivery(
    owns_execution: bool,
    control: &StoredChatExecutionControlState,
    busy_behavior: ScheduledPromptBusyBehavior,
) -> Delivery {
    let queue_blocks_direct_run = has_pending_turn_input(control) || control.pause.is_some();
    if !owns_execution && !queue_blocks_direct_run {
        Delivery::Direct
    } else {
        match busy_behavior {
            ScheduledPromptBusyBehavior::Queue => Delivery::Queue,
            ScheduledPromptBusyBehavior::Skip => Delivery::SkipBusy,
        }
    }
}
