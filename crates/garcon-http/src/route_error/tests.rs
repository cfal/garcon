use bytes::Bytes;
use garcon_contract::git_error::GIT_ERROR_STATUS;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use garcon_stores::chat_canvas::store::CanvasError;
use http::{Request, header::CONTENT_TYPE};
use serde_json::{Value, json};

use super::*;
use crate::{
    http_route_types::RouteResponse, json_route::read_json_request, listener::RequestBody,
};

fn body(response: &RouteResponse) -> Value {
    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
}

#[test]
fn git_errors_answer_with_the_status_and_code_of_their_row() {
    for (code, status) in GIT_ERROR_STATUS {
        let error = GitServiceError::new(*code, "Synthetic failure");
        let response = RouteError::git(Box::new(error)).into_response().unwrap();
        assert_eq!(response.status().as_u16(), *status, "{code}");
        assert_eq!(
            body(&response),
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

#[test]
fn git_routes_report_domain_and_agent_call_errors_and_hide_anything_else() {
    let domain = DomainError::new(ErrorCode::VALIDATION_FAILED, "Invalid branch", 400, false);
    let response = RouteError::git(Box::new(domain)).into_response().unwrap();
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
    let response = RouteError::git(Box::new(agent_call))
        .into_response()
        .unwrap();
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
    let response = RouteError::git("disk on fire".into())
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

#[test]
fn canvas_errors_keep_their_envelopes_in_typed_and_erased_form() {
    for (status, code, message, retryable) in [
        (
            StatusCode::NOT_FOUND,
            "CANVAS_NOT_FOUND",
            "Canvas not found",
            false,
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "CANVAS_CORRUPT",
            "Canvas data could not be read. Restore it from a backup.",
            true,
        ),
    ] {
        let canvas = || CanvasError::new(code, message, status.as_u16());
        for error in [canvas().into(), StoreError::Erased(Box::new(canvas()))] {
            let response = RouteError::canvas(error).into_response().unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(
                body(&response),
                json!({"success": false, "error": message, "errorCode": code, "retryable": retryable})
            );
        }
    }
}

#[test]
fn canvas_routes_use_the_reported_policy_for_other_errors() {
    let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let response = RouteError::canvas(error.into()).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body(&response),
        json!({
            "success": false,
            "error": "Internal server error",
            "errorCode": "INTERNAL_ERROR",
            "retryable": true,
        })
    );
}

#[tokio::test]
async fn propagated_errors_answer_only_for_shutdown_malformed_and_invalid_bodies() {
    let request = || {
        Request::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::buffered(
                Bytes::from_static(b"{}"),
                Default::default(),
            ))
            .unwrap()
    };
    let invalid = read_json_request::<u64>(request(), "TEST_INVALID")
        .await
        .unwrap_err();
    let unsupported_shape = read_json_request::<Value>(request(), "TEST_INVALID")
        .await
        .unwrap_err();
    let shutdown = DomainError::new(
        ErrorCode::SERVER_SHUTTING_DOWN,
        "The server is shutting down",
        503,
        true,
    );
    let answered: [(Box<dyn Error>, StatusCode, Value); 4] = [
        (
            Box::new(shutdown),
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "success": false,
                "error": "The server is shutting down",
                "errorCode": "SERVER_SHUTTING_DOWN",
                "retryable": true,
            }),
        ),
        (
            Box::new(MalformedJsonError::Syntax),
            StatusCode::BAD_REQUEST,
            json!({
                "success": false,
                "error": "Malformed JSON",
                "errorCode": "VALIDATION_FAILED",
                "retryable": false,
            }),
        ),
        (
            invalid,
            StatusCode::BAD_REQUEST,
            json!({
                "success": false,
                "error": "Invalid request body: invalid type: object, expected u64",
                "errorCode": "TEST_INVALID",
                "retryable": false,
            }),
        ),
        (
            unsupported_shape,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "success": false,
                "error": "Internal server error",
                "errorCode": "INTERNAL_ERROR",
                "retryable": true,
            }),
        ),
    ];
    for (error, status, expected_body) in answered {
        let response = RouteError::from(error).into_response().unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(body(&response), expected_body);
    }
    let unanswered: Vec<Box<dyn Error>> = vec![
        Box::new(DomainError::new(
            ErrorCode::VALIDATION_FAILED,
            "Invalid branch",
            400,
            false,
        )),
        "disk on fire".into(),
    ];
    for error in unanswered {
        let message = error.to_string();
        let returned = RouteError::from(error).into_response().unwrap_err();
        assert_eq!(returned.to_string(), message);
    }
}
