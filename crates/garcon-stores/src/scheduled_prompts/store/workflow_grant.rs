use std::collections::BTreeSet;

use garcon_contract::{
    scheduled_prompts::{
        MAX_WORKFLOW_SCHEDULE_FIRINGS, ScheduledPrompt, ScheduledPromptSchedule,
        ScheduledPromptScheduleInput, ScheduledPromptTarget, WorkflowScheduleConfig,
    },
    workflows::{WorkflowBrowserActor, workflow_json_digest},
};
use garcon_js::clock::parse_iso_timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{MINUTE, next_run_at};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowScheduleGrant {
    pub config: WorkflowScheduleConfig,
    pub config_digest: String,
    pub plan_digest: String,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_revision: Option<u64>,
    pub executors: BTreeSet<String>,
    pub providers: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_slot: Option<String>,
}

impl WorkflowScheduleGrant {
    pub fn digest(config: &WorkflowScheduleConfig, plan_digest: &str) -> String {
        workflow_json_digest(json!(["workflow-schedule-v1", config, plan_digest]))
    }

    pub(super) fn matches(&self, prompt: &ScheduledPrompt) -> bool {
        let ScheduledPromptTarget::PublishedWorkflow(target) = &prompt.target else {
            return false;
        };
        let config = &self.config;
        let schedule_matches = match (&config.schedule, &prompt.schedule) {
            (
                ScheduledPromptScheduleInput::Once(approved),
                ScheduledPromptSchedule::Once(saved),
            ) => approved.run_at_utc == saved.next_run_at && config.max_firings == 1,
            (
                ScheduledPromptScheduleInput::Recurring(approved),
                ScheduledPromptSchedule::Recurring(saved),
            ) => {
                let delta = parse_iso_timestamp(&saved.next_run_at)
                    .zip(parse_iso_timestamp(&approved.first_run_at_utc))
                    .map(|(saved, approved)| saved - approved);
                let interval = i64::try_from(approved.interval_minutes)
                    .ok()
                    .and_then(|minutes| minutes.checked_mul(MINUTE.as_millis() as i64))
                    .filter(|&interval| interval > 0);
                saved.interval_minutes == approved.interval_minutes
                    && saved.end_at == approved.end_at_utc
                    && delta
                        .zip(interval)
                        .is_some_and(|(delta, interval)| delta >= 0 && delta % interval == 0)
            }
            _ => false,
        };
        schedule_matches
            && self.pending_slot.as_ref().is_none_or(|slot| {
                let Some(pending) = parse_iso_timestamp(slot) else {
                    return false;
                };
                if target.remaining_firings >= config.max_firings {
                    return false;
                }
                if let ScheduledPromptScheduleInput::Recurring(approved) = &config.schedule
                    && parse_iso_timestamp(&approved.first_run_at_utc)
                        .is_none_or(|first| pending < first)
                {
                    return false;
                }
                let scheduled = next_run_at(&prompt.schedule);
                let Some(next) = parse_iso_timestamp(scheduled) else {
                    return false;
                };
                let following = match &prompt.schedule {
                    ScheduledPromptSchedule::Once(_) => None,
                    ScheduledPromptSchedule::Recurring(schedule) => pending
                        .checked_add(schedule.interval_minutes as i64 * MINUTE.as_millis() as i64)
                        .filter(|instant| {
                            schedule.end_at.as_ref().is_none_or(|end| {
                                parse_iso_timestamp(end).is_some_and(|end| *instant <= end)
                            })
                        }),
                };
                match following.filter(|_| target.remaining_firings > 0) {
                    Some(following) => following == next,
                    None => pending == next && !prompt.enabled,
                }
            })
            && self.config_digest == Self::digest(config, &self.plan_digest)
            && match WorkflowBrowserActor::parse(&self.actor) {
                Some(WorkflowBrowserActor::Local) => {
                    self.username.is_none() && self.credential_revision.is_none()
                }
                Some(WorkflowBrowserActor::Account(key)) => !key.is_empty(),
                None => false,
            }
            && target.definition_id == config.definition_id
            && target.revision == config.revision
            && target.target == config.target
            && target.inputs == config.inputs
            && target.budget == config.budget
            && (target.remaining_firings > 0 || !prompt.enabled)
            && target.remaining_firings <= config.max_firings
            && (1..=MAX_WORKFLOW_SCHEDULE_FIRINGS).contains(&config.max_firings)
            && prompt.name == config.name
            && self.executors.contains(&config.target.executor_id)
    }
}
