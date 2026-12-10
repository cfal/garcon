use std::ops::Deref;

use garcon_js::trim;
use serde::{Deserialize, Deserializer, Serialize, de::Error};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct NonEmptyTrimmedString(String);

impl NonEmptyTrimmedString {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl Deref for NonEmptyTrimmedString {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for NonEmptyTrimmedString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        match trim(&text) {
            "" => Err(D::Error::custom("expected a non-empty string")),
            trimmed if trimmed.len() == text.len() => Ok(Self(text)),
            trimmed => Ok(Self(trimmed.to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn trims_ecmascript_whitespace_and_refuses_what_remains_empty() {
        for (input, expected) in [
            ("name", "name"),
            ("  two words\n", "two words"),
            ("\u{feff}\u{3000}x\u{a0}", "x"),
            ("\u{85}", "\u{85}"),
            ("\u{fffd}", "\u{fffd}"),
        ] {
            let parsed: NonEmptyTrimmedString = serde_json::from_value(json!(input)).unwrap();
            assert_eq!(parsed.as_str(), expected);
            assert_eq!(serde_json::to_value(&parsed).unwrap(), json!(expected));
            assert_eq!(
                serde_json::from_value::<NonEmptyTrimmedString>(
                    serde_json::to_value(&parsed).unwrap()
                )
                .unwrap(),
                parsed
            );
        }
        for value in [
            json!(""),
            json!(" \t\r\n"),
            json!("\u{2028}\u{feff}"),
            json!(42),
            json!(true),
            json!(null),
            json!(["name"]),
        ] {
            assert!(
                serde_json::from_value::<NonEmptyTrimmedString>(value.clone()).is_err(),
                "{value}"
            );
        }
    }
}
