use std::error::Error;

use garcon_base::{
    domain_error::as_domain_error,
    executor_disconnect::as_agent_call_error,
    http_error::{json_error, status_code},
};
use garcon_contract::git_error::GitServiceError;
use http::StatusCode;

use crate::{http_route_types::RouteResult, json_route::unknown_error_response};

pub(super) fn git_route_failure(error: &(dyn Error + 'static)) -> RouteResult {
    if let Some(error) = error.downcast_ref::<GitServiceError>() {
        Ok(json_error(
            &error.message,
            status_code(error.status),
            Some(error.code.as_str()),
            Some(false),
            None,
        )
        .map(Some))
    } else if as_agent_call_error(error).is_some() || as_domain_error(error).is_some() {
        unknown_error_response(error)
    } else {
        Ok(json_error(
            "Internal server error",
            StatusCode::INTERNAL_SERVER_ERROR,
            Some("INTERNAL_ERROR"),
            Some(false),
            None,
        )
        .map(Some))
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::git_error::{GIT_ERROR_STATUS, GitServiceError};
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn maps_each_git_service_error_to_the_status_and_code_of_its_row() {
        for (code, status) in GIT_ERROR_STATUS {
            let error = GitServiceError::new(*code, "Synthetic failure");
            let response = git_route_failure(&error).unwrap();
            assert_eq!(response.status().as_u16(), *status, "{code}");
            let body: Value =
                garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
            assert_eq!(
                body,
                json!({
                    "success": false,
                    "error": "Synthetic failure",
                    "errorCode": code.as_str(),
                    "retryable": false,
                }),
                "{code}"
            );
        }
    }
}
