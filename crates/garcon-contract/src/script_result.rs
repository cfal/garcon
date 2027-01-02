use garcon_js::{is_safe_integer, json::as_number};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Value, json};

use crate::{
    garcon_command_results::is_command_uuid,
    script::{
        NullableValue, SCRIPT_MAX_CALLS, SCRIPT_MAX_VALUE_BYTES, ScriptReturn, script_fits_encoded,
    },
    script_frame::{ScriptKind, ScriptSource, parse_script_source},
    script_permissions::DenialCause,
};

mod agent;
mod effects;
pub use agent::parse_agent_result;
pub mod history;
mod watch;
pub use effects::{
    ScriptEffect, ScriptEffectStatus, ScriptMessageEffect, ScriptMessageEffectStatus,
};
pub use watch::{
    SCRIPT_WATCH_FAILED_CODE, SCRIPT_WATCH_MAX_MEMBERS, SCRIPT_WATCH_UNKNOWN_CODE,
    ScriptWatchControl,
};

const OPEN: &str = "<garcon-script-result>";
const CLOSE: &str = "</garcon-script-result>";
pub const SCRIPT_EFFECT_BYTES: usize = 257 << 10;
const MAX_HISTORICAL_RESULT_BYTES: usize =
    6 * (SCRIPT_MAX_VALUE_BYTES + SCRIPT_EFFECT_BYTES) + (8 << 10);
pub(crate) const MAX_SAFE_ORDINAL: u64 = 9_007_199_254_740_991;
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
pub enum ScriptChatDataStatus {
    Unchanged,
    Committed,
    #[serde(rename = "partlySaved")]
    PartlySaved,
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
    #[serde(rename = "chat_data")]
    ChatData,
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
    pub chat_data_status: ScriptChatDataStatus,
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
        ScriptReturn::Silent | ScriptReturn::Empty | ScriptReturn::Null => {
            serializer.serialize_none()
        }
        ScriptReturn::Value(value) => value.serialize(serializer),
    }
}

fn deserialize_return<'de, D: Deserializer<'de>>(d: D) -> Result<ScriptReturn, D::Error> {
    Ok(Option::<NullableValue>::deserialize(d)?
        .map_or(ScriptReturn::Empty, |NullableValue(value)| {
            ScriptReturn::Value(value)
        }))
}

impl ScriptResultEnvelope {
    pub fn success(
        view: String,
        ordinal: u64,
        value: ScriptReturn,
        chat_data: ScriptChatDataStatus,
    ) -> Self {
        Self {
            request_view_id: view,
            request_ordinal: ordinal,
            status: ScriptResultStatus::Ok,
            effects: Vec::new(),
            chat_data_status: chat_data,
            value,
            error: None,
        }
    }

    pub fn failure(
        view: String,
        ordinal: u64,
        mut error: ScriptResultError,
        chat_data: ScriptChatDataStatus,
    ) -> Self {
        error.message.truncate(
            error
                .message
                .floor_char_boundary(MAX_SCRIPT_DIAGNOSTIC_BYTES),
        );
        Self {
            request_view_id: view,
            request_ordinal: ordinal,
            status: if chat_data == ScriptChatDataStatus::Unknown {
                ScriptResultStatus::Unknown
            } else {
                ScriptResultStatus::Error
            },
            effects: Vec::new(),
            chat_data_status: chat_data,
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
        if !valid_effects(&self.effects, self.status) {
            return false;
        }
        match (self.status, &self.error, &self.value) {
            (ScriptResultStatus::Ok, None, value) => {
                matches!(
                    self.chat_data_status,
                    ScriptChatDataStatus::Unchanged | ScriptChatDataStatus::Committed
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
                    && self.chat_data_status != ScriptChatDataStatus::Committed
                    && (self.chat_data_status != ScriptChatDataStatus::Unknown
                        || self.status == ScriptResultStatus::Unknown)
            }
            _ => false,
        }
    }

    pub fn return_kind(&self) -> ScriptReturnKind {
        match &self.value {
            ScriptReturn::Silent => ScriptReturnKind::Silent,
            ScriptReturn::Empty => ScriptReturnKind::NoValue,
            ScriptReturn::Null | ScriptReturn::Value(_) => ScriptReturnKind::Value,
        }
    }

    pub fn result_control(&self) -> Option<ScriptResultControl> {
        if !self.is_valid() {
            return None;
        }
        Some(ScriptResultControl {
            request_view_id: self.request_view_id.clone(),
            request_ordinal: self.request_ordinal,
            status: self.status,
            return_kind: self.return_kind(),
            effect_count: u32::try_from(self.effects.len()).ok()?,
            code: self.error.as_ref().map(|error| error.code.clone()),
            line: self.error.as_ref().and_then(|error| error.line),
        })
    }

    pub fn stored_outcome(
        &self,
        invocation_id: &str,
        denial_cause: Option<DenialCause>,
        executor_id: Option<&str>,
    ) -> Option<ScriptOutcomeStored> {
        let control = self.result_control()?;
        Some(ScriptOutcomeStored {
            invocation_id: Some(invocation_id.to_owned()),
            request_view_id: control.request_view_id,
            request_ordinal: control.request_ordinal,
            status: control.status,
            return_kind: control.return_kind,
            effect_count: control.effect_count,
            effects: self.effects.clone(),
            message: self.error.as_ref().map(|error| error.message.clone()),
            code: control.code,
            line: control.line,
            denial_cause: denial_cause.filter(|_| control.status == ScriptResultStatus::Error),
            executor_id: executor_id.map(str::to_owned),
            native_result_input: false,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptReturnKind {
    Silent,
    Value,
    NoValue,
    Historical,
}

impl ScriptReturnKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::Value => "value",
            Self::NoValue => "none",
            Self::Historical => "historical",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "silent" => Some(Self::Silent),
            "value" => Some(Self::Value),
            "none" => Some(Self::NoValue),
            "historical" => Some(Self::Historical),
            _ => None,
        }
    }
}

impl Serialize for ScriptReturnKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptResultContentKind {
    GarconScriptResult,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptResultContent {
    #[serde(rename = "type")]
    pub kind: ScriptResultContentKind,
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub status: ScriptResultStatus,
    pub return_kind: ScriptReturnKind,
    pub effect_count: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<ScriptEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denial_cause: Option<DenialCause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<String>,
}

fn valid_effects(effects: &[ScriptEffect], status: ScriptResultStatus) -> bool {
    effects.len() <= SCRIPT_MAX_CALLS
        && effects.iter().all(ScriptEffect::is_valid)
        && effects
            .windows(2)
            .all(|pair| pair[0].index() < pair[1].index())
        && script_fits_encoded(&effects, SCRIPT_EFFECT_BYTES)
        && effects.iter().all(|effect| match status {
            ScriptResultStatus::Ok => effect.status() == ScriptEffectStatus::Accepted,
            ScriptResultStatus::Error => effect.status() != ScriptEffectStatus::Unknown,
            ScriptResultStatus::Unknown => true,
        })
}

fn private_details(
    raw: &serde_json::Map<String, Value>,
    status: ScriptResultStatus,
    count: u32,
) -> (Vec<ScriptEffect>, Option<String>) {
    let effects = raw
        .get("effects")
        .and_then(|value| garcon_js::json::from_str(&garcon_js::json::stringify(value)).ok())
        .filter(|effects: &Vec<ScriptEffect>| {
            effects.len() == count as usize && valid_effects(effects, status)
        })
        .unwrap_or_default();
    let message = raw
        .get("message")
        .and_then(Value::as_str)
        .filter(|text| {
            status != ScriptResultStatus::Ok
                && !text.is_empty()
                && text.len() <= MAX_SCRIPT_DIAGNOSTIC_BYTES
        })
        .map(str::to_owned);
    (effects, message)
}

pub fn parse_script_result_content(value: &Value) -> Option<ScriptResultContent> {
    let raw = value.as_object()?;
    if raw.get("type")?.as_str()? != "garcon-script-result" {
        return None;
    }
    if raw.keys().any(|key| {
        !matches!(
            key.as_str(),
            "type"
                | "requestViewId"
                | "requestOrdinal"
                | "status"
                | "returnKind"
                | "effectCount"
                | "effects"
                | "message"
                | "code"
                | "line"
                | "denialCause"
                | "executorId"
        )
    }) {
        return None;
    }
    let request_view_id = raw
        .get("requestViewId")?
        .as_str()
        .filter(|value| is_command_uuid(value))?
        .to_owned();
    let request_ordinal = parse_ordinal(raw.get("requestOrdinal")?)?;
    let status = parse_status(raw.get("status")?)?;
    let return_kind = ScriptReturnKind::parse(raw.get("returnKind")?.as_str()?)?;
    let effect_count = parse_count(raw.get("effectCount")?)?;
    let (effects, message) = private_details(raw, status, effect_count);
    let code = match raw.get("code") {
        None => None,
        Some(value) => Some(parse_token(value)?),
    };
    let line = match raw.get("line") {
        None => None,
        Some(value) => Some(parse_line(value)?),
    };
    let denial_cause = match raw.get("denialCause") {
        None => None,
        Some(value) => Some(DenialCause::parse(value.as_str()?)?),
    };
    let executor_id = match raw.get("executorId") {
        None => None,
        Some(value) => Some(parse_token(value)?),
    };
    if status == ScriptResultStatus::Ok
        && (code.is_some() || line.is_some() || denial_cause.is_some())
        || denial_cause.is_some() && status != ScriptResultStatus::Error
    {
        return None;
    }
    Some(ScriptResultContent {
        kind: ScriptResultContentKind::GarconScriptResult,
        request_view_id,
        request_ordinal,
        status,
        return_kind,
        effect_count,
        effects,
        message,
        code,
        line,
        denial_cause,
        executor_id,
    })
}

pub(crate) fn parse_status(value: &Value) -> Option<ScriptResultStatus> {
    match value.as_str()? {
        "ok" => Some(ScriptResultStatus::Ok),
        "error" => Some(ScriptResultStatus::Error),
        "unknown" => Some(ScriptResultStatus::Unknown),
        _ => None,
    }
}

pub(crate) fn parse_ordinal(value: &Value) -> Option<u64> {
    let number = as_number(value)?;
    (is_safe_integer(number) && number >= 1.0 && number <= MAX_SAFE_ORDINAL as f64)
        .then_some(number as u64)
}

pub(crate) fn parse_count(value: &Value) -> Option<u32> {
    let number = as_number(value)?;
    (number.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&number))
        .then_some(number as u32)
}

pub(crate) fn parse_token(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    is_token(text).then(|| text.to_owned())
}

fn parse_line(value: &Value) -> Option<u32> {
    let number = as_number(value)?;
    (number.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&number))
        .then_some(number as u32)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptRequestStored {
    Current {
        invocation_id: String,
        source: ScriptSource,
        kind: ScriptKind,
    },
    Legacy,
}

impl ScriptRequestStored {
    pub fn invocation_id(&self) -> Option<&str> {
        match self {
            Self::Current { invocation_id, .. } => Some(invocation_id),
            Self::Legacy => None,
        }
    }

    pub fn to_detail_value(&self) -> Value {
        match self {
            Self::Current {
                invocation_id,
                source,
                kind,
            } => json!({
                "type": "script-request",
                "invocationId": invocation_id,
                "source": source,
                "kind": kind.as_str(),
            }),
            Self::Legacy => json!({ "type": "script-request" }),
        }
    }

    pub fn parse_detail_value(value: &Value) -> Option<Self> {
        let raw = value.as_object()?;
        if raw.get("type")?.as_str()? != "script-request" {
            return None;
        }
        if raw.len() == 1 {
            return Some(Self::Legacy);
        }
        if raw.len() != 4
            || raw
                .keys()
                .any(|key| !matches!(key.as_str(), "type" | "invocationId" | "source" | "kind"))
        {
            return None;
        }
        let invocation_id = raw
            .get("invocationId")?
            .as_str()
            .filter(|value| is_command_uuid(value))?
            .to_owned();
        let source = parse_script_source(raw.get("source")?)?;
        let kind = ScriptKind::parse(raw.get("kind")?.as_str()?)?;
        Some(Self::Current {
            invocation_id,
            source,
            kind,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptOutcomeStored {
    pub invocation_id: Option<String>,
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub status: ScriptResultStatus,
    pub return_kind: ScriptReturnKind,
    pub effect_count: u32,
    pub effects: Vec<ScriptEffect>,
    pub message: Option<String>,
    pub code: Option<String>,
    pub line: Option<u32>,
    pub denial_cause: Option<DenialCause>,
    pub executor_id: Option<String>,
    pub native_result_input: bool,
}

impl ScriptOutcomeStored {
    pub fn to_detail_value(&self) -> Value {
        let mut detail = serde_json::Map::new();
        detail.insert("type".into(), Value::String("script-outcome".into()));
        if let Some(id) = &self.invocation_id {
            detail.insert("invocationId".into(), Value::String(id.clone()));
        }
        detail.insert(
            "requestViewId".into(),
            Value::String(self.request_view_id.clone()),
        );
        detail.insert(
            "requestOrdinal".into(),
            Value::Number(self.request_ordinal.into()),
        );
        detail.insert(
            "status".into(),
            serde_json::to_value(self.status)
                .ok()
                .unwrap_or(Value::Null),
        );
        detail.insert(
            "returnKind".into(),
            Value::String(self.return_kind.as_str().into()),
        );
        detail.insert(
            "effectCount".into(),
            Value::Number(self.effect_count.into()),
        );
        if !self.effects.is_empty() {
            detail.insert("effects".into(), json!(self.effects));
        }
        if let Some(message) = &self.message {
            detail.insert("message".into(), Value::String(message.clone()));
        }
        if let Some(code) = &self.code {
            detail.insert("code".into(), Value::String(code.clone()));
        }
        if let Some(line) = self.line {
            detail.insert("line".into(), Value::Number(line.into()));
        }
        if let Some(cause) = self.denial_cause {
            detail.insert("denialCause".into(), Value::String(cause.as_str().into()));
        }
        if let Some(executor_id) = &self.executor_id {
            detail.insert("executorId".into(), Value::String(executor_id.clone()));
        }
        if self.native_result_input {
            detail.insert("nativeResultInput".into(), Value::Bool(true));
        }
        Value::Object(detail)
    }

    pub fn parse_detail_value(value: &Value) -> Option<Self> {
        let raw = value.as_object()?;
        if raw.get("type")?.as_str()? != "script-outcome" {
            return None;
        }
        if raw.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type"
                    | "invocationId"
                    | "requestViewId"
                    | "requestOrdinal"
                    | "status"
                    | "returnKind"
                    | "effectCount"
                    | "effects"
                    | "message"
                    | "code"
                    | "line"
                    | "denialCause"
                    | "executorId"
                    | "nativeResultInput"
                    | "title"
            )
        }) {
            return None;
        }
        let invocation_id = match raw.get("invocationId") {
            None => None,
            Some(value) => Some(
                value
                    .as_str()
                    .filter(|value| is_command_uuid(value))?
                    .to_owned(),
            ),
        };
        let request_view_id = raw
            .get("requestViewId")?
            .as_str()
            .filter(|value| is_command_uuid(value))?
            .to_owned();
        let request_ordinal = parse_ordinal(raw.get("requestOrdinal")?)?;
        let status = parse_status(raw.get("status")?)?;
        let return_kind = match raw.get("returnKind") {
            None => ScriptReturnKind::Historical,
            Some(value) => ScriptReturnKind::parse(value.as_str()?)?,
        };
        let effect_count = parse_count(raw.get("effectCount")?)?;
        let (effects, message) = private_details(raw, status, effect_count);
        let code = match raw.get("code") {
            None => None,
            Some(value) => Some(parse_token(value)?),
        };
        let line = match raw.get("line") {
            None => None,
            Some(value) => Some(parse_line(value)?),
        };
        let denial_cause = match raw.get("denialCause") {
            None => None,
            Some(value) => Some(DenialCause::parse(value.as_str()?)?),
        };
        let executor_id = match raw.get("executorId") {
            None => None,
            Some(value) => Some(parse_token(value)?),
        };
        let native_result_input = match raw.get("nativeResultInput") {
            None => false,
            Some(value) => value.as_bool()?,
        };
        if let Some(title) = raw.get("title")
            && !title.is_string()
            && !title.is_null()
        {
            return None;
        }
        if status == ScriptResultStatus::Ok
            && (code.is_some() || line.is_some() || denial_cause.is_some())
            || denial_cause.is_some() && status != ScriptResultStatus::Error
        {
            return None;
        }
        Some(Self {
            invocation_id,
            request_view_id,
            request_ordinal,
            status,
            return_kind,
            effect_count,
            effects,
            message,
            code,
            line,
            denial_cause,
            executor_id,
            native_result_input,
        })
    }

    pub fn result_content(&self, redacted: bool) -> ScriptResultContent {
        ScriptResultContent {
            kind: ScriptResultContentKind::GarconScriptResult,
            request_view_id: self.request_view_id.clone(),
            request_ordinal: self.request_ordinal,
            status: self.status,
            return_kind: self.return_kind,
            effect_count: self.effect_count,
            effects: if redacted {
                vec![]
            } else {
                self.effects.clone()
            },
            message: if redacted { None } else { self.message.clone() },
            code: self.code.clone(),
            line: self.line,
            denial_cause: self.denial_cause,
            executor_id: (!redacted).then(|| self.executor_id.clone()).flatten(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptUpdateKind {
    Child,
    Watch,
}

impl ScriptUpdateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Child => "child",
            Self::Watch => "watch",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "child" => Some(Self::Child),
            "watch" => Some(Self::Watch),
            _ => None,
        }
    }
}

impl Serialize for ScriptUpdateKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptUpdateStored {
    pub invocation_id: Option<String>,
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub update_id: String,
    pub kind: ScriptUpdateKind,
    pub status: ScriptResultStatus,
    pub count: u32,
    pub code: Option<String>,
    pub native_result_input: bool,
}

impl ScriptUpdateStored {
    pub fn to_detail_value(&self) -> Value {
        let mut detail = serde_json::Map::new();
        detail.insert("type".into(), Value::String("script-update".into()));
        if let Some(id) = &self.invocation_id {
            detail.insert("invocationId".into(), Value::String(id.clone()));
        }
        detail.insert(
            "requestViewId".into(),
            Value::String(self.request_view_id.clone()),
        );
        detail.insert(
            "requestOrdinal".into(),
            Value::Number(self.request_ordinal.into()),
        );
        detail.insert("updateId".into(), Value::String(self.update_id.clone()));
        detail.insert("kind".into(), Value::String(self.kind.as_str().into()));
        detail.insert(
            "status".into(),
            serde_json::to_value(self.status)
                .ok()
                .unwrap_or(Value::Null),
        );
        detail.insert("count".into(), Value::Number(self.count.into()));
        if let Some(code) = &self.code {
            detail.insert("code".into(), Value::String(code.clone()));
        }
        if self.native_result_input {
            detail.insert("nativeResultInput".into(), Value::Bool(true));
        }
        Value::Object(detail)
    }

    pub fn parse_detail_value(value: &Value) -> Option<Self> {
        let raw = value.as_object()?;
        if raw.get("type")?.as_str()? != "script-update" {
            return None;
        }
        if raw.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type"
                    | "invocationId"
                    | "requestViewId"
                    | "requestOrdinal"
                    | "updateId"
                    | "kind"
                    | "status"
                    | "count"
                    | "code"
                    | "nativeResultInput"
                    | "title"
            )
        }) {
            return None;
        }
        let invocation_id = match raw.get("invocationId") {
            None => None,
            Some(value) => Some(
                value
                    .as_str()
                    .filter(|value| is_command_uuid(value))?
                    .to_owned(),
            ),
        };
        let request_view_id = raw
            .get("requestViewId")?
            .as_str()
            .filter(|value| is_command_uuid(value))?
            .to_owned();
        let request_ordinal = parse_ordinal(raw.get("requestOrdinal")?)?;
        let update_id = parse_token(raw.get("updateId")?)?;
        let kind = ScriptUpdateKind::parse(raw.get("kind")?.as_str()?)?;
        let status = parse_status(raw.get("status")?)?;
        let count = parse_count(raw.get("count")?)?;
        let code = match raw.get("code") {
            None => None,
            Some(value) => Some(parse_token(value)?),
        };
        let native_result_input = match raw.get("nativeResultInput") {
            None => false,
            Some(value) => value.as_bool()?,
        };
        if let Some(title) = raw.get("title")
            && !title.is_string()
            && !title.is_null()
        {
            return None;
        }
        if status == ScriptResultStatus::Ok && code.is_some() {
            return None;
        }
        Some(Self {
            invocation_id,
            request_view_id,
            request_ordinal,
            update_id,
            kind,
            status,
            count,
            code,
            native_result_input,
        })
    }

    pub fn tool_id(&self) -> String {
        match &self.invocation_id {
            Some(id) => format!("garcon-script:{id}"),
            None => legacy_tool_id(&self.request_view_id, self.request_ordinal),
        }
    }
}

pub fn legacy_tool_id(request_view_id: &str, request_ordinal: u64) -> String {
    format!("garcon-script:legacy:{request_view_id}:{request_ordinal}")
}

pub fn script_tool_id(invocation_id: &str) -> String {
    format!("garcon-script:{invocation_id}")
}

pub fn parse_script_tool_id(tool_id: &str) -> Option<&str> {
    let invocation = tool_id.strip_prefix("garcon-script:")?;
    (!invocation.is_empty() && is_token(tool_id)).then_some(invocation)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptResultControl {
    pub request_view_id: String,
    pub request_ordinal: u64,
    pub status: ScriptResultStatus,
    pub return_kind: ScriptReturnKind,
    pub effect_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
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

pub fn parse_script_result_control(text: &str) -> Option<ScriptResultControl> {
    let result: ScriptResultEnvelope =
        decode_frame(text, OPEN, CLOSE, MAX_HISTORICAL_RESULT_BYTES)?;
    if !result.is_valid() || (result.status == ScriptResultStatus::Ok && is_silent(&result.value)) {
        return None;
    }
    result.result_control()
}

#[cfg(test)]
mod tests;
