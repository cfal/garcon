use super::{SCRIPT_MAX_VALUE_BYTES, script_fits_encoded};
use crate::{
    garcon_schedule::{garcon_schedule_body_is_valid, parse_garcon_schedule_instant},
    scheduled_prompts::{
        SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX, SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN,
        SCHEDULED_PROMPT_MAX_COUNT, ScheduledPromptBusyBehavior, ScheduledPromptRunOutcome,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptScheduleDefinition {
    pub schedule: ScriptScheduleTiming,
    pub busy: ScheduledPromptBusyBehavior,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "snake_case")]
pub enum ScriptScheduleTiming {
    Once {
        run_at_utc: String,
    },
    Recurring {
        first_run_at_utc: String,
        interval_minutes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        end_at_utc: Option<String>,
    },
}

impl ScriptScheduleDefinition {
    pub fn is_valid(&self) -> bool {
        let instant = |s: &str| parse_garcon_schedule_instant(s).as_deref() == Some(s);
        let timing = match &self.schedule {
            ScriptScheduleTiming::Once { run_at_utc } => instant(run_at_utc),
            ScriptScheduleTiming::Recurring {
                first_run_at_utc,
                interval_minutes,
                end_at_utc,
            } => {
                instant(first_run_at_utc)
                    && (SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN
                        ..=SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX)
                        .contains(interval_minutes)
                    && end_at_utc
                        .as_ref()
                        .is_none_or(|end| instant(end) && end >= first_run_at_utc)
            }
        };
        timing
            && script_fits_encoded(self, SCRIPT_MAX_VALUE_BYTES - 1024)
            && garcon_schedule_body_is_valid(&self.body)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptCreateSchedule {
    pub definition: ScriptScheduleDefinition,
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
    pub definition: ScriptScheduleDefinition,
    pub expected_revision: u64,
}

impl ScriptUpdateSchedule {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.schedule_id)
            && valid_revision(self.expected_revision)
            && self.definition.is_valid()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptEnableSchedule {
    pub schedule_id: String,
    pub expected_revision: u64,
}

impl ScriptEnableSchedule {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.schedule_id) && valid_revision(self.expected_revision)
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptGetScheduleResult {
    pub revision: u64,
    pub schedule_id: String,
    pub enabled: bool,
    pub definition: ScriptScheduleDefinition,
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
}

pub type ScriptUpdateScheduleResult = ScriptCreateScheduleResult;
pub type ScriptEnableScheduleResult = ScriptCreateScheduleResult;
pub type ScriptDisableScheduleResult = ScriptCreateScheduleResult;
pub type ScriptDeleteScheduleResult = ScriptCreateScheduleResult;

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
                expected_revision: 1
            }
            .is_valid()
        );
    }
    #[test]
    fn rejects_target_overrides_and_invalid_recurrences() {
        let mut data = json!({"definition":{"busy":"skip","body":"test","schedule":{"type":"recurring","first_run_at_utc":"2030-01-01T00:00:00.000Z","interval_minutes":5}}});
        let parse = |value| serde_json::from_value::<ScriptCreateSchedule>(value);
        assert!(parse(data.clone()).unwrap().is_valid());
        data["definition"]["schedule"]["interval_minutes"] = json!(0);
        assert!(!parse(data.clone()).unwrap().is_valid());
        data["definition"]["target"] = json!({"type":"new-chat"});
        assert!(parse(data).is_err());
    }
}
