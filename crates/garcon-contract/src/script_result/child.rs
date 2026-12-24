use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    garcon_agent_result::{
        AgentChildOutcome, AgentChildOutcomeNoticeDetail, AgentChildOutput,
        AgentChildTerminalOutcome, GARCON_AGENT_OUTPUT_MAX_BYTES, child_output_rejection,
        parse_child_outcome_fields,
    },
    garcon_command_results::is_command_uuid,
    script::{SCRIPT_MAX_CALLS, ScriptValue},
};

use super::{MAX_SAFE_ORDINAL, ScriptResultStatus, decode_frame, encode_frame};

const OPEN: &str = "<garcon-child-result>";
const CLOSE: &str = "</garcon-child-result>";
const MAX_BYTES: usize = 6 * GARCON_AGENT_OUTPUT_MAX_BYTES + 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptChildKind {
    StartChat,
    ResumeChat,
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
    #[serde(flatten, serialize_with = "serialize_child_outcome")]
    pub outcome: AgentChildTerminalOutcome,
}

fn serialize_child_outcome<S: serde::Serializer>(
    outcome: &AgentChildTerminalOutcome,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if let AgentChildTerminalOutcome::Completed {
        chat_id,
        output: AgentChildOutput::Available { text, .. },
    } = outcome
        && let Some(reason) = child_output_rejection(text)
    {
        return AgentChildTerminalOutcome::Completed {
            chat_id: chat_id.clone(),
            output: AgentChildOutput::Unavailable { reason },
        }
        .serialize(serializer);
    }
    outcome.serialize(serializer)
}

impl ScriptChildResult {
    pub fn to_control_input(&self) -> Option<String> {
        let text = encode_frame(OPEN, CLOSE, self, MAX_BYTES)?;
        parse_script_child_result_control(&text)?;
        Some(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptChildControl {
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub call_index: u32,
    pub kind: ScriptChildKind,
    pub status: ScriptResultStatus,
    pub count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

pub fn parse_script_child_result_control(text: &str) -> Option<ScriptChildControl> {
    let ScriptValue::Object(fields) = decode_frame(text, OPEN, CLOSE, MAX_BYTES)? else {
        return None;
    };
    let mut raw = fields
        .into_iter()
        .map(|(key, value)| Some((key, serde_json::to_value(value).ok()?)))
        .collect::<Option<serde_json::Map<String, Value>>>()?;
    let kind = match raw.remove("kind")?.as_str()? {
        "start_chat" => "agent-start-outcome",
        "resume_chat" => "agent-resume-outcome",
        _ => return None,
    };
    let call_index = raw.remove("callIndex")?.as_u64()?;
    if !is_command_uuid(raw.remove("turnId")?.as_str()?)
        || call_index >= SCRIPT_MAX_CALLS as u64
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
    let base = match parse_child_outcome_fields(&raw.into())? {
        AgentChildOutcomeNoticeDetail::AgentStartOutcome(base)
        | AgentChildOutcomeNoticeDetail::AgentResumeOutcome(base) => base,
    };
    let AgentChildOutcome::Terminal(terminal) = base.outcome else {
        return None;
    };
    let (status, code) = match terminal {
        AgentChildTerminalOutcome::Completed { .. } => (ScriptResultStatus::Ok, None),
        AgentChildTerminalOutcome::Failed { error_code, .. } => {
            (ScriptResultStatus::Error, Some(error_code.as_str().into()))
        }
        AgentChildTerminalOutcome::Interrupted { .. } => {
            (ScriptResultStatus::Error, Some("CHILD_INTERRUPTED".into()))
        }
        AgentChildTerminalOutcome::ResultUnavailable { .. } => (
            ScriptResultStatus::Unknown,
            Some("CHILD_RESULT_UNAVAILABLE".into()),
        ),
    };
    Some(ScriptChildControl {
        request_view_id: base.correlation.request_view_id,
        request_ordinal: base.correlation.request_ordinal,
        call_index: u32::try_from(call_index).ok()?,
        kind: match kind {
            "agent-start-outcome" => ScriptChildKind::StartChat,
            _ => ScriptChildKind::ResumeChat,
        },
        status,
        count: 1,
        code,
    })
}
