use garcon_js::json;
use serde_json::Value;

const PUBLISHED_ERROR_CODES: &[&str] = &[
    "api_error",
    "authentication_error",
    "billing_error",
    "content_filter",
    "context_length_exceeded",
    "insufficient_quota",
    "invalid_api_key",
    "invalid_request_error",
    "max_output_tokens",
    "model_not_found",
    "not_found_error",
    "overloaded_error",
    "permission_error",
    "previous_response_not_found",
    "rate_limit_error",
    "rate_limit_exceeded",
    "request_too_large",
    "server_error",
    "timeout_error",
    "unsupported_parameter",
];

pub(crate) fn published_error_code(code: Option<&str>) -> Option<&'static str> {
    let code = code?;
    PUBLISHED_ERROR_CODES
        .iter()
        .copied()
        .find(|known| *known == code)
}

pub(crate) fn provider_error_code(error: &Value) -> Option<&'static str> {
    published_error_code(error["code"].as_str())
        .or_else(|| published_error_code(error["type"].as_str()))
}

pub(crate) fn with_published_code(message: String, code: Option<&str>) -> String {
    match published_error_code(code) {
        Some(code) => format!("{message} ({code})"),
        None => message,
    }
}

pub(crate) fn http_failure_message(label: &str, status: u16, body: &str) -> String {
    let parsed = json::parse(body).ok();
    let code = parsed
        .as_ref()
        .and_then(|value| provider_error_code(&value["error"]));
    with_published_code(format!("{label} API error {status}"), code)
}

pub(crate) fn reported_failure_message(label: &str, kind: &str, code: Option<&str>) -> String {
    with_published_code(format!("{label} {kind}"), code)
}

#[cfg(test)]
mod tests;
