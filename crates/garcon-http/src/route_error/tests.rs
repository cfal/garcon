use bytes::Bytes;
use http::{Request, StatusCode, header::CONTENT_TYPE};
use serde_json::{Value, json};

use super::*;
use crate::{
    http_route_types::{LoggedRouteFailure, RouteResponse},
    json_route::read_json_request,
    listener::RequestBody,
};

fn body(response: &RouteResponse) -> Value {
    garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap()
}

#[test]
fn envelopes_answer_with_the_status_code_message_and_retryability_they_were_given() {
    for (status, code, message, retryable) in [
        (
            StatusCode::BAD_REQUEST,
            Cow::Borrowed("SYNTHETIC_REFUSAL"),
            "Refused",
            false,
        ),
        (
            StatusCode::CONFLICT,
            Cow::Owned(String::from("SYNTHETIC_CONFLICT")),
            "Conflicted",
            true,
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Cow::Borrowed("SYNTHETIC_UNCONFIRMED"),
            "Unconfirmed",
            false,
        ),
    ] {
        let response = RouteError::envelope(status, code.clone(), message, retryable)
            .into_response()
            .unwrap();
        assert_eq!(response.status(), status, "{code}");
        assert_eq!(
            response.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{code}"
        );
        assert_eq!(
            body(&response),
            json!({
                "success": false,
                "error": message,
                "errorCode": code,
                "retryable": retryable,
            }),
            "{code}"
        );
    }
}

#[test]
fn envelopes_default_retryability_from_their_status() {
    for (status, retryable) in [
        (StatusCode::BAD_REQUEST, false),
        (StatusCode::NOT_FOUND, false),
        (StatusCode::CONFLICT, false),
        (StatusCode::INTERNAL_SERVER_ERROR, true),
        (StatusCode::SERVICE_UNAVAILABLE, true),
    ] {
        let response = RouteError::envelope_defaulting_retryable(
            status,
            "SYNTHETIC_CODE",
            "Synthetic failure",
        )
        .into_response()
        .unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(
            body(&response),
            json!({
                "success": false,
                "error": "Synthetic failure",
                "errorCode": "SYNTHETIC_CODE",
                "retryable": retryable,
            })
        );
    }
}

#[test]
fn reported_errors_answer_through_the_unknown_error_policy() {
    let domain = DomainError::new(ErrorCode::VALIDATION_FAILED, "Invalid branch", 400, false);
    let response = RouteError::reported(Box::new(domain))
        .into_response()
        .unwrap();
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
    let error = std::fs::read("/nonexistent-garcon-reported-route-fixture").unwrap_err();
    let response = RouteError::reported(Box::new(error))
        .into_response()
        .unwrap();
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
    let sentinel: Box<dyn Error> = Box::new(LoggedRouteFailure);
    let logged = RouteError::from(sentinel).into_response().unwrap_err();
    assert!(logged.is::<LoggedRouteFailure>());
}
