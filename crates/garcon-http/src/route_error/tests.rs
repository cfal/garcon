use bytes::Bytes;
use garcon_interface::errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode};
use garcon_js::Number;
use http::{Request, StatusCode, header::CONTENT_TYPE};
use serde::Serialize;
use serde_json::{Value, json};

use super::*;
use crate::{
    http_route_types::{LoggedRouteFailure, RouteResponse},
    json_route::{json_response, read_json_request},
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
fn extra_fields_follow_the_envelope_fields_in_the_order_they_are_added() {
    let catalog = json!({"revision": 3, "boards": []});
    let tags = ["review".to_owned(), "release".to_owned()];
    let envelope = Envelope::new(
        StatusCode::CONFLICT,
        "SYNTHETIC_CONFLICT",
        "Conflicted",
        false,
    )
    .with_field("catalog", Some(&catalog))
    .unwrap()
    .with_field("currentTags", Some(&tags[..]))
    .unwrap()
    .with_field("recoveryRequired", None::<&bool>)
    .unwrap();
    let response = RouteError::from(envelope).into_response().unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "application/json;charset=utf-8"
    );
    assert_eq!(
        response.body().as_deref(),
        Some(br#"{"success":false,"error":"Conflicted","errorCode":"SYNTHETIC_CONFLICT","retryable":false,"catalog":{"revision":3,"boards":[]},"currentTags":["review","release"]}"#.as_slice())
    );
}

#[test]
fn an_extended_envelope_renders_the_bytes_of_the_typed_body_it_replaces() {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TypedBody {
        success: bool,
        error: String,
        error_code: &'static str,
        retryable: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        current_tags: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        recovery_required: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        measure: Option<Number>,
    }
    for (current_tags, recovery_required, measure) in [
        (
            Some(vec!["review".to_owned(), "release".to_owned()]),
            Some(true),
            Some(Number::from(1e21)),
        ),
        (None, None, None),
        (Some(Vec::new()), Some(false), Some(Number::from(1.5))),
    ] {
        let envelope = Envelope::new(
            StatusCode::CONFLICT,
            "CHAT_TAG_REVISION_CONFLICT",
            "Tags changed",
            true,
        )
        .with_field("currentTags", current_tags.as_deref())
        .unwrap()
        .with_field("recoveryRequired", recovery_required.as_ref())
        .unwrap()
        .with_field("measure", measure.as_ref())
        .unwrap();
        let typed = json_response(
            StatusCode::CONFLICT,
            &TypedBody {
                success: false,
                error: "Tags changed".to_owned(),
                error_code: "CHAT_TAG_REVISION_CONFLICT",
                retryable: true,
                current_tags,
                recovery_required,
                measure,
            },
        )
        .unwrap();
        let response = RouteError::from(envelope).into_response().unwrap();
        assert_eq!(response.status(), typed.status());
        assert_eq!(response.headers(), typed.headers());
        assert_eq!(response.body(), typed.body());
    }
}

#[test]
fn an_envelope_with_details_renders_the_bytes_of_the_json_error_it_replaces() {
    const REPLY: &str = r#"{"success":false,"error":"Synthetic refusal","errorCode":"SYNTHETIC_REFUSAL","retryable":false,"details":"synthetic cause"}"#;
    let direct = json_error(
        "Synthetic refusal",
        StatusCode::BAD_REQUEST,
        Some("SYNTHETIC_REFUSAL"),
        Some(false),
        Some("synthetic cause".into()),
    );
    let response = RouteError::envelope_with_details(
        StatusCode::BAD_REQUEST,
        "SYNTHETIC_REFUSAL",
        "Synthetic refusal",
        false,
        "synthetic cause",
    )
    .into_response()
    .unwrap();
    assert_eq!(response.status(), direct.status());
    assert_eq!(response.headers(), direct.headers());
    assert_eq!(std::str::from_utf8(direct.body()).unwrap(), REPLY);
    assert_eq!(
        std::str::from_utf8(response.body().as_deref().unwrap()).unwrap(),
        REPLY
    );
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

#[test]
fn a_shared_report_answers_as_the_unknown_error_policy_does_for_the_error_it_shares() {
    let shared: [Box<dyn Error>; 4] = [
        Box::new(AgentCallError::with_code(
            AgentDeliveryOutcome::NotDispatched,
            "Synthetic busy executor",
            AgentIntegrationErrorCode::EXECUTOR_BUSY,
        )),
        Box::new(AgentCallError::with_code(
            AgentDeliveryOutcome::Unknown,
            "Synthetic lost reply",
            AgentIntegrationErrorCode::OUTCOME_UNKNOWN,
        )),
        Box::new(DomainError::new(
            ErrorCode::EXECUTOR_UNAVAILABLE,
            "Synthetic executor offline",
            503,
            false,
        )),
        Box::new(LoggedRouteFailure),
    ];
    for error in shared {
        let error = Rc::new(error);
        let direct = unknown_error_response(error.as_ref().as_ref()).unwrap();
        let response = RouteError::reported_shared(error).into_response().unwrap();
        assert_eq!(response.status(), direct.status());
        assert_eq!(response.headers(), direct.headers());
        assert_eq!(response.body(), direct.body());
    }
}

#[test]
fn reported_errors_with_a_status_answer_as_the_unknown_error_policy_does_with_that_status() {
    const SECRET: &str = "secret-token-5b1e could not be read";
    type Case = (
        fn() -> Box<dyn Error>,
        StatusCode,
        StatusCode,
        Option<&'static [u8]>,
    );
    let cases: [Case; 5] = [
        (
            || std::io::Error::other(SECRET).into(),
            StatusCode::BAD_REQUEST,
            StatusCode::BAD_REQUEST,
            Some(
                br#"{"success":false,"error":"secret-token-5b1e could not be read","errorCode":"VALIDATION_FAILED","retryable":false}"#
                    .as_slice(),
            ),
        ),
        (
            || std::io::Error::other(SECRET).into(),
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::INTERNAL_SERVER_ERROR,
            Some(
                br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#
                    .as_slice(),
            ),
        ),
        (
            || {
                let root = tempfile::tempdir().unwrap();
                std::fs::read(root.path().join("missing")).unwrap_err().into()
            },
            StatusCode::BAD_REQUEST,
            StatusCode::BAD_REQUEST,
            None,
        ),
        (
            || {
                Box::new(DomainError::new(
                    ErrorCode::SESSION_NOT_FOUND,
                    "Session not found",
                    404,
                    false,
                ))
            },
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::NOT_FOUND,
            Some(
                br#"{"success":false,"error":"Session not found","errorCode":"SESSION_NOT_FOUND","retryable":false}"#
                    .as_slice(),
            ),
        ),
        (
            || {
                Box::new(AgentCallError::with_code(
                    AgentDeliveryOutcome::NotDispatched,
                    "Executor busy",
                    AgentIntegrationErrorCode::EXECUTOR_BUSY,
                ))
            },
            StatusCode::BAD_REQUEST,
            StatusCode::TOO_MANY_REQUESTS,
            Some(
                br#"{"success":false,"error":"Executor busy","errorCode":"EXECUTOR_BUSY","retryable":true}"#
                    .as_slice(),
            ),
        ),
    ];
    for (make, hint, status, expected) in cases {
        let actual = RouteError::reported_with_status(make(), hint)
            .into_response()
            .unwrap();
        let direct =
            json_error_from_unknown(ErrorInput::Error(make().as_ref()), Some(hint), None, None);
        assert_eq!(actual.status(), status);
        assert_eq!(direct.status(), status);
        assert_eq!(actual.headers(), direct.headers());
        assert_eq!(
            actual.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8"
        );
        let policy_body: &[u8] = direct.body();
        assert_eq!(actual.body().as_deref(), Some(policy_body));
        if let Some(expected) = expected {
            assert_eq!(actual.body().as_deref(), Some(expected));
        }
    }
}

#[test]
fn a_status_hint_never_changes_an_already_logged_failure() {
    use crate::listener::panic_child;

    const TEST: &str = "route_error::tests::a_status_hint_never_changes_an_already_logged_failure";

    if let Some(stderr) = panic_child::stderr_of(TEST) {
        let logged = stderr.matches("Unhandled route error").count();
        assert_eq!(logged, 0, "{stderr}");
        return;
    }
    let plain = RouteError::reported(Box::new(LoggedRouteFailure))
        .into_response()
        .unwrap();
    assert_eq!(plain.status(), StatusCode::INTERNAL_SERVER_ERROR);
    for hint in [StatusCode::BAD_REQUEST, StatusCode::INTERNAL_SERVER_ERROR] {
        let hinted = RouteError::reported_with_status(Box::new(LoggedRouteFailure), hint)
            .into_response()
            .unwrap();
        assert_eq!(hinted.status(), StatusCode::INTERNAL_SERVER_ERROR, "{hint}");
        assert_eq!(hinted.body(), plain.body(), "{hint}");
        assert_eq!(hinted.headers(), plain.headers(), "{hint}");
        assert_eq!(
            hinted.body().as_deref(),
            Some(br#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#.as_slice())
        );
        assert_eq!(
            hinted.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8"
        );
    }
}

#[test]
fn a_hint_of_500_hides_the_cause_and_logs_it_once_and_a_hint_of_400_shows_it_without_logging() {
    use crate::listener::panic_child;

    const TEST: &str = "route_error::tests::a_hint_of_500_hides_the_cause_and_logs_it_once_and_a_hint_of_400_shows_it_without_logging";

    if let Some(stderr) = panic_child::stderr_of(TEST) {
        let logged = stderr.matches("[http:error] Unhandled route error").count();
        assert_eq!(logged, 1, "{stderr}");
        assert!(stderr.contains("secret-token-5b1e"), "{stderr}");
        return;
    }
    let hidden = RouteError::reported_with_status(
        std::io::Error::other("secret-token-5b1e could not be read").into(),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .into_response()
    .unwrap();
    let shown = RouteError::reported_with_status(
        std::io::Error::other("name is required").into(),
        StatusCode::BAD_REQUEST,
    )
    .into_response()
    .unwrap();
    assert_eq!(body(&hidden)["error"], "Internal server error");
    assert_eq!(body(&shown)["error"], "name is required");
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
