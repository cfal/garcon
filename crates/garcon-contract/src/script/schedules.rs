use super::{SCRIPT_MAX_VALUE_BYTES, ScriptSchedule, present, script_fits_encoded};
use crate::{
    garcon_schedule::{
        garcon_schedule_action_content, garcon_schedule_body_is_valid,
        parse_garcon_schedule_action, parse_garcon_schedule_instant,
    },
    schedule_duration::{SCHEDULE_IN_MAX_DELAY_MINUTES, SCHEDULE_IN_MIN_DELAY_MINUTES},
    scheduled_prompts::{
        SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX, SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN,
        SCHEDULED_PROMPT_MAX_COUNT, ScheduleForChatFirstRun, ScheduledPrompt,
        ScheduledPromptBusyBehavior, ScheduledPromptRunOutcome, ScheduledPromptSchedule,
        ScheduledPromptTarget,
    },
};
use serde::{Deserialize, Serialize};

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_revision(revision: u64) -> bool {
    crate::js_safe_u64::JsSafeU64::new(revision).is_some()
}

fn valid_limit(limit: Option<u32>) -> bool {
    limit.is_none_or(|n| (1..=100).contains(&n))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListSchedules {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

impl ScriptListSchedules {
    pub fn is_valid(&self) -> bool {
        valid_limit(self.limit)
            && self
                .offset
                .is_none_or(|n| n as usize <= SCHEDULED_PROMPT_MAX_COUNT)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptGetSchedule {
    pub schedule_id: String,
}

impl ScriptGetSchedule {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.schedule_id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptScheduleHistory {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl ScriptScheduleHistory {
    pub fn is_valid(&self) -> bool {
        valid_limit(self.limit) && self.schedule_id.as_deref().is_none_or(valid_id)
    }
}

fn canonical_instant(text: &str) -> bool {
    parse_garcon_schedule_instant(text).as_deref() == Some(text)
}

fn valid_recurrence(interval: Option<u64>, end: Option<&str>) -> bool {
    interval.is_none_or(|minutes| {
        (SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN..=SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX)
            .contains(&minutes)
    }) && end.is_none_or(|at| interval.is_some() && canonical_instant(at))
}

fn canonical_action_body(content: &str) -> Option<String> {
    let action = parse_garcon_schedule_action(content)?;
    (garcon_schedule_action_content(&action.body) == content).then_some(action.body)
}

const SCHEDULE_MAX_BYTES: usize = SCRIPT_MAX_VALUE_BYTES - 1024;

impl ScriptSchedule {
    fn fits_absolute_projection(&self) -> bool {
        if matches!(self.first_run, ScheduleForChatFirstRun::At { .. }) {
            return script_fits_encoded(self, SCHEDULE_MAX_BYTES);
        }
        let absolute = Self {
            first_run: ScheduleForChatFirstRun::At {
                at_utc: "1970-01-01T00:00:00.000Z".into(),
            },
            ..self.clone()
        };
        script_fits_encoded(&absolute, SCHEDULE_MAX_BYTES)
    }

    pub fn from_stored_prompt(prompt: &ScheduledPrompt) -> Option<Self> {
        let ScheduledPromptTarget::ExistingChat(target) = &prompt.target else {
            return None;
        };
        if prompt.name.is_some() || !valid_id(&prompt.id) {
            return None;
        }
        let body = canonical_action_body(&prompt.prompt)?;
        let (next_run_at, interval_minutes, end_at) = match &prompt.schedule {
            ScheduledPromptSchedule::Once(s) => (&s.next_run_at, None, None),
            ScheduledPromptSchedule::Recurring(s) => {
                (&s.next_run_at, Some(s.interval_minutes), s.end_at.clone())
            }
        };
        let definition = Self {
            first_run: ScheduleForChatFirstRun::At {
                at_utc: next_run_at.clone(),
            },
            interval_minutes,
            end_at,
            busy: target.busy_behavior,
            body,
        };
        definition.valid_fields().then_some(definition)
    }

    pub fn is_valid(&self) -> bool {
        self.valid_fields()
            && canonical_action_body(&garcon_schedule_action_content(&self.body)).is_some()
    }

    fn valid_fields(&self) -> bool {
        let first_run_valid = match &self.first_run {
            ScheduleForChatFirstRun::After { minutes } => {
                garcon_js::is_safe_integer(minutes.0)
                    && (SCHEDULE_IN_MIN_DELAY_MINUTES as f64..=SCHEDULE_IN_MAX_DELAY_MINUTES as f64)
                        .contains(&minutes.0)
            }
            ScheduleForChatFirstRun::AfterInterval => self.interval_minutes.is_some(),
            ScheduleForChatFirstRun::At { at_utc } => {
                canonical_instant(at_utc) && self.end_at.as_ref().is_none_or(|end| end >= at_utc)
            }
        };
        first_run_valid
            && valid_recurrence(self.interval_minutes, self.end_at.as_deref())
            && self.fits_absolute_projection()
            && garcon_schedule_body_is_valid(&self.body)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptCreateSchedule {
    pub definition: ScriptSchedule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

impl ScriptCreateSchedule {
    pub fn is_valid(&self) -> bool {
        self.expected_revision.is_none_or(valid_revision) && self.definition.is_valid()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptUpdateSchedule {
    pub schedule_id: String,
    pub definition: ScriptSchedule,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<u64>,
}

impl ScriptUpdateSchedule {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.schedule_id)
            && self.expected_revision.is_none_or(valid_revision)
            && self.definition.is_valid()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptEnableSchedule {
    pub schedule_id: String,
    #[serde(
        default,
        deserialize_with = "super::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_revision: Option<u64>,
}

impl ScriptEnableSchedule {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.schedule_id) && self.expected_revision.is_none_or(valid_revision)
    }
}

pub type ScriptDisableSchedule = ScriptEnableSchedule;
pub type ScriptDeleteSchedule = ScriptEnableSchedule;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptScheduleSummary {
    pub schedule_id: String,
    pub enabled: bool,
    pub next_run_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptListSchedulesResult {
    pub revision: u64,
    pub items: Vec<ScriptScheduleSummary>,
    pub total: usize,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_offset: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptGetScheduleResult {
    pub revision: u64,
    pub schedule_id: String,
    pub enabled: bool,
    pub next_run_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_at: Option<String>,
    pub busy: ScheduledPromptBusyBehavior,
    pub body: String,
}

impl ScriptGetScheduleResult {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.schedule_id)
            && valid_revision(self.revision)
            && canonical_instant(&self.next_run_at)
            && valid_recurrence(self.interval_minutes, self.end_at.as_deref())
            && self
                .end_at
                .as_ref()
                .is_none_or(|end| end >= &self.next_run_at)
            && garcon_schedule_body_is_valid(&self.body)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptScheduleRun {
    pub schedule_id: String,
    pub at: String,
    pub outcome: ScheduledPromptRunOutcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptScheduleHistoryResult {
    pub items: Vec<ScriptScheduleRun>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptCreateScheduleResult {
    pub revision: u64,
    pub schedule_id: String,
    pub next_run_at: String,
}

impl ScriptCreateScheduleResult {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.schedule_id)
            && valid_revision(self.revision)
            && canonical_instant(&self.next_run_at)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptUpdateScheduleResult {
    pub revision: u64,
    pub schedule_id: String,
}

pub type ScriptEnableScheduleResult = ScriptUpdateScheduleResult;
pub type ScriptDisableScheduleResult = ScriptUpdateScheduleResult;
pub type ScriptDeleteScheduleResult = ScriptUpdateScheduleResult;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_accepts_bounded_schedule_queries() {
        assert!(
            ScriptListSchedules {
                limit: None,
                offset: None
            }
            .is_valid()
        );
        assert!(
            !ScriptListSchedules {
                limit: Some(0),
                offset: None
            }
            .is_valid()
        );
        assert!(
            !ScriptScheduleHistory {
                schedule_id: None,
                limit: Some(101)
            }
            .is_valid()
        );
        assert!(
            !ScriptDeleteSchedule {
                schedule_id: " id ".into(),
                expected_revision: Some(1)
            }
            .is_valid()
        );
    }
    #[test]
    fn relative_schedules_must_fit_at_their_absolute_first_run() {
        let mut definition = ScriptSchedule {
            first_run: ScheduleForChatFirstRun::AfterInterval,
            interval_minutes: Some(60),
            end_at: None,
            busy: ScheduledPromptBusyBehavior::Queue,
            body: "x".repeat(64_420),
        };
        assert!(script_fits_encoded(&definition, SCHEDULE_MAX_BYTES));
        assert!(!definition.is_valid());
        definition.first_run = ScheduleForChatFirstRun::At {
            at_utc: "2030-01-01T00:00:00.000Z".into(),
        };
        let size = serde_json::to_vec(&definition).unwrap().len();
        definition
            .body
            .truncate(definition.body.len() - (size - SCHEDULE_MAX_BYTES));
        assert!(definition.is_valid());
        definition.first_run = ScheduleForChatFirstRun::AfterInterval;
        assert!(definition.is_valid());
        definition.body.push('x');
        assert!(!definition.is_valid());
    }

    #[test]
    fn requires_round_trippable_schedule_actions() {
        let valid = |body: &str| {
            ScriptSchedule {
                first_run: ScheduleForChatFirstRun::AfterInterval,
                interval_minutes: Some(60),
                end_at: None,
                busy: ScheduledPromptBusyBehavior::Queue,
                body: body.into(),
            }
            .is_valid()
        };
        for body in ["", " \t\r\n", "Résumé <東京> & more", "one\r\ntwo"] {
            assert!(valid(body));
        }
        for body in ["end\r", "invalid\u{1}control"] {
            assert!(!valid(body));
        }
    }

    #[test]
    fn rejects_target_overrides_and_invalid_recurrences() {
        let mut data = json!({"definition":{"busy":"skip","body":"test","first_run":{"type":"at","atUtc":"2030-01-01T00:00:00.000Z"},"interval_minutes":5}});
        let parse = |value| serde_json::from_value::<ScriptCreateSchedule>(value);
        assert!(parse(data.clone()).unwrap().is_valid());
        data["definition"]["interval_minutes"] = json!(0);
        assert!(!parse(data.clone()).unwrap().is_valid());
        data["definition"]["target"] = json!({"type":"new-chat"});
        assert!(parse(data).is_err());
    }
}
