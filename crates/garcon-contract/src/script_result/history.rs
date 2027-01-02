use super::*;
use crate::garcon_agent_result::{
    AgentChildOutcome, AgentChildOutcomeNoticeDetail, AgentChildTerminalOutcome,
    GARCON_AGENT_OUTPUT_MAX_BYTES, parse_child_outcome_fields,
};
use crate::script::ScriptValue;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoricalResult {
    request_view_id: String,
    request_ordinal: u64,
    status: ScriptResultStatus,
    effects: Vec<ScriptValue>,
    #[serde(default, deserialize_with = "present")]
    chat_data_status: Option<ScriptChatDataStatus>,
    #[serde(default, deserialize_with = "present")]
    persist_status: Option<ScriptChatDataStatus>,
    #[serde(default = "silent", deserialize_with = "deserialize_return")]
    value: ScriptReturn,
    #[serde(default, deserialize_with = "present")]
    error: Option<ScriptValue>,
}

fn stored_result(text: &str) -> Option<ScriptResultEnvelope> {
    if let Some(result) = decode_frame(text, OPEN, CLOSE, MAX_HISTORICAL_RESULT_BYTES) {
        return Some(result);
    }
    let raw: HistoricalResult = decode_frame(text, OPEN, CLOSE, MAX_HISTORICAL_RESULT_BYTES)?;
    let mut effects = serde_json::to_value(raw.effects).ok()?;
    let mut historical = raw.persist_status.is_some();
    let chat_data_status = raw.chat_data_status.xor(raw.persist_status)?;
    let error = match raw.error {
        Some(mut value) => {
            if let ScriptValue::Object(fields) = &mut value
                && let Some(ScriptValue::String(phase)) = fields.get_mut("phase")
                && phase == "persist"
            {
                *phase = "chat_data".into();
                historical = true;
            }
            Some(serde_json::from_value(serde_json::to_value(value).ok()?).ok()?)
        }
        None => None,
    };
    for effect in effects.as_array_mut()? {
        let fields = effect.as_object_mut()?;
        let name = match fields.get("kind")?.as_str()? {
            "start_chat" => "start_child_chat",
            "resume_chat" => {
                fields.remove("ref");
                "resume_child_chat"
            }
            "stop_chat" => "stop_child_chat",
            "delete_chat" => "delete_child_chat",
            "ticket_write" => {
                if let Some(reference) = fields.remove("ref") {
                    historical = true;
                    fields.insert("idempotency_key".into(), reference);
                }
                continue;
            }
            "workspace" => {
                let operation = match fields.get("operation")?.as_str()? {
                    "retire_child" => "archive_child_chat",
                    "watch_turns" => "watch_child_turns",
                    "create_workflow" => "create_saved_workflow",
                    "update_workflow" => "update_saved_workflow",
                    "delete_workflow" => "delete_saved_workflow",
                    _ => continue,
                };
                historical = true;
                fields.insert("operation".into(), operation.into());
                continue;
            }
            _ => continue,
        };
        historical = true;
        fields.insert("kind".into(), name.into());
    }
    if !historical {
        return None;
    }
    Some(ScriptResultEnvelope {
        request_view_id: raw.request_view_id,
        request_ordinal: raw.request_ordinal,
        status: raw.status,
        effects: serde_json::from_value(effects).ok()?,
        chat_data_status,
        value: raw.value,
        error,
    })
}

pub fn imported_result(text: &str) -> Option<ScriptResultControl> {
    let result = stored_result(text)?;
    if result.status == ScriptResultStatus::Ok && is_silent(&result.value) {
        return None;
    }
    result.result_control()
}

pub fn stored_watch(text: &str) -> Option<ScriptWatchControl> {
    let mut result = stored_result(text)?;
    let ScriptReturn::Value(ScriptValue::Object(value)) = &mut result.value else {
        return None;
    };
    let ScriptValue::Array(turns) = value.get_mut("turns")? else {
        return None;
    };
    for turn in turns {
        let ScriptValue::Object(fields) = turn else {
            return None;
        };
        if let Some(value) = fields.remove("best_effort") {
            fields.insert("incomplete".into(), value);
        }
        match fields.remove("archive_status") {
            None => {}
            Some(ScriptValue::String(value)) if watch::valid_id(&value) => {
                if value == "unconfirmed" {
                    let ScriptValue::String(status) = fields.get_mut("status")? else {
                        return None;
                    };
                    *status = "unknown".into();
                }
            }
            Some(_) => return None,
        }
    }
    watch::watch_control(result)
}

pub fn imported_child(text: &str) -> Option<ScriptUpdateStored> {
    let ScriptValue::Object(fields) = decode_frame(
        text,
        "<garcon-child-result>",
        "</garcon-child-result>",
        6 * GARCON_AGENT_OUTPUT_MAX_BYTES + 4096,
    )?
    else {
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
    Some(ScriptUpdateStored {
        invocation_id: None,
        request_view_id: base.correlation.request_view_id,
        request_ordinal: base.correlation.request_ordinal,
        update_id: format!("child:{call_index}"),
        kind: ScriptUpdateKind::Child,
        status,
        count: 1,
        code,
        native_result_input: true,
    })
}
