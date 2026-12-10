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
        use std::path::Path;

        use garcon_base::{
            chat_board_error::ChatBoardDomainError,
            domain_error::{DomainError, TranscriptHistoryUnavailableError},
            errors::{NamedError, SharedDiagnosticError, abort_error, share_error, timeout_error},
            executor_disconnect::ExecutorSessionLostError,
            http_body::MalformedJsonError,
            json_file_store::{
                AtomicJsonWriteError, CorruptStateFileError, JsonFileStore, JsonWriteOptions,
                ReadJsonStateError, WriteFileError,
            },
            keyed_lock::LockAborted,
            path_boundary::{ProjectBoundaryError, ProjectPathError},
            stored_json::{MalformedStoredJsonError, parse_stored_json},
            ticket_error::TicketDomainError,
            workspace_lease::{
                AcquireWorkspaceLeaseError, LockHeldError, WorkspaceInUseError,
                WorkspaceLeaseCompromised, WorkspaceLeaseOptions, acquire_workspace_lease,
            },
        };
        use garcon_contract::{
            chat_id::{InvalidChatIdError, parse_chat_id},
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
        use serde_json::{Value, json};
        use tokio::task::LocalSet;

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

        const INTERNAL: (u16, &str) = (500, "INTERNAL_ERROR");

        fn lease_options() -> WorkspaceLeaseOptions {
            WorkspaceLeaseOptions {
                retries: Some(0),
                stale_ms: Some(2_000),
                update_ms: Some(1_000),
                ..Default::default()
            }
        }

        async fn write_onto_directory(directory: &Path) -> WriteFileError {
            JsonFileStore::default()
                .write_json_file_atomic(
                    directory.to_str().unwrap(),
                    &json!({}),
                    JsonWriteOptions::default(),
                )
                .await
                .unwrap_err()
        }

        async fn real_failures(root: &Path) -> Vec<Case> {
            let workspace = root.join("workspace");
            let held = acquire_workspace_lease(&workspace, lease_options())
                .await
                .unwrap();
            let acquire_in_use: AcquireWorkspaceLeaseError =
                acquire_workspace_lease(&workspace, lease_options())
                    .await
                    .err()
                    .unwrap();
            let in_use: WorkspaceInUseError =
                match acquire_workspace_lease(&workspace, lease_options()).await {
                    Err(AcquireWorkspaceLeaseError::InUse(error)) => error,
                    _ => panic!("a held workspace refuses a second lease"),
                };
            held.release().await.unwrap();
            let blocked = root.join("file");
            std::fs::write(&blocked, "").unwrap();
            let acquire_io: AcquireWorkspaceLeaseError =
                acquire_workspace_lease(blocked.join("child"), lease_options())
                    .await
                    .err()
                    .unwrap();
            let corrupt_path = root.join("corrupt.json");
            let read_corrupt = || async {
                std::fs::write(&corrupt_path, "{").unwrap();
                JsonFileStore::default()
                    .read_json_state_file(corrupt_path.to_str().unwrap(), || (), |_| Ok(()))
                    .await
                    .unwrap_err()
            };
            let read_state_corrupt = read_corrupt().await;
            let ReadJsonStateError::Corrupt(corrupt) = read_corrupt().await else {
                panic!("invalid JSON reads as a corrupt state file");
            };
            let corrupt: CorruptStateFileError = corrupt;
            let occupied = root.join("occupied");
            std::fs::create_dir_all(occupied.join("child")).unwrap();
            let write_atomic = write_onto_directory(&occupied).await;
            let WriteFileError::Atomic(atomic) = write_onto_directory(&occupied).await else {
                panic!("an occupied directory fails the atomic rename");
            };
            let atomic: AtomicJsonWriteError = atomic;
            vec![
                (
                    "AcquireWorkspaceLeaseError::InUse",
                    Box::new(acquire_in_use),
                    INTERNAL,
                ),
                (
                    "AcquireWorkspaceLeaseError::Io",
                    Box::new(acquire_io),
                    INTERNAL,
                ),
                ("WorkspaceInUseError", Box::new(in_use), INTERNAL),
                (
                    "ReadJsonStateError::Corrupt",
                    Box::new(read_state_corrupt),
                    INTERNAL,
                ),
                ("CorruptStateFileError", Box::new(corrupt), INTERNAL),
                ("WriteFileError::Atomic", Box::new(write_atomic), INTERNAL),
                ("AtomicJsonWriteError", Box::new(atomic), INTERNAL),
            ]
        }

        fn constructed() -> Vec<Case> {
            let ticket_not_found = TicketErrorCode::try_from(ErrorCode::TICKET_NOT_FOUND).unwrap();
            let internal = INTERNAL;
            let serialize =
                serde_json::to_vec(&std::collections::HashMap::from([(vec![0u8], 0)])).unwrap_err();
            let shared: SharedDiagnosticError = share_error(Box::new(LockHeldError));
            let malformed: MalformedStoredJsonError =
                parse_stored_json("{", "fixture.json").unwrap_err();
            let invalid_chat: InvalidChatIdError = parse_chat_id(&json!(1)).unwrap_err();
            vec![
                (
                    "AgentIntegrationError invalid endpoint",
                    integration(AgentIntegrationErrorCode::INVALID_ENDPOINT),
                    (422, "INVALID_ENDPOINT"),
                ),
                (
                    "AgentIntegrationError operation unsupported",
                    integration(AgentIntegrationErrorCode::OPERATION_UNSUPPORTED),
                    (422, "OPERATION_UNSUPPORTED"),
                ),
                (
                    "ProjectBoundaryError",
                    Box::new(ProjectBoundaryError::default()),
                    internal,
                ),
                (
                    "ProjectPathError::Io",
                    Box::new(ProjectPathError::from(missing_file())),
                    internal,
                ),
                (
                    "ReadJsonStateError::Clock",
                    Box::new(ReadJsonStateError::from(InvalidTimeValue)),
                    internal,
                ),
                (
                    "WriteFileError::Json",
                    Box::new(WriteFileError::from(serialize)),
                    internal,
                ),
                (
                    "MalformedJsonError::LoneSurrogate",
                    Box::new(MalformedJsonError::LoneSurrogate),
                    internal,
                ),
                ("MalformedStoredJsonError", Box::new(malformed), internal),
                ("SharedDiagnosticError", Box::new(shared), internal),
                ("InvalidChatIdError", Box::new(invalid_chat), internal),
                ("timeout_error", timeout_error(), internal),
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
            ]
        }

        #[tokio::test]
        async fn every_error_garcon_base_resolves_answers_with_its_envelope_status_and_code() {
            let root = tempfile::tempdir().unwrap();
            let mut cases = LocalSet::new().run_until(real_failures(root.path())).await;
            cases.extend(constructed());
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
