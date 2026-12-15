use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    garcon_command_results::is_command_uuid,
    script::{
        SCRIPT_MAX_CALLS, SCRIPT_MAX_VALUE_BYTES, ScriptReturn, ScriptValue, script_fits_encoded,
    },
    transcript_notice_details::{ScriptNoticeStatus, TranscriptNoticeDetail},
};

mod child;
mod effects;
pub use child::{ScriptChildKind, ScriptChildResult, parse_script_child_result_notice};
pub use effects::{
    ScriptEffect, ScriptEffectStatus, ScriptMessageEffect, ScriptMessageEffectStatus,
};

const OPEN: &str = "<garcon-script-result>";
const CLOSE: &str = "</garcon-script-result>";
pub const SCRIPT_EFFECT_BYTES: usize = 80 << 10;
const MAX_ENVELOPE_BYTES: usize = 6 * (SCRIPT_MAX_VALUE_BYTES + SCRIPT_EFFECT_BYTES) + (8 << 10);
const MAX_SAFE_ORDINAL: u64 = 9_007_199_254_740_991;
pub const MAX_SCRIPT_DIAGNOSTIC_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptResultStatus {
    Ok,
    Error,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptPersistStatus {
    Unchanged,
    Committed,
    Discarded,
    Conflict,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptErrorPhase {
    Frame,
    Compile,
    Runtime,
    Host,
    Limit,
    Result,
    Persist,
    Transport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptResultError {
    pub phase: ScriptErrorPhase,
    pub code: String,
    pub message: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub line: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub call_index: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub function: Option<String>,
}

impl ScriptResultError {
    fn is_valid(&self) -> bool {
        is_token(&self.code)
            && !self.message.is_empty()
            && self.message.len() <= MAX_SCRIPT_DIAGNOSTIC_BYTES
            && self.line != Some(0)
            && self
                .call_index
                .is_none_or(|index| (index as usize) < SCRIPT_MAX_CALLS)
            && self.function.as_deref().is_none_or(is_token)
    }
}

fn is_token(text: &str) -> bool {
    !text.is_empty() && text.len() <= 128 && text.bytes().all(|byte| byte.is_ascii_graphic())
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptResultEnvelope {
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub status: ScriptResultStatus,
    effects: Vec<ScriptEffect>,
    pub persist_status: ScriptPersistStatus,
    #[serde(
        default = "silent",
        skip_serializing_if = "is_silent",
        serialize_with = "serialize_return",
        deserialize_with = "deserialize_return"
    )]
    pub value: ScriptReturn,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub error: Option<ScriptResultError>,
}

fn silent() -> ScriptReturn {
    ScriptReturn::Silent
}

fn is_silent(result: &ScriptReturn) -> bool {
    matches!(result, ScriptReturn::Silent)
}

fn serialize_return<S: Serializer>(
    result: &ScriptReturn,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match result {
        ScriptReturn::Silent | ScriptReturn::Null => serializer.serialize_none(),
        ScriptReturn::Value(value) => value.serialize(serializer),
    }
}

fn deserialize_return<'de, D: Deserializer<'de>>(d: D) -> Result<ScriptReturn, D::Error> {
    Ok(Option::<ScriptValue>::deserialize(d)?.map_or(ScriptReturn::Null, ScriptReturn::Value))
}

impl ScriptResultEnvelope {
    pub fn success(
        view: String,
        ordinal: u64,
        value: ScriptReturn,
        persist: ScriptPersistStatus,
    ) -> Self {
        Self {
            request_view_id: view,
            request_ordinal: ordinal,
            status: ScriptResultStatus::Ok,
            effects: Vec::new(),
            persist_status: persist,
            value,
            error: None,
        }
    }

    pub fn failure(
        view: String,
        ordinal: u64,
        error: ScriptResultError,
        persist: ScriptPersistStatus,
    ) -> Self {
        Self {
            request_view_id: view,
            request_ordinal: ordinal,
            status: if persist == ScriptPersistStatus::Unknown {
                ScriptResultStatus::Unknown
            } else {
                ScriptResultStatus::Error
            },
            effects: Vec::new(),
            persist_status: persist,
            value: ScriptReturn::Silent,
            error: Some(error),
        }
    }

    pub fn with_effects(mut self, effects: Vec<ScriptEffect>) -> Self {
        if effects
            .iter()
            .any(|effect| effect.status() == ScriptEffectStatus::Unknown)
        {
            self.status = ScriptResultStatus::Unknown;
        }
        self.effects = effects;
        self
    }

    fn is_valid(&self) -> bool {
        if !is_command_uuid(&self.request_view_id)
            || !(1..=MAX_SAFE_ORDINAL).contains(&self.request_ordinal)
        {
            return false;
        }
        if self.effects.len() > SCRIPT_MAX_CALLS
            || !self.effects.iter().all(ScriptEffect::is_valid)
            || !self
                .effects
                .windows(2)
                .all(|pair| pair[0].index() < pair[1].index())
            || !script_fits_encoded(&self.effects, SCRIPT_EFFECT_BYTES)
            || self.effects.iter().any(|effect| {
                (!matches!(effect.status(), ScriptEffectStatus::Accepted)
                    && self.status == ScriptResultStatus::Ok)
                    || (effect.status() == ScriptEffectStatus::Unknown
                        && self.status != ScriptResultStatus::Unknown)
            })
        {
            return false;
        }
        match (self.status, &self.error, &self.value) {
            (ScriptResultStatus::Ok, None, value) => {
                matches!(
                    self.persist_status,
                    ScriptPersistStatus::Unchanged | ScriptPersistStatus::Committed
                ) && match value {
                    ScriptReturn::Value(value) => {
                        value.depth_is_valid(0)
                            && script_fits_encoded(value, SCRIPT_MAX_VALUE_BYTES)
                    }
                    _ => true,
                }
            }
            (
                ScriptResultStatus::Error | ScriptResultStatus::Unknown,
                Some(error),
                ScriptReturn::Silent,
            ) => {
                error.is_valid()
                    && self.persist_status != ScriptPersistStatus::Committed
                    && (self.persist_status != ScriptPersistStatus::Unknown
                        || self.status == ScriptResultStatus::Unknown)
            }
            _ => false,
        }
    }

    pub fn to_control_input(&self) -> Option<String> {
        if !self.is_valid() || (self.status == ScriptResultStatus::Ok && is_silent(&self.value)) {
            return None;
        }
        encode_frame(OPEN, CLOSE, self, MAX_ENVELOPE_BYTES)
    }

    pub fn notice(&self) -> (String, TranscriptNoticeDetail) {
        let (status, summary) = match self.status {
            ScriptResultStatus::Ok => (ScriptNoticeStatus::Ok, "Script completed."),
            ScriptResultStatus::Error => (ScriptNoticeStatus::Error, "Script failed."),
            ScriptResultStatus::Unknown => {
                (ScriptNoticeStatus::Unknown, "Script outcome is unknown.")
            }
        };
        (
            summary.to_owned(),
            TranscriptNoticeDetail::ScriptOutcome {
                request_view_id: self.request_view_id.clone(),
                request_ordinal: self.request_ordinal,
                status,
                code: self.error.as_ref().map(|error| error.code.clone()),
                line: self.error.as_ref().and_then(|error| error.line),
                effect_count: self.effects.len() as u32,
            },
        )
    }
}

fn encode_frame(open: &str, close: &str, value: &impl Serialize, max: usize) -> Option<String> {
    let json = serde_json::to_string(value)
        .ok()?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    let text = format!("{open}\n{json}\n{close}");
    (text.len() <= max).then_some(text)
}

fn decode_frame<T: serde::de::DeserializeOwned>(
    text: &str,
    open: &str,
    close: &str,
    max: usize,
) -> Option<T> {
    if text.len() > max {
        return None;
    }
    let body = text.strip_prefix(open)?.strip_suffix(close)?;
    if body.contains(['<', '>', '&']) {
        return None;
    }
    garcon_js::json::from_strict_slice(body.as_bytes()).ok()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoricalResult {
    request_view_id: String,
    request_ordinal: u64,
    status: ScriptResultStatus,
    effects: Vec<ScriptValue>,
    persist_status: ScriptPersistStatus,
    #[serde(default = "silent", deserialize_with = "deserialize_return")]
    value: ScriptReturn,
    #[serde(default, deserialize_with = "present")]
    error: Option<ScriptResultError>,
}

impl HistoricalResult {
    fn into_envelope(self) -> Option<ScriptResultEnvelope> {
        if self.effects.len() > SCRIPT_MAX_CALLS
            || !script_fits_encoded(&self.effects, SCRIPT_EFFECT_BYTES)
        {
            return None;
        }
        Some(ScriptResultEnvelope {
            request_view_id: self.request_view_id,
            request_ordinal: self.request_ordinal,
            status: self.status,
            effects: self
                .effects
                .into_iter()
                .map(effects::historical_effect)
                .collect::<Option<_>>()?,
            persist_status: self.persist_status,
            value: self.value,
            error: self.error,
        })
    }
}

pub fn parse_script_result_notice(text: &str) -> Option<(String, TranscriptNoticeDetail)> {
    let result: ScriptResultEnvelope = decode_frame(text, OPEN, CLOSE, MAX_ENVELOPE_BYTES)
        .or_else(|| {
            decode_frame::<HistoricalResult>(text, OPEN, CLOSE, MAX_ENVELOPE_BYTES)?.into_envelope()
        })?;
    if !result.is_valid() || (result.status == ScriptResultStatus::Ok && is_silent(&result.value)) {
        return None;
    }
    Some(result.notice())
}

#[cfg(test)]
mod tests;
