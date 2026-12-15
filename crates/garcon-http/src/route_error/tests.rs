use bytes::Bytes;
use garcon_contract::ticket_validation::ticket_string;
use garcon_interface::{
    domain_error::is_domain_error,
    errors::{AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode},
    ticket_error::validate_ticket_input,
};
use garcon_js::{Number, json::from_slice};
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionErrorCode;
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
fn a_public_refusal_answers_with_its_status_code_message_and_retryability() {
    use garcon_contract::public_refusal::PublicRefusal;

    let refusals = [
        (
            PublicRefusal {
                status: 409,
                code: "SYNTHETIC_CONFLICT",
                message: "Synthetic conflict",
                retryable: true,
            },
            StatusCode::CONFLICT,
            r#"{"success":false,"error":"Synthetic conflict","errorCode":"SYNTHETIC_CONFLICT","retryable":true}"#,
        ),
        (
            PublicRefusal {
                status: 200,
                code: "SYNTHETIC_SUCCESS_STATUS",
                message: "Synthetic refusal with a success status",
                retryable: false,
            },
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"success":false,"error":"Synthetic refusal with a success status","errorCode":"SYNTHETIC_SUCCESS_STATUS","retryable":false}"#,
        ),
    ];
    for (refusal, status, expected) in refusals {
        let reply = RouteError::refusal(refusal).into_response().unwrap();
        assert_eq!(reply.status(), status, "{}", refusal.code);
        assert_eq!(reply.headers().len(), 1, "{:?}", reply.headers());
        assert_eq!(
            reply.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{}",
            refusal.code
        );
        assert_eq!(
            std::str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
            expected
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

const SHUTTING_DOWN_REPLY: &str = r#"{"success":false,"error":"The server is shutting down","errorCode":"SERVER_SHUTTING_DOWN","retryable":true}"#;
const CONTROLLER_CHANGED_REPLY: &str = r#"{"success":false,"error":"Garcon restarted; start a new CLI invocation","errorCode":"CLI_CONTROLLER_CHANGED","retryable":false}"#;
const TARGET_CHANGED_REPLY: &str = r#"{"success":false,"error":"CLI target changed after dispatch; inspect the result before retrying","errorCode":"CLI_OUTCOME_UNKNOWN","retryable":false}"#;
const MALFORMED_JSON_REPLY: &str = r#"{"success":false,"error":"Malformed JSON","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const LONE_SURROGATE_REPLY: &str = r#"{"success":false,"error":"Request body is not well-formed Unicode.","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const INTERNAL_ERROR_REPLY: &str = r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#;
const INVALID_TOKEN_REPLY: &str = r#"{"success":false,"error":"Invalid token","errorCode":"AUTH_SESSION_INVALID","retryable":false}"#;
const ABSOLUTE_TARGET_REPLY: &str = r#"{"success":false,"error":"Invalid absolute request target","errorCode":"VALIDATION_FAILED","retryable":false}"#;

fn propagated(error: Box<dyn Error>) -> RouteResponse {
    RouteError::from(error).into_response().unwrap()
}

#[test]
fn named_fixed_replies_keep_their_bytes_status_and_headers() {
    let shutdown = DomainError::new(
        ErrorCode::SERVER_SHUTTING_DOWN,
        "The server is shutting down",
        503,
        true,
    );
    let replies = [
        (
            "shutting down",
            shutting_down(),
            StatusCode::SERVICE_UNAVAILABLE,
            SHUTTING_DOWN_REPLY,
        ),
        (
            "propagated shutdown",
            propagated(Box::new(shutdown)),
            StatusCode::SERVICE_UNAVAILABLE,
            SHUTTING_DOWN_REPLY,
        ),
        (
            "controller changed",
            cli_controller_changed(),
            StatusCode::CONFLICT,
            CONTROLLER_CHANGED_REPLY,
        ),
        (
            "target changed after dispatch",
            cli_target_changed(),
            StatusCode::CONFLICT,
            TARGET_CHANGED_REPLY,
        ),
        (
            "malformed JSON",
            malformed_json_response(MalformedJsonError::Syntax),
            StatusCode::BAD_REQUEST,
            MALFORMED_JSON_REPLY,
        ),
        (
            "propagated malformed JSON",
            propagated(Box::new(MalformedJsonError::Syntax)),
            StatusCode::BAD_REQUEST,
            MALFORMED_JSON_REPLY,
        ),
        (
            "lone surrogate",
            malformed_json_response(MalformedJsonError::LoneSurrogate),
            StatusCode::BAD_REQUEST,
            LONE_SURROGATE_REPLY,
        ),
        (
            "propagated lone surrogate",
            propagated(Box::new(MalformedJsonError::LoneSurrogate)),
            StatusCode::BAD_REQUEST,
            LONE_SURROGATE_REPLY,
        ),
        (
            "malformed JSON body read",
            body_read_refusal(&MalformedJsonError::Syntax).unwrap(),
            StatusCode::BAD_REQUEST,
            MALFORMED_JSON_REPLY,
        ),
        (
            "lone surrogate body read",
            body_read_refusal(&MalformedJsonError::LoneSurrogate).unwrap(),
            StatusCode::BAD_REQUEST,
            LONE_SURROGATE_REPLY,
        ),
        (
            "internal server error",
            internal_server_error(),
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "logged failure",
            RouteError::reported(Box::new(LoggedRouteFailure))
                .into_response()
                .unwrap(),
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "invalid token",
            invalid_token(),
            StatusCode::UNAUTHORIZED,
            INVALID_TOKEN_REPLY,
        ),
        (
            "absolute target",
            invalid_absolute_target(),
            StatusCode::BAD_REQUEST,
            ABSOLUTE_TARGET_REPLY,
        ),
    ];
    for (name, reply, status, expected) in replies {
        assert_eq!(reply.status(), status, "{name}");
        assert_eq!(reply.headers().len(), 1, "{name}: {:?}", reply.headers());
        assert_eq!(
            reply.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{name}"
        );
        assert_eq!(
            std::str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn only_a_malformed_body_is_a_body_read_refusal() {
    let others: [Box<dyn Error>; 3] = [
        Box::new(DomainError::new(
            ErrorCode::SERVER_SHUTTING_DOWN,
            "The server is shutting down",
            503,
            true,
        )),
        Box::new(LoggedRouteFailure),
        "synthetic unexpected failure".into(),
    ];
    for error in others {
        assert!(body_read_refusal(error.as_ref()).is_none(), "{error}");
    }
}

#[test]
fn only_an_unexpected_failure_is_reported_as_unhandled() {
    use garcon_base::log::create_logger;

    use crate::{http_route::unhandled_route_error, listener::panic_child};

    const TEST: &str = "route_error::tests::only_an_unexpected_failure_is_reported_as_unhandled";

    if let Some(stderr) = panic_child::stderr_of(TEST) {
        assert_eq!(
            stderr.matches("Unhandled route error").count(),
            1,
            "{stderr}"
        );
        assert!(
            stderr.contains("Unhandled route error: synthetic unexpected failure"),
            "{stderr}"
        );
        return;
    }
    let named = [
        shutting_down(),
        cli_controller_changed(),
        malformed_json_response(MalformedJsonError::Syntax),
        malformed_json_response(MalformedJsonError::LoneSurrogate),
        internal_server_error(),
        invalid_token(),
        invalid_absolute_target(),
        propagated(Box::new(MalformedJsonError::Syntax)),
    ];
    assert!(
        named
            .iter()
            .all(|reply| reply.status().is_client_error() || reply.status().is_server_error())
    );
    let logger = create_logger("lib:http-route");
    let unexpected: Box<dyn Error> = "synthetic unexpected failure".into();
    for reply in [
        unhandled_route_error(&logger, &LoggedRouteFailure),
        unhandled_route_error(&logger, unexpected.as_ref()),
    ] {
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            std::str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
            INTERNAL_ERROR_REPLY
        );
    }
}

#[tokio::test]
async fn propagated_errors_answer_only_for_shutdown_malformed_and_invalid_bodies() {
    let request = || {
        Request::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(RequestBody::new(
                http_body_util::Full::new(Bytes::from_static(b"{}")),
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

#[test]
fn a_fenced_ledger_answers_the_sanitized_internal_error_and_is_reported_once() {
    use garcon_ledger::errors::LedgerError;

    use crate::listener::panic_child;

    const TEST: &str = "route_error::tests::a_fenced_ledger_answers_the_sanitized_internal_error_and_is_reported_once";
    const CHAT: &str = "synthetic-fenced-chat";
    const CAUSE: &str = "SYNTHETIC_PRIVATE_CAUSE";

    let fenced = || LedgerError::Fenced {
        chat_id: CHAT.into(),
        cause: CAUSE.into(),
    };
    let shared: Rc<Box<dyn Error>> = Rc::new(Box::new(fenced()));
    let replies = [
        RouteError::reported(Box::new(fenced())).into_response(),
        RouteError::reported_shared(shared).into_response(),
    ];
    for reply in replies {
        let reply = reply.unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(reply.headers().len(), 1, "{:?}", reply.headers());
        assert_eq!(
            reply.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8"
        );
        let body = std::str::from_utf8(reply.body().as_deref().unwrap()).unwrap();
        assert_eq!(body, INTERNAL_ERROR_REPLY);
        assert!(!body.contains(CHAT) && !body.contains(CAUSE), "{body}");
    }
    if let Some(stderr) = panic_child::stderr_of(TEST) {
        let logged = stderr.matches("[http:error] Unhandled route error").count();
        assert_eq!(logged, 2, "{stderr}");
        assert!(
            stderr.contains("Transcript ledger is fenced for chat synthetic-fenced-chat"),
            "{stderr}"
        );
    }
}

#[test]
fn a_model_selection_refusal_answers_one_reply_on_every_reported_and_propagated_path() {
    const REFUSAL: &str = r#"{"success":false,"error":"Model is not exposed by endpoint synthetic_endpoint: synthetic-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#;
    let refusal = || -> Box<dyn Error> {
        Box::new(ModelSelectionError::new(
            "Model is not exposed by endpoint synthetic_endpoint: synthetic-model",
            ModelSelectionErrorCode::ModelNotFound,
        ))
    };
    for (path, error) in [
        ("reported", RouteError::reported(refusal())),
        (
            "reported with a status",
            RouteError::reported_with_status(refusal(), StatusCode::BAD_REQUEST),
        ),
        (
            "reported shared",
            RouteError::reported_shared(Rc::new(refusal())),
        ),
        ("propagated", RouteError::from(refusal())),
    ] {
        let response = error.into_response().unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path}"
        );
        assert_eq!(response.headers().len(), 1, "{path}");
        assert_eq!(
            response.headers()[CONTENT_TYPE],
            "application/json;charset=utf-8",
            "{path}"
        );
        assert_eq!(
            std::str::from_utf8(response.body().as_deref().unwrap()).unwrap(),
            REFUSAL,
            "{path}"
        );
    }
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

fn assert_bad_request_hint(shape: &str, make: impl Fn() -> Box<dyn Error>) {
    let direct = json_error_from_unknown(
        ErrorInput::Error(make().as_ref()),
        Some(StatusCode::BAD_REQUEST),
        None,
        None,
    );
    let reply = RouteError::bad_request_unless_corrupt_state(make())
        .into_response()
        .unwrap();
    assert_eq!(reply.status(), StatusCode::BAD_REQUEST, "{shape}");
    assert_eq!(reply.headers(), direct.headers(), "{shape}");
    let direct_body: &[u8] = direct.body();
    assert_eq!(reply.body().as_deref(), Some(direct_body), "{shape}");
}

#[tokio::test]
async fn a_corrupt_state_file_is_reported_where_other_failures_take_the_bad_request_hint() {
    use garcon_base::json_file_store::{JsonFileStore, ReadJsonStateError};

    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("state.json");
    tokio::fs::write(&file, "{broken").await.unwrap();
    let store = JsonFileStore::default();
    let read_corrupt = store
        .read_json_state_file(&file, || (), |_| Ok(()))
        .await
        .unwrap_err();
    let ReadJsonStateError::Corrupt(bare_corrupt) = store
        .read_json_state_file(&file, || (), |_| Ok(()))
        .await
        .unwrap_err()
    else {
        panic!("a quarantined state file reads as corrupt");
    };
    let corrupt: [(&str, Box<dyn std::error::Error>); 2] = [
        ("read corrupt", Box::new(read_corrupt)),
        ("bare corrupt", Box::new(bare_corrupt)),
    ];
    for (shape, error) in corrupt {
        let reply = RouteError::bad_request_unless_corrupt_state(error)
            .into_response()
            .unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR, "{shape}");
        assert_eq!(reply.headers().len(), 1, "{shape}");
        assert_eq!(
            std::str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
            INTERNAL_ERROR_REPLY,
            "{shape}"
        );
    }
    assert_bad_request_hint("read io", || {
        Box::new(ReadJsonStateError::Io(std::io::Error::other(
            "Synthetic read failure",
        )))
    });
    assert_bad_request_hint("plain", || "Synthetic store refusal".into());
    let plain = RouteError::reported(Box::new(LoggedRouteFailure))
        .into_response()
        .unwrap();
    let reply = RouteError::bad_request_unless_corrupt_state(Box::new(LoggedRouteFailure))
        .into_response()
        .unwrap();
    assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.headers(), plain.headers());
    assert_eq!(reply.body(), plain.body());
}

#[test]
fn the_refusal_status_and_the_error_status_fall_back_alike_for_every_status() {
    for status in 0..=u16::MAX {
        assert_eq!(
            garcon_base::http_error::status_code(status).as_u16(),
            garcon_contract::public_refusal::ErrorStatus::or_internal_server_error(status).as_u16(),
            "{status}"
        );
    }
}
