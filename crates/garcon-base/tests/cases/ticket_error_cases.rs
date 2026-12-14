use garcon_base::{errors::ErrorInput, http_error::json_error_from_unknown};
use garcon_contract::ticket_validation::ticket_string;
use garcon_interface::{domain_error::is_domain_error, ticket_error::validate_ticket_input};
use serde_json::{Value, json};

#[test]
fn ticket_domain_errors_keep_their_status_and_code_at_the_http_boundary() {
    let error = validate_ticket_input(|| ticket_string(&Value::Null, "directory")).unwrap_err();
    assert!(is_domain_error(error.as_ref()));
    let response = json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None);
    assert_eq!(response.status(), 400);
    assert_eq!(
        garcon_js::json::from_slice::<Value>(response.body()).unwrap(),
        json!({
            "success": false,
            "error": "directory must be well-formed Unicode text.",
            "errorCode": "TICKET_VALIDATION_FAILED",
            "retryable": false,
        }),
    );
}
