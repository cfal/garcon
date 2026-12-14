use garcon_js::{OptionalNullable, trim};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error as _, IgnoredAny, Unexpected},
};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::{chat_id::ChatId, js_safe_u64::JsSafeU64, trimmed_string::NonEmptyTrimmedString};

pub const COMMAND_CORRELATION_ID_MAX_BYTES: usize = 256;
pub const QUEUE_ENTRY_ID_MAX_BYTES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct CommandRequestValidationError {
    pub message: String,
}

impl CommandRequestValidationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

pub fn is_command_correlation_id_within_limit(value: &str) -> bool {
    value.len() <= COMMAND_CORRELATION_ID_MAX_BYTES
}

pub fn is_queue_entry_id_within_limit(value: &str) -> bool {
    value.len() <= QUEUE_ENTRY_ID_MAX_BYTES
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct TrimmedString(String);

impl TrimmedString {
    pub fn into_string(self) -> String {
        self.0
    }
}

impl<'de> Deserialize<'de> for TrimmedString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(Self(trim(&text).to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct CommandCorrelationId(String);

impl CommandCorrelationId {
    pub fn into_string(self) -> String {
        self.0
    }
}

impl<'de> Deserialize<'de> for CommandCorrelationId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = NonEmptyTrimmedString::deserialize(deserializer)?;
        if is_command_correlation_id_within_limit(&id) {
            Ok(Self(id.into_string()))
        } else {
            Err(D::Error::custom(format!(
                "expected at most {COMMAND_CORRELATION_ID_MAX_BYTES} bytes"
            )))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct CommandChatId(ChatId);

impl CommandChatId {
    pub fn into_chat_id(self) -> ChatId {
        self.0
    }
}

impl<'de> Deserialize<'de> for CommandChatId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = NonEmptyTrimmedString::deserialize(deserializer)?;
        ChatId::parse_str(&id)
            .map(Self)
            .map_err(|_| D::Error::custom("expected a valid 16-digit Unix-microsecond timestamp"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct NonBlankString(String);

impl NonBlankString {
    pub(crate) fn into_string(self) -> String {
        self.0
    }
}

impl<'de> Deserialize<'de> for NonBlankString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if trim(&text).is_empty() {
            Err(D::Error::custom("expected a string that is not blank"))
        } else {
            Ok(Self(text))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct QueueEntryId(String);

impl QueueEntryId {
    pub(crate) fn into_string(self) -> String {
        self.0
    }
}

impl<'de> Deserialize<'de> for QueueEntryId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = NonEmptyTrimmedString::deserialize(deserializer)?;
        if is_queue_entry_id_within_limit(&id) {
            Ok(Self(id.into_string()))
        } else {
            Err(D::Error::custom(format!(
                "expected at most {QUEUE_ENTRY_ID_MAX_BYTES} bytes"
            )))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct PositiveSafeInteger(JsSafeU64);

impl PositiveSafeInteger {
    pub(crate) fn get(self) -> u64 {
        self.0.get()
    }
}

impl<'de> Deserialize<'de> for PositiveSafeInteger {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsSafeU64::deserialize(deserializer)?;
        if value.get() >= 1 {
            Ok(Self(value))
        } else {
            Err(D::Error::invalid_value(
                Unexpected::Unsigned(value.get()),
                &"a safe integer of at least 1",
            ))
        }
    }
}

pub(crate) fn sorted_unique_ordinals(ordinals: Vec<PositiveSafeInteger>) -> Option<Vec<u64>> {
    let mut ordinals: Vec<u64> = ordinals.into_iter().map(PositiveSafeInteger::get).collect();
    ordinals.sort_unstable();
    ordinals.dedup();
    (!ordinals.is_empty()).then_some(ordinals)
}

pub(crate) fn absent<T>() -> OptionalNullable<T> {
    OptionalNullable::ABSENT
}

pub(crate) struct Present;

impl<'de> Deserialize<'de> for Present {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        IgnoredAny::deserialize(deserializer).map(|_| Self)
    }
}

pub(crate) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

pub(crate) const REQUEST_OBJECT_REQUIRED: &str = "request body must be an object";

pub fn request_record(value: &Value) -> Result<&Map<String, Value>, CommandRequestValidationError> {
    value
        .as_object()
        .ok_or_else(|| CommandRequestValidationError::new(REQUEST_OBJECT_REQUIRED))
}

pub fn required_string<'a>(
    body: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, CommandRequestValidationError> {
    required_content(body, field).map(trim)
}

pub fn required_command_correlation_id<'a>(
    body: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, CommandRequestValidationError> {
    validate_correlation_id(required_string(body, field)?, field)
}

pub(crate) fn validate_correlation_id<'a>(
    value: &'a str,
    field: &str,
) -> Result<&'a str, CommandRequestValidationError> {
    if !is_command_correlation_id_within_limit(value) {
        return Err(CommandRequestValidationError::new(format!(
            "{field} must be at most {COMMAND_CORRELATION_ID_MAX_BYTES} bytes"
        )));
    }
    Ok(value)
}

pub fn required_chat_id(
    body: &Map<String, Value>,
    field: &str,
) -> Result<ChatId, CommandRequestValidationError> {
    validate_chat_id(required_string(body, field)?, field)
}

pub(crate) fn validate_chat_id(
    value: &str,
    field: &str,
) -> Result<ChatId, CommandRequestValidationError> {
    ChatId::parse_str(value).map_err(|_| {
        CommandRequestValidationError::new(format!(
            "{field} must be a valid 16-digit Unix-microsecond timestamp"
        ))
    })
}

pub fn optional_chat_id(
    body: &Map<String, Value>,
    field: &str,
) -> Result<Option<ChatId>, CommandRequestValidationError> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        _ => required_chat_id(body, field).map(Some),
    }
}

pub fn required_content<'a>(
    body: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, CommandRequestValidationError> {
    validate_content(body.get(field).and_then(Value::as_str), field)
}

pub(crate) fn validate_content<'a>(
    value: Option<&'a str>,
    field: &str,
) -> Result<&'a str, CommandRequestValidationError> {
    value
        .filter(|value| !trim(value).is_empty())
        .ok_or_else(|| CommandRequestValidationError::new(format!("{field} is required")))
}

pub fn optional_string<'a>(
    body: &'a Map<String, Value>,
    field: &str,
    trim_whitespace: bool,
) -> Result<Option<&'a str>, CommandRequestValidationError> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(if trim_whitespace { trim(value) } else { value })),
        _ => Err(CommandRequestValidationError::new(format!(
            "{field} must be a string"
        ))),
    }
}

pub fn optional_non_empty_string<'a>(
    body: &'a Map<String, Value>,
    field: &str,
) -> Result<Option<&'a str>, CommandRequestValidationError> {
    let value = optional_string(body, field, true)?;
    if value == Some("") {
        return Err(CommandRequestValidationError::new(format!(
            "{field} must not be empty"
        )));
    }
    Ok(value)
}

pub fn optional_nullable_string<'a>(
    body: &'a Map<String, Value>,
    field: &str,
) -> Result<OptionalNullable<&'a str>, CommandRequestValidationError> {
    match body.get(field) {
        None => Ok(OptionalNullable::ABSENT),
        Some(Value::Null) => Ok(OptionalNullable::NULL),
        Some(Value::String(value)) => Ok(OptionalNullable::some(trim(value))),
        _ => Err(CommandRequestValidationError::new(format!(
            "{field} must be a string or null"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn command_newtypes_trim_validate_and_round_trip() {
        let chat: CommandChatId = serde_json::from_value(json!(" 1000000000000001 ")).unwrap();
        assert_eq!(
            serde_json::to_value(&chat).unwrap(),
            json!("1000000000000001")
        );
        assert_eq!(
            serde_json::from_value::<CommandChatId>(serde_json::to_value(&chat).unwrap()).unwrap(),
            chat
        );
        for value in [
            json!(""),
            json!("  "),
            json!("chat"),
            json!(1000000000000001_u64),
        ] {
            assert!(
                serde_json::from_value::<CommandChatId>(value.clone()).is_err(),
                "{value}"
            );
        }
        let id: CommandCorrelationId = serde_json::from_value(json!(" request ")).unwrap();
        assert_eq!(serde_json::to_value(&id).unwrap(), json!("request"));
        assert_eq!(
            serde_json::from_value::<CommandCorrelationId>(serde_json::to_value(&id).unwrap())
                .unwrap(),
            id
        );
        let longest = "x".repeat(COMMAND_CORRELATION_ID_MAX_BYTES);
        assert!(serde_json::from_value::<CommandCorrelationId>(json!(longest)).is_ok());
        for value in [json!(" "), json!(format!("{longest}x")), json!(7)] {
            assert!(serde_json::from_value::<CommandCorrelationId>(value.clone()).is_err());
        }
        let text: TrimmedString = serde_json::from_value(json!("  ")).unwrap();
        assert_eq!(serde_json::to_value(&text).unwrap(), json!(""));
        assert_eq!(
            serde_json::from_value::<TrimmedString>(serde_json::to_value(&text).unwrap()).unwrap(),
            text
        );
        assert!(serde_json::from_value::<TrimmedString>(json!(7)).is_err());
    }

    #[test]
    fn non_blank_strings_keep_their_whitespace_and_round_trip() {
        let text: NonBlankString = serde_json::from_value(json!(" /work ")).unwrap();
        assert_eq!(serde_json::to_value(&text).unwrap(), json!(" /work "));
        assert_eq!(
            serde_json::from_value::<NonBlankString>(serde_json::to_value(&text).unwrap()).unwrap(),
            text
        );
        for value in [json!(""), json!(" \u{feff} "), json!(null), json!(1)] {
            assert!(
                serde_json::from_value::<NonBlankString>(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn queue_entry_ids_and_positive_integers_validate_and_round_trip() {
        let bytes_128 = "\u{1f600}".repeat(32);
        let id: QueueEntryId = serde_json::from_value(json!(format!(" {bytes_128} "))).unwrap();
        assert_eq!(serde_json::to_value(&id).unwrap(), json!(bytes_128));
        assert_eq!(
            serde_json::from_value::<QueueEntryId>(serde_json::to_value(&id).unwrap()).unwrap(),
            id
        );
        for value in [json!(" "), json!(format!("{bytes_128}x")), json!(1)] {
            assert!(
                serde_json::from_value::<QueueEntryId>(value.clone()).is_err(),
                "{value}"
            );
        }
        let revision: PositiveSafeInteger = serde_json::from_value(json!(1)).unwrap();
        assert_eq!(revision.get(), 1);
        assert_eq!(serde_json::to_value(revision).unwrap(), json!(1));
        for value in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!(9_007_199_254_740_992_u64),
            json!("1"),
        ] {
            assert!(
                serde_json::from_value::<PositiveSafeInteger>(value.clone()).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn applies_distinct_trim_and_empty_content_rules() {
        let value = json!({"body":" \u{feff}line\n ","blank":"  ","null":null});
        let record = request_record(&value).unwrap();
        assert_eq!(
            required_content(record, "body").unwrap(),
            " \u{feff}line\n "
        );
        assert_eq!(required_string(record, "body").unwrap(), "line");
        assert!(required_content(record, "blank").is_err());
        assert_eq!(optional_string(record, "blank", true).unwrap(), Some(""));
        assert!(optional_non_empty_string(record, "blank").is_err());
        assert_eq!(
            optional_nullable_string(record, "missing").unwrap(),
            OptionalNullable::ABSENT
        );
        assert_eq!(
            optional_nullable_string(record, "null").unwrap(),
            OptionalNullable::NULL
        );
    }

    #[test]
    fn bounds_ids_by_utf8_bytes_after_trimming() {
        let bytes_256 = "\u{1f600}".repeat(64);
        assert!(is_command_correlation_id_within_limit(&bytes_256));
        assert!(!is_queue_entry_id_within_limit(&bytes_256));
        let value = json!({"requestId": format!("  {bytes_256}  "), "chatId": "bad"});
        let record = request_record(&value).unwrap();
        assert_eq!(
            required_command_correlation_id(record, "requestId").unwrap(),
            bytes_256
        );
        assert_eq!(
            required_chat_id(record, "chatId").unwrap_err().message,
            "chatId must be a valid 16-digit Unix-microsecond timestamp"
        );
        assert!(optional_chat_id(record, "missing").unwrap().is_none());
    }
}
