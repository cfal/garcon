use std::time::Duration;

use garcon_agents_common::{
    jsonl::{JsonlLineResult, parse_first_jsonl_value},
    usage::usage_record::{
        MalformedUsage, NativeUsageTokenTotals, TranscriptUsageFormat, UsageLine, UsageRecord,
        UsageSpeed, parse_timestamp_ms,
    },
};
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{
    Number, is_safe_integer,
    json::{as_number, stringify},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const FORK_COPY_MAX_GAP: Duration = Duration::from_secs(1);

fn state_integer<E: serde::de::Error>(number: Number) -> Result<i64, E> {
    if is_safe_integer(number.0) {
        Ok(number.0 as i64)
    } else {
        Err(E::custom("expected a safe integer in Codex usage state"))
    }
}

fn fork_anchor<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    Option::<Number>::deserialize(deserializer)?
        .map(state_integer)
        .transpose()
}

fn baseline_count<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    state_integer(Number::deserialize(deserializer)?)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct CodexTokenUsage {
    #[serde(deserialize_with = "baseline_count")]
    input_tokens: i64,
    #[serde(deserialize_with = "baseline_count")]
    cached_input_tokens: i64,
    #[serde(deserialize_with = "baseline_count")]
    cache_write_input_tokens: i64,
    #[serde(deserialize_with = "baseline_count")]
    output_tokens: i64,
    #[serde(deserialize_with = "baseline_count")]
    reasoning_output_tokens: i64,
    #[serde(deserialize_with = "baseline_count")]
    total_tokens: i64,
}

impl CodexTokenUsage {
    fn fields(self) -> [i64; 6] {
        [
            self.input_tokens,
            self.cached_input_tokens,
            self.cache_write_input_tokens,
            self.output_tokens,
            self.reasoning_output_tokens,
            self.total_tokens,
        ]
    }

    fn valid(self) -> Option<Self> {
        (self
            .fields()
            .into_iter()
            .all(|n| (0..=JsSafeU64::MAX.get() as i64).contains(&n))
            && self.cached_input_tokens + self.cache_write_input_tokens <= self.input_tokens
            && self.reasoning_output_tokens <= self.output_tokens
            && self.total_tokens >= self.input_tokens + self.output_tokens)
            .then_some(self)
    }

    fn signature(&self) -> String {
        stringify(&json!(self))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageTurn {
    id: String,
    model: String,
    speed: Option<UsageSpeed>,
    has_context: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexUsageState {
    model: String,
    thread_model: Option<String>,
    thread_speed: Option<UsageSpeed>,
    turn: Option<UsageTurn>,
    session_id: String,
    saw_session_meta: bool,
    last_usage_signature: Option<String>,
    last_cumulative_usage: Option<CodexTokenUsage>,
    fork_thread_id: Option<String>,
    #[serde(default, deserialize_with = "fork_anchor")]
    fork_copy_anchor_ms: Option<i64>,
    saw_usage_record: bool,
}

pub(crate) fn create_codex_usage_state() -> CodexUsageState {
    CodexUsageState::default()
}

fn read_token_usage(value: &Value) -> Option<CodexTokenUsage> {
    if !value.is_object() {
        return None;
    }
    let count = |field: &Value| Some(JsSafeU64::from_f64(as_number(field)?)?.get() as i64);
    let input = count(&value["input_tokens"])?;
    let output = count(&value["output_tokens"])?;
    let number_or = |key, default| {
        let field = &value[key];
        if field.is_null() {
            Some(default)
        } else {
            count(field)
        }
    };
    CodexTokenUsage {
        input_tokens: input,
        cached_input_tokens: number_or("cached_input_tokens", 0)?,
        cache_write_input_tokens: number_or("cache_write_input_tokens", 0)?,
        output_tokens: output,
        reasoning_output_tokens: number_or("reasoning_output_tokens", 0)?,
        total_tokens: number_or("total_tokens", input + output)?,
    }
    .valid()
}

fn combine_usage(
    left: Option<CodexTokenUsage>,
    right: CodexTokenUsage,
    operation: fn(i64, i64) -> i64,
) -> Option<CodexTokenUsage> {
    let left = left.map_or([0; 6], CodexTokenUsage::fields);
    let right = right.fields();
    let [input, cached, write, output, reasoning, total] =
        std::array::from_fn(|i| operation(left[i], right[i]));
    CodexTokenUsage {
        input_tokens: input,
        cached_input_tokens: cached,
        cache_write_input_tokens: write,
        output_tokens: output,
        reasoning_output_tokens: reasoning,
        total_tokens: total,
    }
    .valid()
}

fn native_thread_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn is_forked_session_meta(payload: &Value) -> bool {
    payload["forked_from_id"].is_string()
        || payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"].is_string()
}

fn usage_speed_from_service_tier(tier: &Value) -> UsageSpeed {
    match tier.as_str() {
        Some("priority" | "fast") => UsageSpeed::Fast,
        Some("default") => UsageSpeed::Standard,
        Some("flex") => UsageSpeed::Flex,
        Some("ultrafast") => UsageSpeed::Ultrafast,
        None if tier.is_null() => UsageSpeed::Standard,
        _ => UsageSpeed::Unknown,
    }
}

fn consume_fork_copy(
    state: &mut CodexUsageState,
    timestamp_ms: i64,
    thread_id: Option<&str>,
) -> bool {
    let Some(anchor) = state.fork_copy_anchor_ms else {
        return false;
    };
    let belongs_to_child = thread_id.is_some() && thread_id == state.fork_thread_id.as_deref();
    let gap = Duration::from_millis(timestamp_ms.abs_diff(anchor));
    if !belongs_to_child && (timestamp_ms < anchor || gap < FORK_COPY_MAX_GAP) {
        state.fork_copy_anchor_ms = Some(timestamp_ms);
        return true;
    }
    state.fork_copy_anchor_ms = None;
    state.last_usage_signature = None;
    false
}

fn usage_record(
    session_id: &str,
    model: &str,
    timestamp_ms: i64,
    usage: CodexTokenUsage,
    speed: Option<UsageSpeed>,
    dedupe_key: String,
) -> UsageLine {
    UsageLine::Record(UsageRecord {
        timestamp_ms,
        model: model.into(),
        session_id: session_id.into(),
        totals: NativeUsageTokenTotals {
            uncached_input_tokens: Number(
                (usage.input_tokens - usage.cached_input_tokens - usage.cache_write_input_tokens)
                    as f64,
            ),
            cached_input_tokens: Number(usage.cached_input_tokens as f64),
            cache_write_tokens: Number(usage.cache_write_input_tokens as f64),
            output_tokens: Number(usage.output_tokens as f64),
            reasoning_tokens: Number(usage.reasoning_output_tokens as f64),
        },
        cache_write_1h_tokens: Number(0.0),
        speed: speed.unwrap_or(UsageSpeed::Standard),
        dedupe_key: Some(dedupe_key),
    })
}

fn parse_usage_record(
    entry: &Value,
    payload: &Value,
    state: &mut CodexUsageState,
) -> Option<UsageLine> {
    let timestamp_ms = parse_timestamp_ms(&entry["timestamp"]);
    state.saw_usage_record = true;
    if timestamp_ms.is_some_and(|at| consume_fork_copy(state, at, payload["thread_id"].as_str())) {
        return None;
    }
    let turn = state
        .turn
        .as_ref()
        .filter(|turn| Some(turn.id.as_str()) == payload["turn_id"].as_str());
    let model = turn.map_or(state.model.as_str(), |turn| turn.model.as_str());
    let (Some(at), Some(usage), Some(id)) = (
        timestamp_ms,
        read_token_usage(&payload["usage"]),
        payload["response_id"].as_str().filter(|id| !id.is_empty()),
    ) else {
        return Some(UsageLine::Malformed(MalformedUsage { timestamp_ms }));
    };
    if model.is_empty() {
        return Some(UsageLine::Malformed(MalformedUsage { timestamp_ms }));
    }
    if usage.input_tokens + usage.output_tokens == 0 {
        return None;
    }
    let speed = if state.turn.is_some() {
        Some(
            turn.and_then(|turn| turn.speed)
                .unwrap_or(UsageSpeed::Unknown),
        )
    } else {
        state.thread_speed
    };
    Some(usage_record(
        &state.session_id,
        model,
        at,
        usage,
        speed,
        format!("codex-response:{id}"),
    ))
}

pub fn parse_codex_usage_line(line: &str, state: &mut CodexUsageState) -> Option<UsageLine> {
    let entry = match parse_first_jsonl_value(line) {
        JsonlLineResult::Value { value, .. } => value,
        JsonlLineResult::Invalid { .. } | JsonlLineResult::Incomplete => {
            return Some(UsageLine::Malformed(MalformedUsage { timestamp_ms: None }));
        }
        JsonlLineResult::Empty => return None,
    };
    let payload = &entry["payload"];
    if !payload.is_object() {
        return None;
    }

    match entry["type"].as_str() {
        Some("session_meta") => {
            if state.saw_session_meta {
                return None;
            }
            state.saw_session_meta = true;
            let id = &payload["id"];
            let session_id = if id.is_null() {
                &payload["session_id"]
            } else {
                id
            };
            if let Some(session_id) = session_id.as_str() {
                state.session_id = session_id.into();
            }
            let at = parse_timestamp_ms(&entry["timestamp"]);
            if at.is_some() && is_forked_session_meta(payload) {
                state.fork_thread_id = id
                    .as_str()
                    .filter(|id| native_thread_id(id))
                    .map(str::to_owned);
                state.fork_copy_anchor_ms = at;
            }
            return None;
        }
        Some("token_usage_record") => return parse_usage_record(&entry, payload, state),
        Some("event_msg")
            if matches!(
                payload["type"].as_str(),
                Some("task_started" | "turn_started")
            ) =>
        {
            if let Some(id) = payload["turn_id"].as_str() {
                let model_changed = !state.model.is_empty()
                    && state
                        .thread_model
                        .as_ref()
                        .is_some_and(|model| !model.is_empty() && model != &state.model);
                state.turn = Some(UsageTurn {
                    id: id.into(),
                    model: if model_changed {
                        "unknown".into()
                    } else {
                        state.thread_model.as_ref().unwrap_or(&state.model).clone()
                    },
                    speed: state.thread_speed,
                    has_context: false,
                });
                return None;
            }
        }
        Some("turn_context") => {
            if let Some(model) = payload["model"].as_str() {
                state.model = model.into();
            }
            match payload["turn_id"].as_str() {
                None => state.turn = None,
                Some(id) => {
                    if let Some(turn) = state.turn.as_mut().filter(|turn| turn.id == id) {
                        turn.model.clone_from(&state.model);
                        turn.has_context = true;
                    } else {
                        state.turn = Some(UsageTurn {
                            id: id.into(),
                            model: state.model.clone(),
                            speed: state.thread_speed,
                            has_context: true,
                        });
                    }
                }
            }
            return None;
        }
        _ => {}
    }

    if payload["type"].as_str() == Some("thread_settings_applied") {
        let settings = &payload["thread_settings"];
        if settings.is_object() {
            if let Some(model) = settings["model"].as_str() {
                state.thread_model = Some(model.into());
            }
            state.thread_speed = Some(usage_speed_from_service_tier(&settings["service_tier"]));
            if let Some(turn) = state.turn.as_mut().filter(|turn| turn.speed.is_none()) {
                turn.speed = if turn.has_context {
                    state.thread_speed
                } else {
                    Some(UsageSpeed::Unknown)
                };
            }
        }
        return None;
    }
    let info = &payload["info"];
    if payload["type"].as_str() != Some("token_count") || !info.is_object() {
        return None;
    }
    let timestamp_ms =
        parse_timestamp_ms(&entry["timestamp"]).filter(|_| !state.model.is_empty())?;
    let last = read_token_usage(&info["last_token_usage"]);
    let raw_cumulative = &info["total_token_usage"];
    let has_cumulative = !raw_cumulative.is_null();
    let cumulative = read_token_usage(raw_cumulative);
    let previous = state.last_cumulative_usage;
    if let Some(cumulative) = cumulative {
        state.last_cumulative_usage = Some(cumulative);
    }

    if consume_fork_copy(state, timestamp_ms, None) {
        let signature = last.as_ref().map(CodexTokenUsage::signature);
        if let Some(last) = last
            && !has_cumulative
            && signature != state.last_usage_signature
        {
            state.last_cumulative_usage = combine_usage(previous, last, std::ops::Add::add);
        }
        state.last_usage_signature = signature;
        return None;
    }
    if state.saw_usage_record {
        return None;
    }
    let malformed = Some(UsageLine::Malformed(MalformedUsage {
        timestamp_ms: Some(timestamp_ms),
    }));
    let Some(last) = last else { return malformed };
    if has_cumulative && cumulative.is_none() {
        return malformed;
    }
    if last.input_tokens + last.output_tokens == 0 {
        state.last_usage_signature = None;
        return None;
    }
    if cumulative.is_some() && cumulative == previous {
        return None;
    }
    if last.total_tokens != last.input_tokens + last.output_tokens {
        return malformed;
    }

    let signature = last.signature();
    if let Some(cumulative) = cumulative {
        let restarted = cumulative == last;
        let reconciled = match previous {
            None => combine_usage(Some(cumulative), last, std::ops::Sub::sub).is_some(),
            Some(previous) => cumulative
                .fields()
                .into_iter()
                .zip(previous.fields())
                .zip(last.fields())
                .all(|((cumulative, previous), last)| cumulative - previous == last),
        };
        if !restarted && !reconciled {
            return malformed;
        }
    } else {
        if state.last_usage_signature.as_ref() == Some(&signature) {
            return None;
        }
        let Some(advanced) = combine_usage(previous, last, std::ops::Add::add) else {
            return malformed;
        };
        state.last_cumulative_usage = Some(advanced);
    }
    let cumulative = cumulative
        .as_ref()
        .map_or_else(String::new, CodexTokenUsage::signature);
    let dedupe_key = format!(
        "codex:{timestamp_ms}:{}:{signature}:{cumulative}",
        state.model
    );
    state.last_usage_signature = Some(signature);
    Some(usage_record(
        &state.session_id,
        &state.model,
        timestamp_ms,
        last,
        state.thread_speed,
        dedupe_key,
    ))
}

pub struct CodexUsageFormat;

impl TranscriptUsageFormat for CodexUsageFormat {
    type State = CodexUsageState;

    fn line_markers(&self) -> &[&str] {
        &[
            "\"token_usage_record\"",
            "\"token_count\"",
            "\"turn_context\"",
            "\"task_started\"",
            "\"turn_started\"",
            "\"thread_settings_applied\"",
            "\"session_meta\"",
        ]
    }

    fn create_state(&self) -> Self::State {
        create_codex_usage_state()
    }

    fn clone_state(&self, state: &Self::State) -> Self::State {
        state.clone()
    }

    fn parse_line(&self, line: &str, state: &mut Self::State) -> ExecutorResult<Option<UsageLine>> {
        Ok(parse_codex_usage_line(line, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_usage_follows_backward_timestamps_and_stops_at_one_second() {
        let mut state: CodexUsageState = serde_json::from_value({
            let mut value = json!(CodexUsageState::default());
            value["forkCopyAnchorMs"] = json!(-0.0);
            value
        })
        .unwrap();
        assert!(consume_fork_copy(&mut state, -2000, None));
        assert!(consume_fork_copy(&mut state, -1001, None));
        assert!(!consume_fork_copy(&mut state, -1, None));
        assert_eq!(state.fork_copy_anchor_ms, None);
    }

    #[test]
    fn rejects_unsafe_token_sums_and_negative_deltas() {
        let usage =
            |input, output| read_token_usage(&json!({"input_tokens":input,"output_tokens":output}));
        let max = JsSafeU64::MAX.as_f64();
        let largest = usage(max, 0.0).unwrap();
        let one = usage(1.0, -0.0).unwrap();
        assert!(usage(max, 1.0).is_none());
        assert!(usage(1.5, 0.0).is_none());
        assert!(combine_usage(Some(largest), one, std::ops::Add::add).is_none());
        assert!(combine_usage(Some(one), largest, std::ops::Sub::sub).is_none());
        let mut baseline = json!(one);
        baseline["input_tokens"] = json!(-1.0);
        let previous: CodexTokenUsage = serde_json::from_value(baseline).unwrap();
        assert_eq!(
            combine_usage(Some(previous), one, std::ops::Add::add)
                .unwrap()
                .input_tokens,
            0
        );
    }
}
