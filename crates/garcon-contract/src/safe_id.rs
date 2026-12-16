use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;

static SAFE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_-]{1,63}$").expect("safe ID pattern compiles"));

pub(crate) fn is_safe_id(value: &Value) -> bool {
    value.as_str().is_some_and(is_safe_id_text)
}

pub(crate) fn is_safe_id_text(id: &str) -> bool {
    SAFE_ID_RE.is_match(id)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct SafeId(String);

impl SafeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl<'de> Deserialize<'de> for SafeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        if is_safe_id_text(&id) {
            Ok(Self(id))
        } else {
            Err(D::Error::custom(
                "expected a lowercase letter followed by 1 to 63 lowercase letters, digits, '_' or '-'",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn accepts_only_the_safe_identifier_pattern() {
        let longest = format!("a{}", "b".repeat(63));
        for id in ["ab", "claude", "open-ai_2", longest.as_str()] {
            let parsed: SafeId = serde_json::from_value(json!(id)).unwrap();
            assert_eq!(parsed.as_str(), id);
            assert_eq!(serde_json::to_value(&parsed).unwrap(), json!(id));
            assert_eq!(
                serde_json::from_value::<SafeId>(serde_json::to_value(&parsed).unwrap()).unwrap(),
                parsed
            );
            assert!(is_safe_id_text(id));
            assert!(is_safe_id(&json!(id)));
        }
        for value in [
            json!("a"),
            json!("Ab"),
            json!("1a"),
            json!("a b"),
            json!("ab\n"),
            json!(format!("a{}", "b".repeat(64))),
            json!(42),
            json!(null),
        ] {
            assert!(
                serde_json::from_value::<SafeId>(value.clone()).is_err(),
                "{value}"
            );
            assert!(!value.as_str().is_some_and(is_safe_id_text), "{value}");
            assert!(!is_safe_id(&value), "{value}");
        }
    }
}
