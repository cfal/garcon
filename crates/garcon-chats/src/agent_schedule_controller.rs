//! Ports `legacy/server/controller/chats/agent-schedule-controller.ts`.

use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_contract::{
    garcon_command_results::{
        AgentCommandCorrelation, AgentCommandOutcomeNoticeDetail, AgentScheduleFailureReason,
        AgentScheduleOutcome, AgentScheduleOutcomeNoticeDetail,
    },
    garcon_schedule::{GarconScheduleCommand, garcon_schedule_action_content},
    scheduled_prompts::{ScheduleForChatRequest, ScheduledPrompt, ScheduledPromptSchedule},
};
use garcon_stores::scheduled_prompts::store::ScheduledPromptDomainError;

use crate::agent_command_replies::{
    AgentCommandContext, AgentCommandReplies, AgentCommandSource, ReplySource,
};

pub enum AgentScheduleError {
    OutcomeUnknown {
        schedule_id: String,
        cause: Box<dyn Error>,
    },
    Failed(Box<dyn Error>),
}

#[async_trait(?Send)]
pub trait AgentCommandScheduler {
    async fn schedule_for_chat(
        &self,
        request: ScheduleForChatRequest,
    ) -> Result<ScheduledPrompt, AgentScheduleError>;
}

pub struct AgentScheduleController {
    context: AgentCommandContext,
    replies: AgentCommandReplies,
    scheduler: Rc<dyn AgentCommandScheduler>,
}

impl AgentScheduleController {
    pub fn new(context: AgentCommandContext, scheduler: Rc<dyn AgentCommandScheduler>) -> Self {
        Self {
            replies: AgentCommandReplies::new(context.replies.clone()),
            context,
            scheduler,
        }
    }

    pub fn request(&self, source: AgentCommandSource, command: GarconScheduleCommand) {
        let context = self.context.clone();
        let scheduler = self.scheduler.clone();
        let replies = self.replies.clone();
        let address = ReplySource::Request(source.clone());
        self.replies
            .launch(address.clone(), move |signal| async move {
                let detail = context
                    .replies
                    .chat_mutation_lock
                    .run_exclusive(
                        &format!("chat:{}", source.chat_id),
                        || async {
                            if !replies.current(&address, &signal)? {
                                return Ok::<_, Box<dyn Error>>(None);
                            }
                            let correlation = AgentCommandCorrelation {
                                request_view_id: source.view_id.to_string(),
                                request_ordinal: source.request_ordinal,
                            };
                            let (outcome, error) = if !(context.is_enabled)() {
                                (
                                    AgentScheduleOutcome::Failed {
                                        reason: AgentScheduleFailureReason::Disabled,
                                    },
                                    None,
                                )
                            } else {
                                let result = scheduler
                                    .schedule_for_chat(ScheduleForChatRequest {
                                        chat_id: source.chat_id.clone(),
                                        first_run: command.first_run,
                                        interval_minutes: command.interval_minutes,
                                        end_at_utc: command.end_at_utc,
                                        busy_behavior: command.busy_behavior,
                                        prompt: garcon_schedule_action_content(&command.body),
                                    })
                                    .await;
                                match result {
                                    Ok(prompt) => {
                                        let (next_run_at, interval_minutes, end_at_utc) =
                                            match prompt.schedule {
                                                ScheduledPromptSchedule::Once(schedule) => {
                                                    (schedule.next_run_at, None, None)
                                                }
                                                ScheduledPromptSchedule::Recurring(schedule) => (
                                                    schedule.next_run_at,
                                                    Some(schedule.interval_minutes),
                                                    schedule.end_at,
                                                ),
                                            };
                                        (
                                            AgentScheduleOutcome::Created {
                                                schedule_id: prompt.id,
                                                next_run_at,
                                                interval_minutes,
                                                end_at_utc,
                                                busy_behavior: command.busy_behavior,
                                            },
                                            None,
                                        )
                                    }
                                    Err(AgentScheduleError::OutcomeUnknown {
                                        schedule_id,
                                        cause,
                                    }) => (
                                        AgentScheduleOutcome::OutcomeUnknown {
                                            schedule_id: Some(schedule_id),
                                        },
                                        Some(cause),
                                    ),
                                    Err(AgentScheduleError::Failed(error)) => (
                                        AgentScheduleOutcome::Failed {
                                            reason: persistence_failure(error.as_ref()),
                                        },
                                        Some(error),
                                    ),
                                }
                            };
                            let detail = AgentCommandOutcomeNoticeDetail::Schedule(
                                AgentScheduleOutcomeNoticeDetail::new(correlation, outcome),
                            );
                            if let Some(error) = error {
                                replies.report(
                                    &address,
                                    "persistence",
                                    error.as_ref(),
                                    Some(&detail),
                                );
                            }
                            let Some(_pin) = replies.pin_current(&address, &signal).await? else {
                                return Ok(None);
                            };
                            Ok(replies.record(&source, detail))
                        },
                        None,
                    )
                    .await??;
                if let Some(detail) = detail
                    && replies.can_deliver(&address, &signal)?
                {
                    replies.deliver(&source, &detail, &signal).await;
                }
                Ok(())
            });
    }

    pub fn discard_source(&self, chat_id: &str) {
        self.replies.discard_source(chat_id);
    }

    pub fn shutdown(&self) {
        self.replies.shutdown();
    }
}

fn persistence_failure(error: &(dyn Error + 'static)) -> AgentScheduleFailureReason {
    use AgentScheduleFailureReason as Reason;
    match error
        .downcast_ref::<ScheduledPromptDomainError>()
        .map(|error| error.code.as_str())
    {
        Some("SCHEDULED_PROMPT_LIMIT_REACHED") => Reason::LimitReached,
        Some("SESSION_NOT_FOUND") => Reason::SourceUnavailable,
        Some("SCHEDULED_PROMPT_VALIDATION_FAILED") => Reason::InvalidSchedule,
        _ => Reason::ActionFailed,
    }
}
