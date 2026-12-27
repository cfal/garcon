use serde_json::json;

use super::*;

const CANARY: &str = "sk-synthetic-direct-canary-7d21";

#[test]
fn http_failures_publish_only_the_status_and_an_allowlisted_code() {
    for body in [
        json!({"error": {"message": format!("Incorrect API key provided: {CANARY}"), "type": "invalid_request_error", "code": "invalid_api_key"}}).to_string(),
        json!({"type": "error", "error": {"type": "authentication_error", "message": format!("x-api-key {CANARY} rejected")}}).to_string(),
        json!({"error": {"message": "denied", "code": CANARY, "type": CANARY}}).to_string(),
        format!("<html>Authorization: Bearer {CANARY}</html>"),
        format!("Bearer {}", &CANARY[..12]),
    ] {
        let message = http_failure_message("Synthetic", 401, &body);
        assert!(!message.contains(CANARY), "{message}");
        assert!(!message.contains(&CANARY[..12]), "{message}");
        assert!(message.starts_with("Synthetic API error 401"), "{message}");
    }
    assert_eq!(
        http_failure_message(
            "Synthetic",
            401,
            &json!({"error": {"type": "invalid_request_error", "code": "invalid_api_key"}})
                .to_string()
        ),
        "Synthetic API error 401 (invalid_api_key)"
    );
    assert_eq!(
        http_failure_message(
            "Synthetic",
            529,
            &json!({"error": {"type": "overloaded_error"}}).to_string()
        ),
        "Synthetic API error 529 (overloaded_error)"
    );
}

#[test]
fn reported_failures_drop_codes_outside_the_allowlist() {
    assert_eq!(
        reported_failure_message("Synthetic", "stream error", Some(CANARY)),
        "Synthetic stream error"
    );
    assert_eq!(
        reported_failure_message("Synthetic", "stream error", Some("rate_limit_exceeded")),
        "Synthetic stream error (rate_limit_exceeded)"
    );
    assert_eq!(
        provider_error_code(&json!({"code": CANARY, "type": "api_error"})),
        Some("api_error")
    );
}
