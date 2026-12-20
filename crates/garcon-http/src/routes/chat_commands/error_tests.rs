use garcon_base::http_body::MalformedJsonError;
use garcon_contract::{
    chat_command_contracts::{CommandErrorCode, SteerDeliveryOutcome},
    error_codes::ErrorCode,
    project_resolution::ProjectUnavailableReason,
};
use garcon_execution::{
    command_project_path::StartProjectUnavailableError,
    command_validation_error::CommandValidationError,
    control_projection::ClientChatExecutionControlState,
    control_state::{empty_stored_chat_execution_control, to_client_chat_execution_control_state},
    permission_review::PermissionReviewRequired,
    queue_steer_error::QueueEntrySteerError,
    session_commands::CommandExecutionControlError,
    steering_errors::{SteerDeliveryError, SteerDeliveryFailureOutcome},
    types::{QueueEntryMutationCode, QueueEntryMutationError, QueuePauseChangedError},
};
use garcon_interface::{
    domain_error::DomainError,
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
};
use garcon_stores::api_providers::endpoint_resolver::{
    ModelSelectionError, ModelSelectionErrorCode,
};
use http::{StatusCode, header::CONTENT_TYPE};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    command_error, command_error_with_control, queue_error, settings::settings_error,
    start::start_failure,
};
use crate::{http_route_types::RouteResult, json_route::json_response};

type Case = (
    fn() -> Box<dyn std::error::Error>,
    StatusCode,
    &'static str,
    &'static str,
    bool,
);

fn assert_envelope(result: RouteResult, case: &Case) {
    let (_, status, code, message, retryable) = case;
    let response = result.unwrap();
    assert_eq!(response.status(), *status, "{code}");
    let body = garcon_js::json::from_slice::<Value>(response.body().as_deref().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({
            "success": false,
            "error": message,
            "errorCode": code,
            "retryable": retryable,
        }),
        "{code}"
    );
}

#[test]
fn browser_commands_return_only_the_typed_permission_review_on_conflict() {
    let source = json!({
        "agentId": "agent", "executorId": "local", "projectPath": "/project",
        "model": "model", "apiProviderId": null, "modelEndpointId": null,
        "modelProtocol": null, "providerRevision": null, "permissionMode": "default"
    });
    let mut target = source.clone();
    target["permissionMode"] = json!("manualBypass");
    for (operation, respond) in [
        ("run", command_error_with_control as fn(_) -> _),
        ("switch", command_error_with_control),
        ("queue", queue_error),
        ("settings", settings_error),
        ("project", command_error),
    ] {
        let review = json!({
            "confirmation": {
                "operation": operation, "chatId": "1783725900000001", "requestId": "request",
                "agentOwnershipEpoch": "epoch", "source": source, "target": target
            },
            "supportedModes": ["default", "manualBypass"]
        });
        let required = PermissionReviewRequired(serde_json::from_value(review.clone()).unwrap());
        let message = required.to_string();
        let response = respond(Box::new(required)).unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
        assert_eq!(
            body,
            json!({
                "success": false, "error": message, "errorCode": "PERMISSION_REVIEW_REQUIRED",
                "retryable": false, "permissionReview": review
            })
        );
    }
}

#[test]
fn stale_ownership_does_not_issue_a_replacement_review() {
    let case: Case = (
        || {
            Box::new(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Ownership changed",
                409,
                false,
            ))
        },
        StatusCode::CONFLICT,
        "STALE_CHAT_OWNERSHIP",
        "Ownership changed",
        false,
    );
    assert_envelope(command_error_with_control((case.0)()), &case);
}

#[test]
fn command_failures_keep_their_validation_and_agent_rows() {
    let cases: [Case; 6] = [
        (
            || {
                Box::new(CommandValidationError::new(
                    ErrorCode::SESSION_BUSY,
                    "Synthetic busy",
                    409,
                    true,
                ))
            },
            StatusCode::CONFLICT,
            "SESSION_BUSY",
            "Synthetic busy",
            true,
        ),
        (
            || {
                Box::new(StartProjectUnavailableError {
                    reason: ProjectUnavailableReason::NotFound,
                    validation: CommandValidationError::new(
                        ErrorCode::PROJECT_UNAVAILABLE,
                        "Synthetic unavailable",
                        409,
                        false,
                    ),
                })
            },
            StatusCode::CONFLICT,
            "PROJECT_UNAVAILABLE",
            "Synthetic unavailable",
            false,
        ),
        (
            || {
                Box::new(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    "Synthetic session busy",
                    true,
                    None,
                ))
            },
            StatusCode::CONFLICT,
            "SESSION_BUSY",
            "Synthetic session busy",
            true,
        ),
        (
            || {
                Box::new(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::UNAVAILABLE,
                    "Synthetic unavailable agent",
                    true,
                    None,
                ))
            },
            StatusCode::SERVICE_UNAVAILABLE,
            "UNAVAILABLE",
            "Synthetic unavailable agent",
            true,
        ),
        (
            || {
                Box::new(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::TIMEOUT,
                    "Synthetic timeout",
                    false,
                    None,
                ))
            },
            StatusCode::GATEWAY_TIMEOUT,
            "TIMEOUT",
            "Synthetic timeout",
            false,
        ),
        (
            || {
                Box::new(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::INVALID_SETTINGS,
                    "Synthetic invalid settings",
                    false,
                    None,
                ))
            },
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_SETTINGS",
            "Synthetic invalid settings",
            false,
        ),
    ];
    for case in &cases {
        assert_envelope(command_error((case.0)()), case);
    }
}

#[test]
fn settings_failures_keep_their_two_422_replies_and_fall_back_to_command_errors() {
    let cases: [Case; 4] = [
        (
            || {
                Box::new(ModelSelectionError::new(
                    "Synthetic selection failure",
                    ModelSelectionErrorCode::ModelNotFound,
                ))
            },
            StatusCode::UNPROCESSABLE_ENTITY,
            "MODEL_SELECTION_ERROR",
            "Synthetic selection failure",
            false,
        ),
        (
            || {
                Box::new(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::INVALID_SETTINGS,
                    "Synthetic invalid settings",
                    true,
                    None,
                ))
            },
            StatusCode::UNPROCESSABLE_ENTITY,
            "INVALID_SETTINGS",
            "Synthetic invalid settings",
            true,
        ),
        (
            || {
                Box::new(AgentCallError::with_code(
                    AgentDeliveryOutcome::NotDispatched,
                    "Synthetic executor invalid settings",
                    AgentIntegrationErrorCode::INVALID_SETTINGS,
                ))
            },
            StatusCode::SERVICE_UNAVAILABLE,
            "INVALID_SETTINGS",
            "Synthetic executor invalid settings",
            false,
        ),
        (
            || {
                Box::new(AgentIntegrationError::new(
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    "Synthetic busy",
                    false,
                    None,
                ))
            },
            StatusCode::CONFLICT,
            "SESSION_BUSY",
            "Synthetic busy",
            false,
        ),
    ];
    for case in &cases {
        assert_envelope(settings_error((case.0)()), case);
    }
}

#[test]
fn queue_failures_carry_the_queue_control_state_after_the_envelope() {
    let control = empty_stored_chat_execution_control("fixture-instance");
    let expected_control = to_client_chat_execution_control_state(&control);
    type QueueCase = (
        Box<dyn std::error::Error>,
        StatusCode,
        &'static str,
        &'static str,
    );
    let cases: [QueueCase; 2] = [
        (
            Box::new(QueueEntryMutationError::new(
                QueueEntryMutationCode::RevisionConflict,
                "Synthetic revision conflict",
                &control,
            )),
            StatusCode::CONFLICT,
            "QUEUE_ENTRY_REVISION_CONFLICT",
            "Synthetic revision conflict",
        ),
        (
            Box::new(QueuePauseChangedError::new(&control)),
            StatusCode::CONFLICT,
            "QUEUE_PAUSE_CHANGED",
            "The queue pause changed before it could be resumed",
        ),
    ];
    for (error, status, code, message) in cases {
        let response = queue_error(error).unwrap();
        assert_eq!(response.status(), status, "{code}");
        let body =
            garcon_js::json::from_slice::<Value>(response.body().as_deref().unwrap()).unwrap();
        assert_eq!(
            body,
            json!({
                "success": false,
                "error": message,
                "errorCode": code,
                "retryable": false,
                "control": serde_json::to_value(&expected_control).unwrap(),
            }),
            "{code}"
        );
    }
}

#[test]
fn a_control_failure_renders_the_bytes_of_the_typed_body_it_replaces() {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct TypedControlError {
        success: bool,
        error: &'static str,
        error_code: &'static str,
        retryable: bool,
        control: ClientChatExecutionControlState,
    }
    const MESSAGE: &str = "Agent handoff requires an idle chat with an empty queue.";
    let control = empty_stored_chat_execution_control("fixture-instance");
    let failure = CommandExecutionControlError {
        validation: CommandValidationError::new(
            ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE,
            MESSAGE,
            409,
            true,
        ),
        control: Box::new(empty_stored_chat_execution_control("fixture-instance")),
    };
    let actual = command_error_with_control(Box::new(failure)).unwrap();
    let typed = json_response(
        StatusCode::CONFLICT,
        &TypedControlError {
            success: false,
            error: MESSAGE,
            error_code: "AGENT_HANDOFF_REQUIRES_IDLE",
            retryable: true,
            control: to_client_chat_execution_control_state(&control),
        },
    )
    .unwrap();
    assert_eq!(actual.status(), typed.status());
    assert_eq!(actual.headers(), typed.headers());
    assert_eq!(actual.body(), typed.body());
}

const VALIDATION_REPLY: &str = r#"{"success":false,"error":"Synthetic busy command","errorCode":"SESSION_BUSY","retryable":true}"#;
const PROJECT_UNAVAILABLE_REPLY: &str = r#"{"success":false,"error":"Synthetic missing project","errorCode":"PROJECT_UNAVAILABLE","retryable":false}"#;
const EXECUTION_CONTROL_REPLY: &str = r#"{"success":false,"error":"Synthetic handoff needs an idle chat","errorCode":"AGENT_HANDOFF_REQUIRES_IDLE","retryable":true}"#;
const EXECUTION_CONTROL_WITH_CONTROL_REPLY: &str = r#"{"success":false,"error":"Synthetic handoff needs an idle chat","errorCode":"AGENT_HANDOFF_REQUIRES_IDLE","retryable":true,"control":{"serverInstanceId":"fixture-instance","queue":{"entries":[],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":0,"updatedAt":null}}"#;
const ENTRY_MISSING_WITH_CONTROL_REPLY: &str = r#"{"success":false,"error":"Synthetic missing entry","errorCode":"QUEUE_ENTRY_NOT_FOUND","retryable":false,"control":{"serverInstanceId":"fixture-instance","queue":{"entries":[],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":0,"updatedAt":null}}"#;
const ENTRY_CONFLICT_WITH_CONTROL_REPLY: &str = r#"{"success":false,"error":"Synthetic entry revision conflict","errorCode":"QUEUE_ENTRY_REVISION_CONFLICT","retryable":false,"control":{"serverInstanceId":"fixture-instance","queue":{"entries":[],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":0,"updatedAt":null}}"#;
const PAUSE_CHANGED_WITH_CONTROL_REPLY: &str = r#"{"success":false,"error":"The queue pause changed before it could be resumed","errorCode":"QUEUE_PAUSE_CHANGED","retryable":false,"control":{"serverInstanceId":"fixture-instance","queue":{"entries":[],"steeringEntryId":null,"recentlyDispatched":[],"pause":null,"reorderRevision":0},"version":0,"updatedAt":null}}"#;
const AGENT_BUSY_REPLY: &str = r#"{"success":false,"error":"Synthetic agent busy","errorCode":"SESSION_BUSY","retryable":true}"#;
const AGENT_UNAVAILABLE_REPLY: &str = r#"{"success":false,"error":"Synthetic agent unavailable","errorCode":"UNAVAILABLE","retryable":false}"#;
const AGENT_TIMEOUT_REPLY: &str =
    r#"{"success":false,"error":"Synthetic agent timeout","errorCode":"TIMEOUT","retryable":true}"#;
const AGENT_INVALID_SETTINGS_REPLY: &str = r#"{"success":false,"error":"Synthetic invalid agent settings","errorCode":"INVALID_SETTINGS","retryable":false}"#;
const CALL_BUSY_REPLY: &str = r#"{"success":false,"error":"Synthetic busy call","errorCode":"SESSION_BUSY","retryable":false}"#;
const CALL_TIMEOUT_REPLY: &str = r#"{"success":false,"error":"Synthetic timed out call","errorCode":"TIMEOUT","retryable":false}"#;
const MISSING_CHAT_REPLY: &str = r#"{"success":false,"error":"Synthetic missing chat","errorCode":"SESSION_NOT_FOUND","retryable":false}"#;
const INTERNAL_ERROR_REPLY: &str = r#"{"success":false,"error":"Internal server error","errorCode":"INTERNAL_ERROR","retryable":true}"#;
const MALFORMED_JSON_REPLY: &str = r#"{"success":false,"error":"Malformed JSON","errorCode":"VALIDATION_FAILED","retryable":false}"#;
const LONE_SURROGATE_REPLY: &str = r#"{"success":false,"error":"Request body is not well-formed Unicode.","errorCode":"VALIDATION_FAILED","retryable":false}"#;

type Refusal = (
    &'static str,
    fn() -> Box<dyn std::error::Error>,
    StatusCode,
    &'static str,
);

type Policy = fn(Box<dyn std::error::Error>) -> RouteResult;

fn validation_refusal() -> Box<dyn std::error::Error> {
    Box::new(CommandValidationError::new(
        ErrorCode::SESSION_BUSY,
        "Synthetic busy command",
        409,
        true,
    ))
}

fn project_unavailable_refusal() -> Box<dyn std::error::Error> {
    Box::new(StartProjectUnavailableError {
        reason: ProjectUnavailableReason::NotFound,
        validation: CommandValidationError::new(
            ErrorCode::PROJECT_UNAVAILABLE,
            "Synthetic missing project",
            409,
            false,
        ),
    })
}

fn execution_control_refusal() -> Box<dyn std::error::Error> {
    Box::new(CommandExecutionControlError {
        validation: CommandValidationError::new(
            ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE,
            "Synthetic handoff needs an idle chat",
            409,
            true,
        ),
        control: Box::new(empty_stored_chat_execution_control("fixture-instance")),
    })
}

fn entry_missing_refusal() -> Box<dyn std::error::Error> {
    Box::new(QueueEntryMutationError::new(
        QueueEntryMutationCode::NotFound,
        "Synthetic missing entry",
        &empty_stored_chat_execution_control("fixture-instance"),
    ))
}

fn entry_conflict_refusal() -> Box<dyn std::error::Error> {
    Box::new(QueueEntryMutationError::new(
        QueueEntryMutationCode::RevisionConflict,
        "Synthetic entry revision conflict",
        &empty_stored_chat_execution_control("fixture-instance"),
    ))
}

fn pause_changed_refusal() -> Box<dyn std::error::Error> {
    Box::new(QueuePauseChangedError::new(
        &empty_stored_chat_execution_control("fixture-instance"),
    ))
}

fn queue_entry_steer_refusal() -> Box<dyn std::error::Error> {
    Box::new(QueueEntrySteerError::new(
        CommandErrorCode::try_from(ErrorCode::STEER_TURN_CHANGED).unwrap(),
        "Synthetic steer turn changed",
        409,
        SteerDeliveryOutcome::NotSent,
        Some(&empty_stored_chat_execution_control("fixture-instance")),
        None,
    ))
}

fn steer_delivery_refusal() -> Box<dyn std::error::Error> {
    Box::new(SteerDeliveryError::new(
        Box::new(std::io::Error::other("Synthetic private steer cause")),
        SteerDeliveryFailureOutcome::NotSent,
    ))
}

fn agent_refusal(
    code: AgentIntegrationErrorCode,
    message: &str,
    retryable: bool,
) -> Box<dyn std::error::Error> {
    Box::new(AgentIntegrationError::new(code, message, retryable, None))
}

fn agent_call_refusal(
    outcome: AgentDeliveryOutcome,
    code: AgentIntegrationErrorCode,
    message: &str,
) -> Box<dyn std::error::Error> {
    Box::new(AgentCallError::with_code(outcome, message, code))
}

fn missing_chat_refusal() -> Box<dyn std::error::Error> {
    Box::new(DomainError::new(
        ErrorCode::SESSION_NOT_FOUND,
        "Synthetic missing chat",
        404,
        false,
    ))
}

fn unexpected_failure() -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::other("Synthetic private command cause"))
}

fn command_error_refusals() -> [Refusal; 16] {
    [
        (
            "validation",
            validation_refusal,
            StatusCode::CONFLICT,
            VALIDATION_REPLY,
        ),
        (
            "start project unavailable",
            project_unavailable_refusal,
            StatusCode::CONFLICT,
            PROJECT_UNAVAILABLE_REPLY,
        ),
        (
            "execution control",
            execution_control_refusal,
            StatusCode::CONFLICT,
            EXECUTION_CONTROL_REPLY,
        ),
        (
            "queue entry mutation",
            entry_missing_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "queue pause changed",
            pause_changed_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "queue entry steer",
            queue_entry_steer_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "steer delivery",
            steer_delivery_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "agent session busy",
            || {
                agent_refusal(
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    "Synthetic agent busy",
                    true,
                )
            },
            StatusCode::CONFLICT,
            AGENT_BUSY_REPLY,
        ),
        (
            "agent unavailable",
            || {
                agent_refusal(
                    AgentIntegrationErrorCode::UNAVAILABLE,
                    "Synthetic agent unavailable",
                    false,
                )
            },
            StatusCode::SERVICE_UNAVAILABLE,
            AGENT_UNAVAILABLE_REPLY,
        ),
        (
            "agent timeout",
            || {
                agent_refusal(
                    AgentIntegrationErrorCode::TIMEOUT,
                    "Synthetic agent timeout",
                    true,
                )
            },
            StatusCode::GATEWAY_TIMEOUT,
            AGENT_TIMEOUT_REPLY,
        ),
        (
            "agent invalid settings",
            || {
                agent_refusal(
                    AgentIntegrationErrorCode::INVALID_SETTINGS,
                    "Synthetic invalid agent settings",
                    true,
                )
            },
            StatusCode::UNPROCESSABLE_ENTITY,
            AGENT_INVALID_SETTINGS_REPLY,
        ),
        (
            "agent rate limited",
            || {
                agent_refusal(
                    AgentIntegrationErrorCode::RATE_LIMITED,
                    "Synthetic rate limit",
                    true,
                )
            },
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "agent call session busy",
            || {
                agent_call_refusal(
                    AgentDeliveryOutcome::NotDispatched,
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    "Synthetic busy call",
                )
            },
            StatusCode::SERVICE_UNAVAILABLE,
            CALL_BUSY_REPLY,
        ),
        (
            "agent call timeout",
            || {
                agent_call_refusal(
                    AgentDeliveryOutcome::Unknown,
                    AgentIntegrationErrorCode::TIMEOUT,
                    "Synthetic timed out call",
                )
            },
            StatusCode::SERVICE_UNAVAILABLE,
            CALL_TIMEOUT_REPLY,
        ),
        (
            "domain",
            missing_chat_refusal,
            StatusCode::NOT_FOUND,
            MISSING_CHAT_REPLY,
        ),
        (
            "unexpected",
            unexpected_failure,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
    ]
}

fn control_refusals() -> [Refusal; 8] {
    [
        (
            "execution control",
            execution_control_refusal,
            StatusCode::CONFLICT,
            EXECUTION_CONTROL_WITH_CONTROL_REPLY,
        ),
        (
            "validation",
            validation_refusal,
            StatusCode::CONFLICT,
            VALIDATION_REPLY,
        ),
        (
            "start project unavailable",
            project_unavailable_refusal,
            StatusCode::CONFLICT,
            PROJECT_UNAVAILABLE_REPLY,
        ),
        (
            "queue entry mutation",
            entry_missing_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "queue entry steer",
            queue_entry_steer_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "steer delivery",
            steer_delivery_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "agent session busy",
            || {
                agent_refusal(
                    AgentIntegrationErrorCode::SESSION_BUSY,
                    "Synthetic agent busy",
                    true,
                )
            },
            StatusCode::CONFLICT,
            AGENT_BUSY_REPLY,
        ),
        (
            "unexpected",
            unexpected_failure,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
    ]
}

fn queue_refusals() -> [Refusal; 9] {
    [
        (
            "queue entry missing",
            entry_missing_refusal,
            StatusCode::NOT_FOUND,
            ENTRY_MISSING_WITH_CONTROL_REPLY,
        ),
        (
            "queue entry revision conflict",
            entry_conflict_refusal,
            StatusCode::CONFLICT,
            ENTRY_CONFLICT_WITH_CONTROL_REPLY,
        ),
        (
            "queue pause changed",
            pause_changed_refusal,
            StatusCode::CONFLICT,
            PAUSE_CHANGED_WITH_CONTROL_REPLY,
        ),
        (
            "execution control",
            execution_control_refusal,
            StatusCode::CONFLICT,
            EXECUTION_CONTROL_REPLY,
        ),
        (
            "validation",
            validation_refusal,
            StatusCode::CONFLICT,
            VALIDATION_REPLY,
        ),
        (
            "queue entry steer",
            queue_entry_steer_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "steer delivery",
            steer_delivery_refusal,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
        (
            "agent timeout",
            || {
                agent_refusal(
                    AgentIntegrationErrorCode::TIMEOUT,
                    "Synthetic agent timeout",
                    true,
                )
            },
            StatusCode::GATEWAY_TIMEOUT,
            AGENT_TIMEOUT_REPLY,
        ),
        (
            "unexpected",
            unexpected_failure,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
    ]
}

fn malformed_body() -> Box<dyn std::error::Error> {
    Box::new(MalformedJsonError::Syntax)
}

fn lone_surrogate_body() -> Box<dyn std::error::Error> {
    Box::new(MalformedJsonError::LoneSurrogate)
}

fn start_refusals() -> [Refusal; 4] {
    [
        (
            "malformed body",
            malformed_body,
            StatusCode::BAD_REQUEST,
            MALFORMED_JSON_REPLY,
        ),
        (
            "lone surrogate body",
            lone_surrogate_body,
            StatusCode::BAD_REQUEST,
            LONE_SURROGATE_REPLY,
        ),
        (
            "validation",
            validation_refusal,
            StatusCode::CONFLICT,
            VALIDATION_REPLY,
        ),
        (
            "unexpected",
            unexpected_failure,
            StatusCode::INTERNAL_SERVER_ERROR,
            INTERNAL_ERROR_REPLY,
        ),
    ]
}

#[test]
fn chat_command_refusals_keep_their_bytes_status_and_headers() {
    let policies: [(&str, Policy, &[Refusal]); 4] = [
        ("command", command_error, &command_error_refusals()),
        ("control", command_error_with_control, &control_refusals()),
        ("queue", queue_error, &queue_refusals()),
        ("start", start_failure, &start_refusals()),
    ];
    for (policy, render, refusals) in policies {
        for (shape, refusal, status, expected) in refusals {
            let reply = render(refusal()).unwrap();
            assert_eq!(reply.status(), *status, "{policy} {shape}");
            assert_eq!(
                reply.headers().len(),
                1,
                "{policy} {shape}: {:?}",
                reply.headers()
            );
            assert_eq!(
                reply.headers()[CONTENT_TYPE],
                "application/json;charset=utf-8",
                "{policy} {shape}"
            );
            assert_eq!(
                std::str::from_utf8(reply.body().as_deref().unwrap()).unwrap(),
                *expected,
                "{policy} {shape}"
            );
        }
    }
}

#[test]
fn recorded_start_refusals_preserve_status_and_code_before_admission() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common/chat-command-contracts");
    let mut count = 0;
    for line in garcon_cases::read_case_text(&corpus).unwrap().lines() {
        let row: Value = garcon_js::json::from_str(line).unwrap();
        if row["fn"] != "parseStartChatCommandRequest" || row["result"]["$"] != "error" {
            continue;
        }
        let input =
            garcon_cases::unknown("parseStartChatCommandRequest", row["args"].get(0)).unwrap();
        let error = super::start::decode_start(input.into_owned()).unwrap_err();
        let response = start_failure(error).unwrap();
        let body: Value = garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{}", row["id"]);
        assert_eq!(body["errorCode"], "VALIDATION_FAILED", "{}", row["id"]);
        assert_eq!(body["success"], false);
        assert_eq!(body["retryable"], false);
        count += 1;
    }
    assert_eq!(count, 47);
}
