use garcon_contract::{
    garcon_schedule::garcon_schedule_action_content,
    scheduled_prompts::{ScheduleForChatRequest, ScheduledPrompt, ScheduledPromptSchedule},
    script::{ScriptSchedule, ScriptScheduledPrompt},
};
use garcon_interface::resources::ExecutorResult;

use crate::agent_schedule_controller::AgentScheduleError;

pub async fn schedule<F: FnOnce() -> ExecutorResult<()>>(
    origin_chat_id: &str,
    request: ScriptSchedule,
    admit: F,
    run_checked: impl AsyncFnOnce(
        ScheduleForChatRequest,
        F,
    ) -> Result<ScheduledPrompt, AgentScheduleError>,
) -> Result<ScriptScheduledPrompt, AgentScheduleError> {
    let prompt = run_checked(
        ScheduleForChatRequest {
            chat_id: origin_chat_id.to_owned(),
            first_run: request.first_run,
            interval_minutes: request.interval_minutes,
            end_at_utc: request.end_at,
            busy_behavior: request.busy,
            prompt: garcon_schedule_action_content(&request.body),
        },
        admit,
    )
    .await?;
    let (next_run_at, interval_minutes, end_at) = match prompt.schedule {
        ScheduledPromptSchedule::Once(schedule) => (schedule.next_run_at, None, None),
        ScheduledPromptSchedule::Recurring(schedule) => (
            schedule.next_run_at,
            Some(schedule.interval_minutes),
            schedule.end_at,
        ),
    };
    Ok(ScriptScheduledPrompt {
        schedule_id: prompt.id,
        next_run_at,
        interval_minutes,
        end_at,
        busy: request.busy,
    })
}

#[cfg(test)]
mod tests;
