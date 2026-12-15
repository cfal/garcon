use serde::Serialize;

const DEFAULT_VALIDATION_ERROR_CODE: &str = "VALIDATION_FAILED";
const DEFAULT_INTERNAL_ERROR_CODE: &str = "INTERNAL_ERROR";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpErrorResponse {
    success: bool,
    pub error: String,
    pub error_code: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl HttpErrorResponse {
    pub fn new(
        error: impl Into<String>,
        error_code: impl Into<String>,
        retryable: bool,
        details: Option<String>,
    ) -> Self {
        Self {
            success: false,
            error: error.into(),
            error_code: error_code.into(),
            retryable,
            details,
        }
    }

    pub fn for_status(
        error: impl Into<String>,
        status: u16,
        error_code: Option<&str>,
        retryable: Option<bool>,
        details: Option<String>,
    ) -> Self {
        let server_error = status >= 500;
        let default_code = if server_error {
            DEFAULT_INTERNAL_ERROR_CODE
        } else {
            DEFAULT_VALIDATION_ERROR_CODE
        };
        Self::new(
            error,
            error_code.unwrap_or(default_code),
            retryable.unwrap_or(server_error),
            details,
        )
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("serialize the HTTP error envelope")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_the_error_envelope_in_wire_order() {
        let error = HttpErrorResponse::new("Invalid input", "VALIDATION_FAILED", false, None);
        assert_eq!(
            serde_json::to_string(&error).unwrap(),
            r#"{"success":false,"error":"Invalid input","errorCode":"VALIDATION_FAILED","retryable":false}"#
        );
        let error = HttpErrorResponse::new("Busy", "EXECUTOR_BUSY", true, Some("Try later".into()));
        assert_eq!(
            serde_json::to_string(&error).unwrap(),
            r#"{"success":false,"error":"Busy","errorCode":"EXECUTOR_BUSY","retryable":true,"details":"Try later"}"#
        );
    }

    #[test]
    fn defaults_the_code_and_retryability_from_the_status() {
        let cases = [
            (400, None, None, "VALIDATION_FAILED", false),
            (499, None, None, "VALIDATION_FAILED", false),
            (500, None, None, "INTERNAL_ERROR", true),
            (503, None, None, "INTERNAL_ERROR", true),
            (429, Some("RATE_LIMITED"), Some(true), "RATE_LIMITED", true),
            (
                503,
                Some("EXECUTOR_BUSY"),
                Some(false),
                "EXECUTOR_BUSY",
                false,
            ),
        ];
        for (status, code, retryable, expected_code, expected_retryable) in cases {
            let error = HttpErrorResponse::for_status("Failure", status, code, retryable, None);
            assert_eq!(
                error,
                HttpErrorResponse::new("Failure", expected_code, expected_retryable, None),
                "{status} {code:?} {retryable:?}"
            );
        }
        let error =
            HttpErrorResponse::for_status("Busy", 503, None, None, Some("Try later".into()));
        assert_eq!(
            error.to_json(),
            br#"{"success":false,"error":"Busy","errorCode":"INTERNAL_ERROR","retryable":true,"details":"Try later"}"#
        );
    }
}
