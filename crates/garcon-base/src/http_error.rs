//! Shared HTTP error status, body, and redaction policy.

use bytes::Bytes;
use garcon_contract::http_error::HttpErrorResponse;
use garcon_interface::errors::{
    AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
};
use http::{HeaderValue, Response, StatusCode, header};

use crate::domain_error::{as_domain_error, transcript_unavailable_message};
use crate::errors::{ErrorInput, js_string};
use crate::executor_disconnect::as_agent_call_error;
use crate::log::{Logger, ScopedLogger, create_logger};

pub const DEFAULT_VALIDATION_ERROR_CODE: &str = "VALIDATION_FAILED";
pub const DEFAULT_INTERNAL_ERROR_CODE: &str = "INTERNAL_ERROR";
const DEFAULT_INTERNAL_ERROR_MESSAGE: &str = "Internal server error";

thread_local! {
    static LOGGER: ScopedLogger = create_logger("http:error");
}

pub fn default_error_code_for_status(status: StatusCode) -> &'static str {
    if default_retryable_for_status(status) {
        DEFAULT_INTERNAL_ERROR_CODE
    } else {
        DEFAULT_VALIDATION_ERROR_CODE
    }
}

pub fn default_retryable_for_status(status: StatusCode) -> bool {
    status.as_u16() >= 500
}

/// Converts a status held as a number by an error type. A value outside
/// 400..=599 is not an error status, so it answers 500.
pub fn status_code(status: u16) -> StatusCode {
    StatusCode::from_u16(status)
        .ok()
        .filter(|status| status.is_client_error() || status.is_server_error())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

pub fn json_error(
    error: impl Into<String>,
    status: StatusCode,
    error_code: Option<&str>,
    retryable: Option<bool>,
    details: Option<String>,
) -> Response<Bytes> {
    let payload = HttpErrorResponse::new(
        error,
        error_code.unwrap_or_else(|| default_error_code_for_status(status)),
        retryable.unwrap_or_else(|| default_retryable_for_status(status)),
        details,
    );
    // INFALLIBLE: the envelope holds only strings and booleans.
    let body = serde_json::to_vec(&payload).expect("serialize the HTTP error envelope");
    let mut response = Response::new(Bytes::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    response
}

pub fn json_error_from_unknown(
    error: ErrorInput<'_>,
    status: Option<StatusCode>,
    error_code: Option<&str>,
    retryable: Option<bool>,
) -> Response<Bytes> {
    if let Some(error) = error.as_error() {
        if let Some(error) = as_agent_call_error(error) {
            let (status, retryable) = match (error.outcome, error.code) {
                (AgentDeliveryOutcome::NotDispatched, AgentIntegrationErrorCode::EXECUTOR_BUSY) => {
                    (StatusCode::TOO_MANY_REQUESTS, true)
                }
                (_, AgentIntegrationErrorCode::OPERATION_UNSUPPORTED) => {
                    (StatusCode::NOT_IMPLEMENTED, false)
                }
                _ => (StatusCode::SERVICE_UNAVAILABLE, false),
            };
            return json_error(
                &error.message,
                status,
                Some(error.code.as_str()),
                Some(retryable),
                None,
            );
        }
        if let Some(error) = error.downcast_ref::<AgentIntegrationError>() {
            let policy = match error.code {
                AgentIntegrationErrorCode::BINARY_NOT_FOUND => Some((
                    StatusCode::SERVICE_UNAVAILABLE,
                    false,
                    error.message.as_str(),
                )),
                AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE => Some((
                    StatusCode::SERVICE_UNAVAILABLE,
                    error.retryable,
                    transcript_unavailable_message(error.retryable),
                )),
                AgentIntegrationErrorCode::INVALID_SETTINGS
                | AgentIntegrationErrorCode::INVALID_ENDPOINT
                | AgentIntegrationErrorCode::OPERATION_UNSUPPORTED => Some((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    false,
                    error.message.as_str(),
                )),
                _ => None,
            };
            if let Some((status, retryable, message)) = policy {
                return json_error(
                    message,
                    status,
                    Some(error.code.as_str()),
                    Some(retryable),
                    None,
                );
            }
        }
        if let Some(error) = as_domain_error(error) {
            return json_error(
                &error.message,
                status_code(error.status),
                Some(error.code.as_str()),
                Some(error.retryable),
                None,
            );
        }
    }
    let status = status.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let message = if status.as_u16() >= 500 {
        LOGGER.with(|logger| logger.error(&format!("Unhandled route error: {}", js_string(error))));
        DEFAULT_INTERNAL_ERROR_MESSAGE.into()
    } else {
        js_string(error)
    };
    json_error(message, status, error_code, retryable, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain_error::DomainError;
    use garcon_contract::error_codes::ErrorCode;
    use garcon_js::json::from_slice;
    use serde_json::{Value, json};

    #[test]
    fn archived_history_unavailable_keeps_its_domain_status_after_erasure() {
        let error: Box<dyn std::error::Error> = DomainError::new_carry_over_history_unavailable()
            .with_cause(std::io::Error::other("synthetic corrupt page").into())
            .into();
        let domain = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(domain.kind.name(), "CarryOverHistoryUnavailableError");
        assert_eq!(domain.code, ErrorCode::CARRYOVER_HISTORY_UNAVAILABLE);
        assert!(error.source().is_some());
        let response = json_error_from_unknown(ErrorInput::Error(error.as_ref()), None, None, None);
        assert_eq!(response.status(), 422);
        assert_eq!(
            from_slice::<Value>(response.body()).unwrap(),
            json!({
                "success": false,
                "error": "Archived chat history is unavailable.",
                "errorCode": "CARRYOVER_HISTORY_UNAVAILABLE",
                "retryable": false,
            })
        );
    }

    #[test]
    fn emits_the_shared_http_error_envelope() {
        let response = json_error(
            "Rate limited",
            StatusCode::TOO_MANY_REQUESTS,
            Some("RATE_LIMITED"),
            Some(true),
            Some("Retry after the current window.".into()),
        );
        assert_eq!(response.status(), 429);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/json;charset=utf-8"
        );
        assert_eq!(
            from_slice::<Value>(response.body()).unwrap(),
            json!({
                "success":false, "error":"Rate limited", "errorCode":"RATE_LIMITED", "retryable":true,
                "details":"Retry after the current window.",
            })
        );
    }

    #[test]
    fn reports_rejected_s_input_as_non_retryable_validation_rather_than_a_server_error() {
        for code in [
            AgentIntegrationErrorCode::INVALID_SETTINGS,
            AgentIntegrationErrorCode::INVALID_ENDPOINT,
            AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
        ] {
            let error = AgentIntegrationError::new(code, "Invalid submitted source", false, None);
            let response = json_error_from_unknown(ErrorInput::Error(&error), None, None, None);
            assert_eq!(response.status(), 422);
            assert_eq!(
                from_slice::<Value>(response.body()).unwrap(),
                json!({
                    "success":false, "error":"Invalid submitted source", "errorCode":code.as_str(), "retryable":false,
                })
            );
        }
    }

    #[test]
    fn does_not_expose_unexpected_500_error_details() {
        let untyped = std::io::Error::other("/private/fixture failed");
        let response = json_error_from_unknown(ErrorInput::Error(&untyped), None, None, None);
        assert_eq!(response.status(), 500);
        let body = from_slice::<Value>(response.body()).unwrap();
        assert_eq!(body["error"], "Internal server error");
        assert_eq!(body["errorCode"], "INTERNAL_ERROR");
    }

    #[test]
    fn keeps_explicit_non_500_validation_messages() {
        let error = std::io::Error::other("name is required");
        let response = json_error_from_unknown(
            ErrorInput::Error(&error),
            Some(StatusCode::BAD_REQUEST),
            None,
            None,
        );
        assert_eq!(response.status(), 400);
        let body = from_slice::<Value>(response.body()).unwrap();
        assert_eq!(body["error"], "name is required");
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    }

    #[test]
    fn answers_500_for_a_domain_status_outside_the_error_range() {
        for status in [400, 409, 499, 503, 599] {
            assert_eq!(status_code(status).as_u16(), status);
        }
        for status in [0, 99, 100, 101, 200, 204, 304, 399, 600, 999, 1000] {
            assert_eq!(status_code(status), StatusCode::INTERNAL_SERVER_ERROR);
        }
        let domain = DomainError::new(ErrorCode::INTERNAL_ERROR, "Operation failed.", 204, false);
        let response = json_error_from_unknown(ErrorInput::Error(&domain), None, None, None);
        assert_eq!(response.status(), 500);
        assert_eq!(
            from_slice::<Value>(response.body()).unwrap(),
            json!({
                "success":false, "error":"Operation failed.", "errorCode":"INTERNAL_ERROR", "retryable":false,
            })
        );
    }

    #[test]
    fn preserves_explicit_domain_policy_without_exposing_its_cause() {
        let domain = DomainError::new(ErrorCode::INTERNAL_ERROR, "Operation failed.", 500, false)
            .with_cause(std::io::Error::other("/secret/internal failure").into());
        let response = json_error_from_unknown(ErrorInput::Error(&domain), None, None, None);
        assert_eq!(response.status(), 500);
        assert_eq!(
            from_slice::<Value>(response.body()).unwrap(),
            json!({
                "success":false, "error":"Operation failed.", "errorCode":"INTERNAL_ERROR", "retryable":false,
            })
        );
    }
}
