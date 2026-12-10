use std::error::Error;

use bytes::{Buf, Bytes};
use garcon_base::{
    errors::ErrorInput,
    http_body::{JsonBodyError, MalformedJsonError, parse_json_body, parse_json_body_with},
    http_error::json_error_from_unknown,
};
use garcon_interface::resources::ExecutorResult;
use http::header::{CONTENT_TYPE, HeaderValue};
use http::{Request, Response, StatusCode};
use hyper::body::Body;
use serde::Serialize;
use serde_json::Value;

use super::http_route::route_error;
use super::http_route_types::{
    LoggedRouteFailure, RouteResponse, RouteResult, WorkspaceWriteFence,
};

pub async fn read_json_body(
    request: Request<impl Body<Data: Buf, Error = Box<dyn Error + Send + Sync>>>,
) -> ExecutorResult<Value> {
    let fence = request.extensions().get::<WorkspaceWriteFence>().cloned();
    let parsed = body_result(parse_json_body(request).await)?;
    if let Some(fence) = fence {
        fence.check()?;
    }
    Ok(parsed)
}

pub async fn read_json_body_with<T>(
    request: Request<impl Body<Data: Buf, Error = Box<dyn Error + Send + Sync>>>,
    parse: impl FnOnce(&str) -> Result<T, MalformedJsonError>,
) -> ExecutorResult<T> {
    let fence = request.extensions().get::<WorkspaceWriteFence>().cloned();
    let parsed = body_result(parse_json_body_with(request, parse).await)?;
    if let Some(fence) = fence {
        fence.check()?;
    }
    Ok(parsed)
}

fn body_result<T>(
    result: Result<T, JsonBodyError<Box<dyn Error + Send + Sync>>>,
) -> ExecutorResult<T> {
    match result {
        Ok(body) => Ok(body),
        Err(JsonBodyError::Malformed(error)) => Err(error.into()),
        Err(JsonBodyError::Read(error)) => Err(error),
    }
}

pub fn unknown_error_response(error: &(dyn Error + 'static)) -> RouteResult {
    if error.is::<LoggedRouteFailure>() {
        return Ok(route_error(
            "Internal server error",
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            None,
        ));
    }
    Ok(json_error_from_unknown(ErrorInput::Error(error), None, None, None).map(Some))
}

pub fn json_response(
    status: StatusCode,
    body: &impl Serialize,
) -> Result<RouteResponse, serde_json::Error> {
    let mut response = Response::new(Some(Bytes::from(garcon_js::json::to_vec(body)?)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json;charset=utf-8"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::io;

    use http_body_util::StreamBody;
    use hyper::body::Frame;

    use super::*;

    mod envelope_status {
        use garcon_base::{
            chat_board_error::ChatBoardDomainError,
            domain_error::{DomainError, TranscriptHistoryUnavailableError},
            errors::{NamedError, abort_error},
            executor_disconnect::ExecutorSessionLostError,
            http_body::MalformedJsonError,
            json_file_store::{ReadJsonStateError, WriteFileError},
            keyed_lock::LockAborted,
            path_boundary::{ProjectBoundaryError, ProjectPathError},
            ticket_error::TicketDomainError,
            workspace_lease::{LockHeldError, WorkspaceLeaseCompromised},
        };
        use garcon_contract::{
            error_codes::ErrorCode,
            git_error::{GitServiceError, GitServiceErrorCode},
            project_resolution::ProjectUnavailableReason,
            server_runtime::ServerRuntimeContractError,
            terminal::TerminalErrorCode,
            terminal_error::TerminalError,
            ticket_validation::TicketValidationError,
            tickets::TicketErrorCode,
        };
        use garcon_interface::{
            errors::{
                AgentCallError, AgentDeliveryOutcome, AgentIntegrationError,
                AgentIntegrationErrorCode,
            },
            model_discovery_error::ModelDiscoveryUnavailableError,
        };
        use garcon_js::{InvalidTimeValue, json::from_slice};
        use serde_json::Value;

        use super::*;

        type Case = (&'static str, Box<dyn Error>, (u16, &'static str));

        fn missing_file() -> io::Error {
            std::fs::read("/nonexistent-garcon-envelope-status").unwrap_err()
        }

        fn agent_call(
            outcome: AgentDeliveryOutcome,
            code: AgentIntegrationErrorCode,
        ) -> Box<dyn Error> {
            Box::new(AgentCallError::with_code(
                outcome,
                "Agent call failed",
                code,
            ))
        }

        fn integration(code: AgentIntegrationErrorCode) -> Box<dyn Error> {
            Box::new(AgentIntegrationError::new(
                code,
                "Integration failed",
                false,
                None,
            ))
        }

        #[test]
        fn every_error_garcon_base_resolves_answers_with_its_envelope_status_and_code() {
            let ticket_not_found = TicketErrorCode::try_from(ErrorCode::TICKET_NOT_FOUND).unwrap();
            let internal = (500, "INTERNAL_ERROR");
            let cases: Vec<Case> = vec![
                (
                    "DomainError",
                    Box::new(DomainError::new(
                        ErrorCode::SESSION_NOT_FOUND,
                        "Missing",
                        404,
                        false,
                    )),
                    (404, "SESSION_NOT_FOUND"),
                ),
                (
                    "DomainError validation",
                    Box::new(DomainError::new_validation("Invalid")),
                    (400, "VALIDATION_FAILED"),
                ),
                (
                    "DomainError project unavailable",
                    Box::new(DomainError::new_project_unavailable(
                        "/project",
                        ProjectUnavailableReason::NotFound,
                    )),
                    (409, "PROJECT_UNAVAILABLE"),
                ),
                (
                    "DomainError ownership transfer pending",
                    Box::new(DomainError::new_ownership_transfer_pending()),
                    (409, "OWNERSHIP_TRANSFER_PENDING"),
                ),
                (
                    "DomainError carryover history unavailable",
                    Box::new(DomainError::new_carry_over_history_unavailable()),
                    (422, "CARRYOVER_HISTORY_UNAVAILABLE"),
                ),
                (
                    "TicketDomainError",
                    Box::new(TicketDomainError::new(
                        ticket_not_found,
                        "Missing",
                        None,
                        None,
                    )),
                    (404, "TICKET_NOT_FOUND"),
                ),
                (
                    "TranscriptHistoryUnavailableError",
                    Box::new(TranscriptHistoryUnavailableError::new(
                        "SYNTHETIC",
                        true,
                        None,
                    )),
                    (422, "TRANSCRIPT_UNAVAILABLE"),
                ),
                (
                    "ExecutorSessionLostError",
                    Box::new(ExecutorSessionLostError::new(
                        AgentDeliveryOutcome::Unknown,
                        "Lost",
                    )),
                    (503, "OUTCOME_UNKNOWN"),
                ),
                (
                    "AgentCallError executor busy",
                    agent_call(
                        AgentDeliveryOutcome::NotDispatched,
                        AgentIntegrationErrorCode::EXECUTOR_BUSY,
                    ),
                    (429, "EXECUTOR_BUSY"),
                ),
                (
                    "AgentCallError operation unsupported",
                    agent_call(
                        AgentDeliveryOutcome::Rejected,
                        AgentIntegrationErrorCode::OPERATION_UNSUPPORTED,
                    ),
                    (501, "OPERATION_UNSUPPORTED"),
                ),
                (
                    "AgentCallError otherwise",
                    agent_call(
                        AgentDeliveryOutcome::Rejected,
                        AgentIntegrationErrorCode::INVALID_ENDPOINT,
                    ),
                    (503, "INVALID_ENDPOINT"),
                ),
                (
                    "AgentIntegrationError binary not found",
                    integration(AgentIntegrationErrorCode::BINARY_NOT_FOUND),
                    (503, "BINARY_NOT_FOUND"),
                ),
                (
                    "AgentIntegrationError transcript unavailable",
                    integration(AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE),
                    (503, "TRANSCRIPT_UNAVAILABLE"),
                ),
                (
                    "AgentIntegrationError invalid settings",
                    integration(AgentIntegrationErrorCode::INVALID_SETTINGS),
                    (422, "INVALID_SETTINGS"),
                ),
                (
                    "AgentIntegrationError otherwise",
                    integration(AgentIntegrationErrorCode::PROVIDER_FAILURE),
                    internal,
                ),
                (
                    "ChatBoardDomainError",
                    Box::new(ChatBoardDomainError::new(
                        "CHAT_BOARD_NOT_FOUND",
                        "Missing",
                        404,
                        false,
                    )),
                    internal,
                ),
                ("LockHeldError", Box::new(LockHeldError), internal),
                (
                    "WorkspaceLeaseCompromised",
                    Box::new(WorkspaceLeaseCompromised {
                        cause: missing_file(),
                    }),
                    internal,
                ),
                (
                    "ProjectPathError",
                    Box::new(ProjectPathError::from(ProjectBoundaryError::default())),
                    internal,
                ),
                (
                    "ReadJsonStateError",
                    Box::new(ReadJsonStateError::from(missing_file())),
                    internal,
                ),
                (
                    "WriteFileError",
                    Box::new(WriteFileError::from(missing_file())),
                    internal,
                ),
                (
                    "MalformedJsonError",
                    Box::new(MalformedJsonError::Syntax),
                    internal,
                ),
                ("LockAborted", Box::new(LockAborted), internal),
                ("abort_error", abort_error(), internal),
                (
                    "NamedError",
                    Box::new(NamedError {
                        name: "FixtureError".into(),
                        message: "Fixture".into(),
                        code: Some("FIXTURE".into()),
                    }),
                    internal,
                ),
                (
                    "ModelDiscoveryUnavailableError",
                    Box::new(ModelDiscoveryUnavailableError::new(
                        "Unavailable",
                        Vec::new(),
                    )),
                    internal,
                ),
                (
                    "GitServiceError",
                    Box::new(GitServiceError::new(
                        GitServiceErrorCode::GIT_NOT_REPO,
                        "Not a repository",
                    )),
                    internal,
                ),
                (
                    "TerminalError",
                    Box::new(TerminalError::new(
                        TerminalErrorCode::TERMINAL_NOT_FOUND,
                        "Missing",
                    )),
                    internal,
                ),
                (
                    "ServerRuntimeContractError",
                    Box::new(ServerRuntimeContractError::new("Invalid")),
                    internal,
                ),
                (
                    "TicketValidationError",
                    Box::new(TicketValidationError::new("Invalid")),
                    internal,
                ),
                ("InvalidTimeValue", Box::new(InvalidTimeValue), internal),
                ("io::Error", Box::new(missing_file()), internal),
            ];
            for (label, error, (status, code)) in cases {
                let response = unknown_error_response(error.as_ref()).unwrap();
                let body: Value = from_slice(response.body().as_ref().unwrap()).unwrap();
                assert_eq!(
                    (response.status().as_u16(), body["errorCode"].as_str()),
                    (status, Some(code)),
                    "{label}"
                );
            }
        }
    }

    fn json_request<B>(body: B) -> Request<B> {
        Request::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap()
    }

    #[tokio::test]
    async fn distinguishes_malformed_json_from_a_body_read_error() {
        let body =
            crate::listener::RequestBody::buffered(Bytes::from_static(b"{"), Default::default());
        let malformed = read_json_body(json_request(body)).await.unwrap_err();
        assert!(malformed.is::<MalformedJsonError>());

        let read = Box::new(io::Error::new(io::ErrorKind::UnexpectedEof, "test error"))
            as Box<dyn Error + Send + Sync>;
        let stream = futures::stream::iter([Err::<Frame<Bytes>, _>(read)]);
        let read = read_json_body(json_request(StreamBody::new(stream)))
            .await
            .unwrap_err();
        assert_eq!(
            read.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
