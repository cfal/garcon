use garcon_contract::{error_codes::ErrorCode, project_resolution::ProjectUnavailableReason};
use garcon_execution::{
    command_project_path::StartProjectUnavailableError,
    command_validation_error::CommandValidationError,
    control_projection::ClientChatExecutionControlState,
    control_state::{empty_stored_chat_execution_control, to_client_chat_execution_control_state},
    session_commands::CommandExecutionControlError,
    types::{QueueEntryMutationCode, QueueEntryMutationError, QueuePauseChangedError},
};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_stores::api_providers::endpoint_resolver::{
    ModelSelectionError, ModelSelectionErrorCode,
};
use http::StatusCode;
use serde::Serialize;
use serde_json::{Value, json};

use super::{command_error, command_error_with_control, queue_error, settings::settings_error};
use crate::json_route::json_response;

type Case = (
    fn() -> Box<dyn std::error::Error>,
    StatusCode,
    &'static str,
    &'static str,
    bool,
);

fn assert_envelope(result: crate::http_route_types::RouteResult, case: &Case) {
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
    let cases: [Case; 3] = [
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
