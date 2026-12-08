//! Bounds the reason an executor link records when it closes on a failure.

use std::error::Error;

use garcon_js::utf16;

const MAX_REASON_LENGTH: usize = 200;

pub const MALFORMED_DATA: &str = "Malformed data";

pub enum Failure<'a> {
    Error(&'a (dyn Error + 'static)),
    Text(&'a str),
}

pub fn failure_reason(error: Failure<'_>) -> String {
    let reason = match error {
        Failure::Error(error) if is_parse_error(error) => MALFORMED_DATA.to_owned(),
        Failure::Error(error) => error.to_string(),
        Failure::Text(text) => text.to_owned(),
    };
    if utf16::len(&reason) > MAX_REASON_LENGTH {
        format!("{}...", utf16::truncate(&reason, MAX_REASON_LENGTH))
    } else {
        reason
    }
}

pub fn is_parse_error(error: &(dyn Error + 'static)) -> bool {
    error
        .downcast_ref::<serde_json::Error>()
        .is_some_and(|error| error.is_syntax() || error.is_eof())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_a_parse_error_whose_message_can_echo_its_payload() {
        let error = garcon_js::json::parse(r#"{"synthetic": SYNTHETIC_SENTINEL}"#).unwrap_err();
        assert_eq!(failure_reason(Failure::Error(&error)), MALFORMED_DATA);
    }
}
