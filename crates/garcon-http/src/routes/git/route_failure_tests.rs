use garcon_contract::{
    error_codes::ErrorCode,
    git_error::{GIT_ERROR_STATUS, GitServiceError},
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
};
use http::StatusCode;
use serde_json::{Value, json};

use crate::http_route_types::RouteResponse;

use super::*;

fn body(response: &RouteResponse) -> Value {
    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
}

#[test]
fn git_errors_answer_with_the_status_and_code_of_their_row() {
    for (code, status) in GIT_ERROR_STATUS {
        let error = GitServiceError::new(*code, "Synthetic failure");
        let response = route_failure(Box::new(error)).into_response().unwrap();
        assert_eq!(response.status().as_u16(), *status, "{code}");
        assert_eq!(response.headers().len(), 1, "{code}");
        assert_eq!(
            response.headers()[http::header::CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{code}"
        );
        assert_eq!(
            std::str::from_utf8(response.body().as_deref().unwrap()).unwrap(),
            format!(
                r#"{{"success":false,"error":"Synthetic failure","errorCode":"{}","retryable":false}}"#,
                code.as_str()
            ),
            "{code}"
        );
    }
}

#[test]
fn git_routes_report_domain_and_agent_call_errors_and_hide_anything_else() {
    let domain = DomainError::new(ErrorCode::VALIDATION_FAILED, "Invalid branch", 400, false);
    let response = route_failure(Box::new(domain)).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Invalid branch",
            "errorCode": "VALIDATION_FAILED",
            "retryable": false,
        })
    );
    let agent_call = AgentCallError::with_code(
        AgentDeliveryOutcome::NotDispatched,
        "Executor busy",
        AgentIntegrationErrorCode::EXECUTOR_BUSY,
    );
    let response = route_failure(Box::new(agent_call)).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Executor busy",
            "errorCode": "EXECUTOR_BUSY",
            "retryable": true,
        })
    );
    let response = route_failure("disk on fire".into())
        .into_response()
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": false,
        })
    );
}
