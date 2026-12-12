use serde::Serialize;
use serde_json::Value;

use crate::{
    garcon_agent_result::{
        AgentChildOutcome, AgentChildOutcomeNoticeDetail, AgentChildTerminalOutcome,
        GARCON_AGENT_OUTPUT_MAX_BYTES, parse_agent_child_outcome,
    },
    garcon_command_results::is_command_uuid,
    script::{SCRIPT_MAX_CALLS, ScriptValue},
    transcript_notice_details::{ScriptNoticeStatus, TranscriptNoticeDetail},
};

use super::{MAX_SAFE_ORDINAL, encode_frame};

const OPEN: &str = "<garcon-child-result>";
const CLOSE: &str = "</garcon-child-result>";
const MAX_BYTES: usize = 6 * GARCON_AGENT_OUTPUT_MAX_BYTES + 4096;

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptChildKind {
    StartAgent,
    ResumeAgent,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptChildResult {
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub call_index: u32,
    pub kind: ScriptChildKind,
    pub turn_id: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(flatten)]
    pub outcome: AgentChildTerminalOutcome,
}

impl ScriptChildResult {
    pub fn to_control_input(&self) -> Option<String> {
        let text = encode_frame(OPEN, CLOSE, self, MAX_BYTES)?;
        parse_script_child_result_notice(&text)?;
        Some(text)
    }
}

pub fn parse_script_child_result_notice(text: &str) -> Option<(String, TranscriptNoticeDetail)> {
    if text.len() > MAX_BYTES {
        return None;
    }
    let body = text.strip_prefix(OPEN)?.strip_suffix(CLOSE)?;
    if body.contains(['<', '>', '&']) {
        return None;
    }
    let ScriptValue::Object(fields) = serde_json::from_str(body).ok()? else {
        return None;
    };
    let mut raw = fields
        .into_iter()
        .map(|(key, value)| Some((key, serde_json::to_value(value).ok()?)))
        .collect::<Option<serde_json::Map<String, Value>>>()?;
    let kind = match raw.remove("kind")?.as_str()? {
        "start_agent" => "agent-start-outcome",
        "resume_agent" => "agent-resume-outcome",
        _ => return None,
    };
    if !is_command_uuid(raw.remove("turnId")?.as_str()?)
        || raw.remove("callIndex")?.as_u64()? >= SCRIPT_MAX_CALLS as u64
        || !(1..=MAX_SAFE_ORDINAL).contains(&raw.get("requestOrdinal")?.as_u64()?)
        || raw.contains_key("type")
        || raw.contains_key("async")
        || raw.get("ref").is_some_and(|value| {
            value.as_str().is_none_or(|text| {
                text.is_empty() || text.len() > 128 || text.chars().any(char::is_control)
            })
        })
    {
        return None;
    }
    raw.insert("type".into(), kind.into());
    raw.insert("async".into(), false.into());
    raw.insert("ref".into(), "script-notification".into());
    let base = match parse_agent_child_outcome(&raw.into())? {
        AgentChildOutcomeNoticeDetail::AgentStartOutcome(base)
        | AgentChildOutcomeNoticeDetail::AgentResumeOutcome(base) => base,
    };
    let AgentChildOutcome::Terminal(terminal) = base.outcome else {
        return None;
    };
    let (title, status, code) = match terminal {
        AgentChildTerminalOutcome::Completed { .. } => {
            ("Script child completed.", ScriptNoticeStatus::Ok, None)
        }
        AgentChildTerminalOutcome::Failed { error_code, .. } => (
            "Script child failed.",
            ScriptNoticeStatus::Error,
            Some(error_code.as_str().into()),
        ),
        AgentChildTerminalOutcome::Interrupted { .. } => (
            "Script child was interrupted.",
            ScriptNoticeStatus::Error,
            Some("CHILD_INTERRUPTED".into()),
        ),
        AgentChildTerminalOutcome::ResultUnavailable { .. } => (
            "Script child outcome is unavailable.",
            ScriptNoticeStatus::Unknown,
            Some("CHILD_RESULT_UNAVAILABLE".into()),
        ),
    };
    Some((
        title.into(),
        TranscriptNoticeDetail::ScriptOutcome {
            request_view_id: base.correlation.request_view_id,
            request_ordinal: base.correlation.request_ordinal,
            status,
            code,
            line: None,
            effect_count: 1,
        },
    ))
}
