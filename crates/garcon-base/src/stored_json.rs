use crate::errors::{DiagnosticError, ErrorMetadata};
use garcon_js::json::{Opaque, parse_unambiguous};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{subject} is not valid JSON")]
pub struct MalformedStoredJsonError {
    pub subject: String,
}

pub fn parse_stored_json(text: &str, subject: &str) -> Result<Opaque, MalformedStoredJsonError> {
    Opaque::parse(text).map_err(|_| MalformedStoredJsonError {
        subject: subject.into(),
    })
}

pub fn parse_unambiguous_stored_json(
    text: &str,
    subject: &str,
) -> Result<Opaque, MalformedStoredJsonError> {
    parse_unambiguous(text)
        .map(Opaque::from_value)
        .map_err(|_| MalformedStoredJsonError {
            subject: subject.into(),
        })
}

impl DiagnosticError for MalformedStoredJsonError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata::named("MalformedStoredJsonError")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stored_json() {
        let parsed = parse_stored_json(r#"{"synthetic":true}"#, "synthetic.json").unwrap();
        assert_eq!(parsed["synthetic"], true);
    }

    #[test]
    fn refuses_unpaired_surrogates_and_repeated_members_only_where_text_must_be_exact() {
        for lone in [r"\ud800", r"\udc00", r"\udc00\ud800"] {
            let text = format!(r#"{{"synthetic":"before{lone}after"}}"#);
            assert!(parse_stored_json(&text, "synthetic.json").is_ok());
            let error = parse_unambiguous_stored_json(&text, "synthetic.json").unwrap_err();
            assert_eq!(error.to_string(), "synthetic.json is not valid JSON");
        }
        for repeated in [
            r#"{"synthetic":1,"synthetic":1}"#,
            r#"{"synthetic":1,"synthe\u0074ic":2}"#,
        ] {
            assert!(parse_stored_json(repeated, "synthetic.json").is_ok());
            let error = parse_unambiguous_stored_json(repeated, "synthetic.json").unwrap_err();
            assert_eq!(error.to_string(), "synthetic.json is not valid JSON");
        }
        let paired = r#"{"synthetic":"\ud83d\ude00"}"#;
        let parsed = parse_unambiguous_stored_json(paired, "synthetic.json").unwrap();
        assert_eq!(parsed["synthetic"], "\u{1f600}");
    }

    #[test]
    fn names_stored_json_that_fails_to_parse_without_echoing_it() {
        let error =
            parse_stored_json(r#"{"secret": SYNTHETIC_SENTINEL}"#, "synthetic.json").unwrap_err();
        assert_eq!(error.subject, "synthetic.json");
        assert_eq!(error.to_string(), "synthetic.json is not valid JSON");
        assert!(!format!("{error:?}").contains("SYNTHETIC_SENTINEL"));
    }
}
