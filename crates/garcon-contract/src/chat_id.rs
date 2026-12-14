use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use garcon_js::json::{Opaque, as_number};
use garcon_js::{is_integer, is_safe_integer};

pub(crate) const CHAT_ID_LENGTH: usize = 16;
const MICROSECONDS_PER_MILLISECOND: u64 = 1_000;
const MAX_SAFE_CHAT_ID: u64 = 9_007_199_254_740_991;
const MAX_DATE_MS: f64 = 8_640_000_000_000_000.0;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct ChatId(String);

impl ChatId {
    pub fn parse_str(text: &str) -> Result<Self, InvalidChatIdError> {
        microseconds_of(text)?;
        Ok(Self(text.to_owned()))
    }

    pub fn created_at_ms(&self) -> i64 {
        (validated_microseconds(&self.0) / MICROSECONDS_PER_MILLISECOND) as i64
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ChatId {
    type Err = InvalidChatIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse_str(text)
    }
}

impl Deref for ChatId {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for ChatId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for ChatId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ChatId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ChatId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ChatId, D::Error> {
        let text = String::deserialize(deserializer)?;
        microseconds_of(&text).map_err(serde::de::Error::custom)?;
        Ok(ChatId(text))
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("Chat ID must be a valid 16-digit Unix-microsecond timestamp")]
pub struct InvalidChatIdError {
    pub value: InvalidChatIdValue,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InvalidChatIdValue {
    Undefined,
    Number(f64),
    Json(Opaque),
}

impl InvalidChatIdValue {
    pub fn from_json(value: Option<&Value>) -> Self {
        match value {
            None => Self::Undefined,
            Some(value) => as_number(value).map_or_else(
                || Self::Json(Opaque::from_value(value.clone())),
                Self::Number,
            ),
        }
    }
}

impl InvalidChatIdError {
    pub fn new(value: InvalidChatIdValue) -> Self {
        Self { value }
    }

    fn from_json(value: Option<&Value>) -> Self {
        Self::new(InvalidChatIdValue::from_json(value))
    }
}

fn validated_microseconds(text: &str) -> u64 {
    text.bytes()
        .fold(0, |value, byte| value * 10 + u64::from(byte - b'0'))
}

fn microseconds_of(text: &str) -> Result<u64, InvalidChatIdError> {
    let invalid = || {
        InvalidChatIdError::new(InvalidChatIdValue::Json(Opaque::from_value(Value::String(
            text.to_owned(),
        ))))
    };
    if text.len() != CHAT_ID_LENGTH || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    let epoch_micros = validated_microseconds(text);
    if epoch_micros > MAX_SAFE_CHAT_ID {
        return Err(invalid());
    }
    let epoch_ms = (epoch_micros / MICROSECONDS_PER_MILLISECOND) as f64;
    if !is_safe_integer(epoch_ms) || epoch_ms <= 0.0 || epoch_ms.abs() > MAX_DATE_MS {
        return Err(invalid());
    }
    Ok(epoch_micros)
}

pub fn parse_chat_id(value: &Value) -> Result<ChatId, InvalidChatIdError> {
    let text = value
        .as_str()
        .ok_or_else(|| InvalidChatIdError::from_json(Some(value)))?;
    ChatId::parse_str(text)
}

pub fn parse_chat_id_input(value: Option<&Value>) -> Result<ChatId, InvalidChatIdError> {
    parse_chat_id(value.ok_or_else(|| InvalidChatIdError::new(InvalidChatIdValue::Undefined))?)
}

pub fn chat_id_from_epoch_microseconds(epoch_micros: u64) -> Result<ChatId, InvalidChatIdError> {
    ChatId::parse_str(&epoch_micros.to_string())
}

pub fn chat_id_from_timestamp(
    epoch_ms: f64,
    micros_within_ms: f64,
) -> Result<ChatId, InvalidChatIdError> {
    if !is_safe_integer(epoch_ms) || epoch_ms <= 0.0 {
        return Err(InvalidChatIdError::new(InvalidChatIdValue::Number(
            epoch_ms,
        )));
    }
    if !is_integer(micros_within_ms) || !(0.0..=999.0).contains(&micros_within_ms) {
        return Err(InvalidChatIdError::new(InvalidChatIdValue::Number(
            micros_within_ms,
        )));
    }
    let epoch_micros = epoch_ms as u64 * MICROSECONDS_PER_MILLISECOND + micros_within_ms as u64;
    chat_id_from_epoch_microseconds(epoch_micros)
}

pub fn chat_id_created_at(chat_id: &str) -> Result<i64, InvalidChatIdError> {
    let epoch_micros = microseconds_of(chat_id)?;
    Ok((epoch_micros / MICROSECONDS_PER_MILLISECOND) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_js::to_iso_string;
    use serde_json::json;

    #[test]
    fn borrowed_chat_ids_preserve_string_hash_and_equality() {
        use std::hash::{BuildHasher, RandomState};

        let hashes = RandomState::new();
        let id = ChatId::parse_str("1783725900000123").unwrap();
        let borrowed: &str = id.borrow();
        assert_eq!(borrowed, id.as_str());
        assert_eq!(hashes.hash_one(&id), hashes.hash_one(borrowed));
        for text in ["1783725900000123", "1783725900000124"] {
            let other = ChatId::parse_str(text).unwrap();
            assert_eq!(id == other, borrowed == text);
        }
    }

    #[test]
    fn created_at_ms_truncates_validated_microseconds_at_both_limits() {
        for (text, expected) in [
            ("0000000000001000", 1),
            ("1783725900000999", 1_783_725_900_000),
            ("9007199254740991", 9_007_199_254_740),
        ] {
            let parsed = ChatId::parse_str(text).unwrap();
            let decoded: ChatId = serde_json::from_value(json!(text)).unwrap();
            assert_eq!(parsed.created_at_ms(), expected);
            assert_eq!(decoded.created_at_ms(), expected);
            assert_eq!(chat_id_created_at(text).unwrap(), expected);
        }
    }

    #[test]
    fn parses_the_canonical_safe_microsecond_format() {
        let chat_id = "1783725900000123";
        assert_eq!(parse_chat_id(&json!(chat_id)).unwrap().as_str(), chat_id);
        assert!(is_safe_integer(chat_id.parse::<f64>().unwrap()));
        let created = chat_id_created_at(chat_id).unwrap();
        assert_eq!(
            to_iso_string(created).unwrap(),
            to_iso_string(1_783_725_900_000).unwrap()
        );
    }

    #[test]
    fn formats_timestamps_and_microsecond_suffixes() {
        assert_eq!(
            chat_id_from_timestamp(1_783_725_900_000.0, 7.0)
                .unwrap()
                .as_str(),
            "1783725900000007"
        );
        assert_eq!(
            chat_id_from_epoch_microseconds(1_783_725_900_000_999)
                .unwrap()
                .as_str(),
            "1783725900000999"
        );
    }

    #[test]
    fn rejects_invalid_id() {
        for chat_id in [
            "1783725900000",
            "178372590000007",
            "17837259000000123",
            "178372590000007231252",
            " 1783725900000123",
            "1783725900000123 ",
            "+178372590000123",
            "178372590000.123",
            "1783725900000e3",
            "abcdefghij123456",
            "9999999999999999",
        ] {
            let error = parse_chat_id(&json!(chat_id)).unwrap_err();
            assert_eq!(
                error.to_string(),
                "Chat ID must be a valid 16-digit Unix-microsecond timestamp",
                "{chat_id}"
            );
            assert_eq!(
                error.value,
                InvalidChatIdValue::from_json(Some(&json!(chat_id)))
            );
        }
        for value in [
            Value::Null,
            json!(1783725900000123_u64),
            json!([]),
            json!({}),
        ] {
            assert!(parse_chat_id(&value).is_err());
        }
        assert!(parse_chat_id(&json!("١٧٨٣٧٢٥٩٠٠٠٠٠١٢٣")).is_err());
    }

    #[test]
    fn rejects_invalid_timestamp_components() {
        assert!(chat_id_from_timestamp(0.0, 0.0).is_err());
        assert!(chat_id_from_timestamp(1_783_725_900_000.0, -1.0).is_err());
        assert!(chat_id_from_timestamp(1_783_725_900_000.0, 1_000.0).is_err());
        assert!(chat_id_from_timestamp(f64::NAN, 0.0).is_err());
        assert!(chat_id_from_timestamp(1_783_725_900_000.5, 0.0).is_err());
        assert!(chat_id_from_timestamp(1_783_725_900_000.0, 0.5).is_err());
        assert_eq!(
            chat_id_from_timestamp(0.0, 7.0).unwrap_err().value,
            InvalidChatIdValue::Number(0.0)
        );
        assert_eq!(
            chat_id_from_timestamp(1_783_725_900_000.0, -1.0)
                .unwrap_err()
                .value,
            InvalidChatIdValue::Number(-1.0)
        );
    }

    #[test]
    fn rejected_timestamp_keeps_the_original_double() {
        for rejected in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0] {
            let error = chat_id_from_timestamp(rejected, 0.0).unwrap_err();
            let InvalidChatIdValue::Number(number) = error.value else {
                panic!("rejected value was not a number");
            };
            assert_eq!(number.to_bits(), rejected.to_bits());
        }
    }

    #[test]
    fn distinguishes_absent_null_and_opaque_rejected_values() {
        assert_eq!(
            parse_chat_id_input(None).unwrap_err().value,
            InvalidChatIdValue::Undefined,
        );
        for value in [Value::Null, json!({"value": ["synthetic", 1.0]})] {
            assert_eq!(
                parse_chat_id(&value).unwrap_err().value,
                InvalidChatIdValue::Json(Opaque::from_value(value)),
            );
        }
    }

    #[test]
    fn a_chat_id_round_trips_through_json_only_when_canonical() {
        let id: ChatId = garcon_js::json::from_str("\"1783725900000123\"").unwrap();
        assert_eq!(id.as_str(), "1783725900000123");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"1783725900000123\"");
        assert!(garcon_js::json::from_str::<ChatId>("\"1783725900000\"").is_err());
    }
}
